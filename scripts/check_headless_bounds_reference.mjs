/** Execute pinned DeepSeek boundJsonLine against the Rust shared fixtures.
 * Node >= 22.13: node --experimental-vm-modules scripts/check_headless_bounds_reference.mjs /path/to/json-stream.ts
 * Source: deepseek-ai/deepseek-harness@687f282e8625c6b8d11ff58211a90524be2e4317,
 * packages/bundle/headless/src/json-stream.ts. This exercises bounds only,
 * not the harness, session lifecycle, terminal output or host exit behavior.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';
const path = process.argv[2];
if (!path || process.argv.length !== 3) throw new Error('Pass the pinned json-stream.ts source path');
const source = (await readFile(path, 'utf8')).replace(/\n+$/, '');
assert.equal(createHash('sha256').update(source).digest('hex'),
  'b6ee31cedcf6465ead141f316de39e56c5c0459d783eb5d31e2fec7d6e50be4e', 'reference source differs from pinned snapshot');
const reference = new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: path });
await reference.link(async (specifier) => {
  assert.equal(specifier, '@deepseek-ai/dsh-llm/assistant-stream');
  return new vm.SyntheticModule(['lastAssistantStreamChunk'], function () {
    this.setExport('lastAssistantStreamChunk', () => { throw new Error('fixture left the bounds boundary'); });
  });
});
await reference.evaluate();
const cases = JSON.parse(await readFile(new URL('../crates/kirin-cli/tests/fixtures/deepseek_headless_bounds.json', import.meta.url), 'utf8'));
for (const test of cases) {
  const line = reference.namespace.boundJsonLine(test.event);
  assert.deepEqual(JSON.parse(line), test.expected, test.name);
  assert.ok(Buffer.byteLength(line) + 1 <= 32768, test.name);
}
console.log(`Pinned DeepSeek headless bounds: ${cases.length} shared fixtures passed`);
