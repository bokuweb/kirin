/** Compare Python projections with the hash-verified actual reference renderer.
 * Generated source is parsed/compiled, never executed; --write refreshes fixtures.
 */
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { spawnSync } from 'node:child_process';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';

assert.ok(process.argv.length === 5 || process.argv.length === 6);
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { namespace, manifest } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const { jsonSchemaToPy, renderToolsSdkPy } = namespace('@deepseek-ai/dsh-tools');
const file = new URL('../crates/kirin-tool-sdk/tests/fixtures/python.json', import.meta.url);
const fixture = JSON.parse(readFileSync(file, 'utf8'));
assert.equal(process.versions.unicode, '17.0', 'reference engine Unicode tables');
assert.equal(fixture.reference_commit, manifest.commit);
const refresh = process.argv[5] === '--write';
assert.ok(process.argv.length === 5 || refresh);
const sources = [];
for (const test of fixture.schemas) {
  const actual = jsonSchemaToPy(test.schema_json === undefined ? test.schema : JSON.parse(test.schema_json));
  if (refresh) test.expected = actual;
  else assert.equal(actual, test.expected, test.name);
  sources.push({ name: test.name, source: `from typing import Any, Literal\nvalue: ${actual}` });
}
for (const test of fixture.prompts) {
  const tools = structuredClone(test.tools);
  if (test.output_json) tools[0].output = JSON.parse(test.output_json);
  if (test.array_depth) {
    const wrap = node => { for (let i=0; i<test.array_depth; i++) node = { type: 'array', items: node }; return node; };
    tools[0].parameters.properties.deep = wrap(tools[0].parameters.properties.deep);
    tools[0].output.properties.deep = wrap(tools[0].output.properties.deep);
  }
  if (test.object_depth) {
    let node = tools[0].parameters.properties.branch;
    for (let i=0; i<test.object_depth; i++) node = { type: 'object', properties: { branch: node }, additionalProperties: false };
    tools[0].parameters.properties.branch = node;
  }
  const actual = renderToolsSdkPy(tools);
  if (refresh) test.expected = actual;
  else assert.equal(actual, test.expected, test.name);
  sources.push({ name: test.name, source: actual.match(/```python\n([\s\S]*)\n```$/)[1] });
}
const checked = spawnSync(resolve(process.argv[4]), ['-c', `
import ast, json, sys
assert sys.version_info[:2] == (3, 12), sys.version
for case in json.load(sys.stdin):
    tree = ast.parse(case['source'], filename=case['name'])
    compile(tree, case['name'], 'exec')
print('PASS CPython 3.12 parse and compile for all generated declarations')
`], { input: JSON.stringify(sources), encoding: 'utf8' });
assert.equal(checked.status, 0, checked.stderr || checked.error?.message);
if (refresh) writeFileSync(file, JSON.stringify(fixture, null, 2) + '\n');
console.log(checked.stdout.trim());
console.log(`PASS ${fixture.schemas.length} actual Python schema projections; ${fixture.prompts.length} actual Python SDK prompts`);
