/** Compare checked-in SDK fixtures with the hash-verified actual renderer and
 * type-check each generated declaration using the pinned TypeScript compiler.
 * --write is an explicit fixture refresh, never used by normal verification.
 */
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';

assert.ok(process.argv.length === 4 || process.argv.length === 5);
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { namespace, manifest } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const { jsonSchemaToTs, renderToolsSdk } = namespace('@deepseek-ai/dsh-tools');
const file = new URL('../crates/kirin-tool-sdk/tests/fixtures/typescript.json', import.meta.url);
const fixture = JSON.parse(readFileSync(file, 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
const refresh = process.argv[4] === '--write';
assert.ok(process.argv.length === 4 || refresh);
for (const test of fixture.schemas) {
  const actual = jsonSchemaToTs(test.schema_json === undefined ? test.schema : JSON.parse(test.schema_json));
  if (refresh) test.expected = actual;
  else assert.equal(actual, test.expected, test.name);
}
function checkTypes(source, name) {
  const filename = '/kirin-generated-sdk.ts';
  const options = { strict: true, noEmit: true, target: ts.ScriptTarget.ES2022, types: [] };
  const host = ts.createCompilerHost(options);
  const getSourceFile = host.getSourceFile.bind(host);
  host.getSourceFile = (path, ...args) => path === filename
    ? ts.createSourceFile(filename, source, options.target, true) : getSourceFile(path, ...args);
  const program = ts.createProgram([filename], options, host);
  const diagnostics = ts.getPreEmitDiagnostics(program);
  assert.equal(diagnostics.length, 0, `${name}: ${ts.formatDiagnosticsWithColorAndContext(diagnostics, {
    getCanonicalFileName: x => x, getCurrentDirectory: () => '/', getNewLine: () => '\n',
  })}`);
}
for (const test of fixture.prompts) {
  const actual = renderToolsSdk(test.tools, test.format);
  if (refresh) test.expected = actual;
  else assert.equal(actual, test.expected, test.name);
  const declaration = actual.match(/```ts\n([\s\S]*)\n```$/)[1];
  checkTypes(declaration + '\n' + (test.program ?? ''), test.name);
}
if (refresh) writeFileSync(file, JSON.stringify(fixture, null, 2) + '\n');
console.log(`PASS ${fixture.schemas.length} actual schema projections; ${fixture.prompts.length} actual SDK prompts and strict TypeScript checks`);
