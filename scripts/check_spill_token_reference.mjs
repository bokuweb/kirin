/** Execute the pinned retention and token estimate modules, without stand-ins. */
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import vm from 'node:vm';
assert.equal(process.argv.length, 4, 'pass pinned source root and TypeScript compiler path');
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-spill/tests/fixtures/deepseek_token_retention.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, '687f282e8625c6b8d11ff58211a90524be2e4317');
const {default: ts} = await import(pathToFileURL(resolve(process.argv[3])).href);
assert.equal(ts.version, '6.0.3');
const modules = {};
for (const [name, source] of Object.entries(fixture.sources)) {
  const bytes = readFileSync(resolve(process.argv[2], source.path));
  assert.equal(createHash('sha256').update(bytes).digest('hex'), source.sha256, name);
  const js = ts.transpileModule(bytes.toString('utf8'), {compilerOptions: {target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext}}).outputText;
  const module = new vm.SourceTextModule(js);
  await module.link(() => { throw new Error('unexpected runtime dependency'); });
  await module.evaluate();
  modules[name] = module.namespace;
}
for (const test of fixture.cases) {
  const blocks = test.blocks.map(text => ({type: 'text', text}));
  const price = block => modules.estimate.estimateContent([block]);
  assert.equal(modules.estimate.estimateContent(blocks), test.estimated_tokens, test.name);
  const retained = modules.retention.retainContent(blocks, test.budget, price);
  assert.deepEqual(Array.from(retained.head, b => b.text), test.head, test.name);
  assert.deepEqual(Array.from(retained.tail, b => b.text), test.tail, test.name);
  assert.equal(retained.omittedBytes, test.omitted_bytes, test.name);
  assert.equal(retained.omittedImages, 0, test.name);
}
console.log(`Actual pinned retainContent + estimateContent: ${fixture.cases.length} text token cases`);
