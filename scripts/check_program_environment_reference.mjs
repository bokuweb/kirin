/** Execute the pinned PTC environment helper, not the full Node PTC runtime.
 * node scripts/check_program_environment_reference.mjs UPSTREAM_ROOT
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { resolve } from 'node:path';

assert.equal(process.argv.length, 3, 'pass the pinned upstream source root');
const path = 'packages/ptc-runtime/ptc-runtime-node/src/environment.ts';
const source = readFileSync(resolve(process.argv[2], path));
assert.equal(createHash('sha256').update(source).digest('hex'),
  'ddca2463e3ccca15936fa54caeefcf79b23d3a3ec8f2bd1e4cf46d36b91335d0',
  'environment.ts at deepseek-harness commit 687f282e8625c6b8d11ff58211a90524be2e4317');
const compiled = stripTypeScriptTypes(source.toString('utf8'));
const reference = await import(`data:text/javascript;base64,${Buffer.from(compiled).toString('base64')}`);
const cases = JSON.parse(readFileSync(new URL('../crates/kirin-program/tests/fixtures/deepseek_program_environment.json', import.meta.url), 'utf8'));
for (const test of cases) {
  const native = Object.assign(Object.create(null), test.ambient);
  const state = { env: native };
  reference.clearProgramEnvironment(state);
  assert.deepEqual({ ...native }, test.startup, `${test.name}: retained native startup paths`);
  assert.deepEqual({ ...state.env }, {}, `${test.name}: program-visible environment`);
  assert.equal(Object.getPrototypeOf(state.env), null, `${test.name}: fresh environment object`);
}
console.log(`program environment reference: ${cases.length} cases passed`);
