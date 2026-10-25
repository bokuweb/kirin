/** Compare shared cases with native Node stdout and the unchanged decoder
 * listeners extracted from the pinned upstream provider. This does not run
 * its scheduler, process management, control channel or sandbox.
 * node scripts/check_typescript_output_reference.mjs /path/to/index.ts
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { EventEmitter } from 'node:events';
import { spawnSync } from 'node:child_process';
import { stripTypeScriptTypes } from 'node:module';

assert.equal(process.argv.length, 3, 'pass the pinned Node provider source');
const source = readFileSync(process.argv[2]);
assert.equal(createHash('sha256').update(source).digest('hex'),
    '6249fae82fefd0c6862a09a5ef098cfd693b67ce9505e8d79cb59a0f4de4984f',
    'index.ts at deepseek-harness commit 687f282e8625c6b8d11ff58211a90524be2e4317');
const listeners = source.toString().match(/      const stdoutDecoder = new TextDecoder[\s\S]*?(?=      handle\.stdout\?\.on\('error')/);
assert.ok(listeners, 'pinned stdout decoder and data/end listeners');
const attach = new Function('handle', 'admit', stripTypeScriptTypes(listeners[0], {mode:'strip'}));
const cases = JSON.parse(readFileSync(new URL('../crates/kirin-program/tests/fixtures/typescript_output.json', import.meta.url), 'utf8'));
for (const test of cases) {
    const child = spawnSync(process.execPath, ['-e', `(async () => {${test.code}\n})().catch(() => {process.exitCode = 1;});`],
        {timeout:10000, maxBuffer:1024*1024});
    assert.ifError(child.error);
    assert.equal(child.signal, null, test.name);
    assert.equal(child.status === 0, !test.fails, `${test.name}: exit status`);
    // Exercise every transport chunk width, including one-byte splits. The
    // actual upstream listener code receives raw native Node output bytes.
    for (let width = 1; width <= Math.max(1, child.stdout.length); width++) {
        const stdout = new EventEmitter();
        const output = [];
        attach({stdout}, text => output.push(text));
        for (let offset = 0; offset < child.stdout.length; offset += width) {
            stdout.emit('data', child.stdout.subarray(offset, offset + width));
        }
        stdout.emit('end');
        assert.equal(output.join(''), test.output, `${test.name}: chunk width ${width}`);
    }
}
console.log(`TypeScript output reference: ${cases.length} cases passed`);
