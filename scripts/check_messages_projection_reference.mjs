/**
 * Run the pinned upstream serializer and replay validator against shared fixtures.
 * Node >=22.7:
 * node --experimental-vm-modules scripts/check_messages_projection_reference.mjs /path/to/serialize.ts /path/to/replay.ts
 * deepseek-ai/deepseek-harness@687f282e8625c6b8d11ff58211a90524be2e4317,
 * packages/llm/llm-deepseek/src/{serialize,replay}.ts.
 * Boundary: text, ordered signed thinking, object tool calls/results and role merging.
 * Includes cross-model/foreign-metadata degradation; excludes HTTP/SSE, images and system updates.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';

assert.equal(process.argv.length, 4, 'Pass pinned serialize.ts and replay.ts paths');
const hashes = ['5e01a1ddf8eee65a026d614d4bcc70fb081d88384d539b0d7bb41ad321dfcb02',
  '96b91584a7ddeaa3983fdd1a5571a320589ff8207032cd59b929a9a1d205b421'];
const modules = await Promise.all(process.argv.slice(2).map(async (path, i) => {
  const source = (await readFile(path, 'utf8')).replace(/\n+$/, '');
  assert.equal(createHash('sha256').update(source).digest('hex'), hashes[i], 'reference differs from pinned snapshot');
  return new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: path });
}));
class LlmError extends Error {
  constructor(message, code) { super(message); this.code = code; }
}
const external = new vm.SyntheticModule(['LlmError', 'requestImageHandleText'], function () {
  this.setExport('LlmError', LlmError);
  this.setExport('requestImageHandleText', () => { throw new Error('fixture left text projection boundary'); });
});
const link = async (specifier) => {
  if (specifier === '@deepseek-ai/dsh-llm') return external;
  if (specifier === './replay.ts') return modules[1];
  throw new Error(`unexpected runtime dependency: ${specifier}`);
};
await modules[0].link(link);
await modules[0].evaluate();
const { serialize } = modules[0].namespace;
const cases = JSON.parse(await readFile(new URL('../crates/kirin-model/tests/fixtures/messages_projection.json', import.meta.url), 'utf8'));
const text = (value) => ({ type: 'text', text: value });
const call = (value) => ({ type: 'tool-call', id: value.id, name: value.name, arguments: JSON.stringify(value.arguments) });
for (const test of cases) {
  const history = test.messages.map(message => {
    if (message.role === 'user') return { role: 'user', content: [text(message.text)] };
    if (message.role === 'tool') return { role: 'tool', toolCallId: message.call_id,
      isError: message.result.isError, content: [text(message.result.modelText)] };
    let content = [...message.reasoning ? [{ type: 'reasoning', text: message.reasoning.text }] : [],
      text(message.text), ...message.calls.map(call)];
    let source = { kind: 'model', model: 'test' };
    if (message.replay) {
      source.model = message.replay.model;
      content = message.replay.blocks.map(block => {
        if (block.type === 'text') return text(block.text);
        if (block.type === 'tool_call') return call(block.call);
        assert.equal(block.type, 'reasoning');
        return { type: 'reasoning', text: block.text };
      });
      source.replayState = {
        response: { kind: message.replay.format === 'messages-v1' ? 'deepseek-messages' : message.replay.format,
          version: 1, model: message.replay.model },
        blocks: message.replay.blocks.map((block, i) => ({ type: content[i].type,
          ...block.signature === undefined ? {} : { signature: block.signature } })),
      };
    }
    return { role: 'assistant', content, source };
  });
  const degradations = [];
  const observed = serialize({ model: test.model ?? 'test', system: 'system', maxTokens: 100 },
    { models: [{ id: 'test' }], defaults: { thinking: 'enabled', reasoningEffort: 'high' }, maxTokens: 100 },
    history, new Map(), () => { throw new Error('unexpected image access'); },
    reason => degradations.push(reason));
  assert.deepEqual(observed.messages, test.expected, test.name);
  assert.equal(degradations.length, test.degradations ?? 0, test.name);
}
console.log(`${cases.length} shared Messages projections matched the pinned serializer and replay validator`);
