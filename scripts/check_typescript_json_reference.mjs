/** Execute the pinned upstream JSON snapshot helper against the shared corpus.
 * node scripts/check_typescript_json_reference.mjs /path/to/upstream/json-wire.ts
 * This does not execute the full Node PTC runtime.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
assert.equal(process.argv.length, 3, 'pass the pinned upstream json-wire.ts');
const source = readFileSync(process.argv[2]);
assert.equal(createHash('sha256').update(source).digest('hex'),
    'f12c78d62badb54c3ac8beee7973daaf04a42843c3e19a898c789a0a4d4d0d9f',
    'json-wire.ts at deepseek-harness commit 687f282e8625c6b8d11ff58211a90524be2e4317');
const compiled = stripTypeScriptTypes(source.toString('utf8'));
const reference = await import(`data:text/javascript;base64,${Buffer.from(compiled).toString('base64')}`);
const cases = JSON.parse(readFileSync(new URL('../crates/kirin-program/tests/fixtures/deepseek_typescript_json.json', import.meta.url), 'utf8'));
for (const test of cases) {
    const input = new Function(`return (${test.expression});`)();
    let snapshot;
    try { snapshot = reference.snapshotPtcJsonValue(input); } catch { snapshot = undefined; }
    assert.equal(snapshot !== undefined, test.accepted, `${test.name}: acceptance`);
    if (test.accepted) assert.deepEqual(snapshot, test.value, `${test.name}: exact JSON value`);
}
console.log(`TypeScript JSON reference: ${cases.length} cases passed`);
