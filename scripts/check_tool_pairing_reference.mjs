/**
 * Execute the actual pinned compaction cut oracle against the Rust fixtures.
 * Node >=22.7:
 * node --experimental-vm-modules scripts/check_tool_pairing_reference.mjs /path/to/tool-pairing.ts
 * deepseek-ai/deepseek-harness@687f282e8625c6b8d11ff58211a90524be2e4317,
 * packages/compaction/compaction/src/tool-pairing.ts.
 * This compares pairing balance and cache rewrites, not the upstream cut policy.
 */
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {stripTypeScriptTypes} from 'node:module';
import vm from 'node:vm';

assert.equal(process.argv.length, 3, 'Pass the pinned tool-pairing.ts path');
const source = readFileSync(process.argv[2], 'utf8').replace(/\n+$/, '');
assert.equal(createHash('sha256').update(source).digest('hex'),
  'f0237335dd5fc50adf593b4693bc6d45109dad4a920a4e8951dd4c1ed2bac2cd',
  'reference differs from the pinned snapshot');
const module = new vm.SourceTextModule(stripTypeScriptTypes(source));
await module.link(specifier => {throw new Error(`unexpected runtime dependency: ${specifier}`);});
await module.evaluate();
const {toolPairingBalancedBefore: before, toolPairingBalancedAfter: after} = module.namespace;
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-core/tests/fixtures/tool_pairing.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, '687f282e8625c6b8d11ff58211a90524be2e4317');
let observations = 0;
for (const test of fixture.cases) {
  assert.equal(test.balanced.length, test.messages.length + 1, test.name);
  const events = new Map();
  const session = {surface: {nodes: [], replaceGeneration: 0}, eventAt: seq => events.get(seq)};
  let next = 1;
  const append = message => {
    const seq = next++;
    const event = message.kind === 'assistant'
      ? {seq, type: 'assistant/message', data: {message: {content: [
          {type: 'text', text: message.text},
          ...message.calls.map(id => ({type: 'tool-call', id, name: 'read', arguments: '{}'})),
        ]}}}
      : message.kind === 'result'
        ? {seq, type: 'tool/result', data: {toolCallId: message.call}}
        : {seq, type: message.kind === 'user' ? 'user/message' : 'compaction/summary', data: {}};
    events.set(seq, event);
    session.surface.nodes.push(seq);
  };
  const check = (cuts, label) => {
    assert.equal(cuts.length, session.surface.nodes.length + 1, label);
    for (const [i, seq] of session.surface.nodes.entries()) {
      assert.equal(before(session, seq), cuts[i], `${label} before ${seq}`);
      assert.equal(after(session, seq), cuts[i + 1], `${label} after ${seq}`);
      observations += 2;
    }
  };
  for (const [i, message] of test.messages.entries()) {
    append(message);
    check(test.balanced.slice(0, i + 2), `${test.name} append ${i}`);
  }
  const original = [...session.surface.nodes];
  // Force a same-size rewrite and then shorter rewrites of the same session.
  // Sequence identities stay immutable; only current membership changes.
  for (let start = 0; start <= original.length; start++) {
    if (!test.balanced[start]) continue;
    session.surface = {nodes: original.slice(start), replaceGeneration: session.surface.replaceGeneration + 1};
    check(test.balanced.slice(start), `${test.name} rewrite ${start}`);
    if (start > 0) assert.throws(() => before(session, original[0]), /not found/);
    if (test.balanced.at(-1)) {
      append({kind: 'user', text: 'after rewrite'});
      check([...test.balanced.slice(start), true], `${test.name} append after rewrite ${start}`);
    }
  }
  console.log(`PASS ${test.name}`);
}
console.log(`${fixture.cases.length} shared pairing histories: ${observations} cut observations matched the pinned oracle`);
