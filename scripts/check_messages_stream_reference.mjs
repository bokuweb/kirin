/** Execute pinned Messages translate.ts + replay.ts, not a port of their logic.
 * node --experimental-vm-modules scripts/check_messages_stream_reference.mjs /path/to/translate.ts /path/to/replay.ts
 * deepseek-ai/deepseek-harness@687f282e8625c6b8d11ff58211a90524be2e4317
 * Boundary: settled blocks/signatures, reported usage buckets and terminal errors.
 * Excludes HTTP/SDK framing, tentative delta timing and truncated responses.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';
assert.equal(process.argv.length, 4, 'Pass pinned translate.ts and replay.ts paths');
const hashes = ['395cd8f5f7d307ee7bfd54b26c75b0349e28076a6f73cc87f4a9391ff7297c1d',
  '96b91584a7ddeaa3983fdd1a5571a320589ff8207032cd59b929a9a1d205b421'];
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
const cases = JSON.parse(await readFile(new URL('../crates/kirin-model/tests/fixtures/messages_stream.json', import.meta.url), 'utf8'));
for (const test of cases) {
  const blocks = [];
  let usage, finish, failure;
  try {
    for await (const event of modules[0].namespace.translate((async function* () { yield* test.events; })(), 'test')) {
      if (event.type === 'block-end') blocks[event.index] = event.block;
      if (event.type === 'usage') usage = event.usage;
      if (event.type === 'finish') finish = event;
    }
  } catch (error) { failure = error.code; }
  assert.equal(failure, test.error, test.name);
  if (test.error) continue;
  assert.ok(finish, test.name);
  const normalized = blocks.map((block, i) => {
    if (block.type === 'text') return { type: 'text', text: block.text };
    if (block.type === 'reasoning') return { type: 'reasoning', text: block.text,
      ...finish.replayState.blocks[i].signature === undefined ? {} : { signature: finish.replayState.blocks[i].signature } };
    assert.equal(block.type, 'tool-call');
    return { type: 'tool_call', call: { id: block.id, name: block.name, arguments: JSON.parse(block.arguments) } };
  });
  assert.deepEqual({ blocks: normalized, usage: { input_tokens: usage.inputTokens,
    output_tokens: usage.outputTokens, cache_read_tokens: usage.cacheReadTokens,
    cache_write_tokens: usage.cacheWriteTokens } }, test.expected, test.name);
}
console.log(`${cases.length} shared Messages streams matched the pinned translator and replay validator`);
