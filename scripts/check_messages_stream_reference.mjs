/** Execute pinned Messages translator, replay validator and shared assembler.
 * node --experimental-vm-modules scripts/check_messages_stream_reference.mjs /path/to/translate.ts /path/to/replay.ts /path/to/assembler.ts
 * deepseek-ai/deepseek-harness@687f282e8625c6b8d11ff58211a90524be2e4317
 * Boundary: settled blocks/signatures, reported usage buckets and terminal errors.
 * Excludes HTTP/SDK framing and tentative delta timing.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';
assert.equal(process.argv.length, 5, 'Pass pinned translate.ts, replay.ts and assembler.ts paths');
const hashes = ['395cd8f5f7d307ee7bfd54b26c75b0349e28076a6f73cc87f4a9391ff7297c1d',
  '96b91584a7ddeaa3983fdd1a5571a320589ff8207032cd59b929a9a1d205b421',
  'cd22a7c468b0eb628d7ec1de459742b3641d341086d7f73f9527aff89c02a5ee'];
const modules = await Promise.all(process.argv.slice(2).map(async (path, i) => {
  const source = (await readFile(path, 'utf8')).replace(/\n+$/, '');
  assert.equal(createHash('sha256').update(source).digest('hex'), hashes[i], 'reference differs from pinned snapshot');
  return new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: path });
}));
class LlmError extends Error {
  constructor(message, code) { super(message); this.code = code; }
}
const external = new vm.SyntheticModule(['LlmError', 'ToolCallId'], function () {
  this.setExport('LlmError', LlmError);
  this.setExport('ToolCallId', value => value);
});
await modules[0].link(async specifier => {
  if (specifier === '@deepseek-ai/dsh-llm') return external;
  if (specifier === './replay.ts') return modules[1];
  throw new Error(`unexpected runtime dependency: ${specifier}`);
});
await modules[0].evaluate();
const assemblerExternal = new vm.SyntheticModule(['brandString', 'assertNever', 'createAssistantMessage'], function () {
  this.setExport('brandString', value => value);
  this.setExport('assertNever', () => { throw new Error('unexpected assembler variant'); });
  // This runner exercises blocks/replay/usage/finish, never message construction.
  this.setExport('createAssistantMessage', () => { throw new Error('message construction outside fixture boundary'); });
});
await modules[2].link(async specifier => {
  if (['@deepseek-ai/dsh-brand', '@deepseek-ai/dsh-util-values', './message.ts'].includes(specifier)) return assemblerExternal;
  throw new Error(`unexpected assembler runtime dependency: ${specifier}`);
});
await modules[2].evaluate();
const cases = JSON.parse(await readFile(new URL('../crates/kirin-model/tests/fixtures/messages_stream.json', import.meta.url), 'utf8'));
for (const test of cases) {
  const assembler = new modules[2].namespace.BlockAssembler();
  let usage, finish, failure;
  try {
    for await (const event of modules[0].namespace.translate((async function* () { yield* test.events; })(), 'test')) {
      assembler.push(event);
      if (event.type === 'usage') usage = event.usage;
      if (event.type === 'finish') finish = event;
    }
  } catch (error) {
    if (!(error instanceof LlmError)) throw error;
    failure = error.code;
  }
  assert.equal(failure, test.error, test.name);
  if (test.error) continue;
  assert.ok(finish, test.name);
  assert.equal(assembler.finish.kind, test.finish === 'max_tokens' ? 'max-tokens' : finish.reason.kind, test.name);
  const normalized = assembler.blocks().map((block, i) => {
    if (block.type === 'text') return { type: 'text', text: block.text };
    if (block.type === 'reasoning') return { type: 'reasoning', text: block.text,
      ...assembler.replayState.blocks[i].signature === undefined ? {} : { signature: assembler.replayState.blocks[i].signature } };
    assert.equal(block.type, 'tool-call');
    return { type: 'tool_call', call: { id: block.id, name: block.name, arguments: JSON.parse(block.arguments) } };
  });
  assert.deepEqual({ blocks: normalized, usage: { input_tokens: usage.inputTokens,
    output_tokens: usage.outputTokens, cache_read_tokens: usage.cacheReadTokens,
    cache_write_tokens: usage.cacheWriteTokens } }, test.expected, test.name);
}
console.log(`${cases.length} shared Messages streams matched the pinned translator, replay validator and assembler`);
