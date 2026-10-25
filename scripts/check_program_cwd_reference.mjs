/** Execute the directory-resolution method extracted unchanged from the pinned
 * Node provider. Timeouts, policy authority, lifecycle and the full provider are
 * outside this comparison. Accepted paths are passed to real Node subprocesses.
 * node scripts/check_program_cwd_reference.mjs /path/to/ptc-runtime-node/src/index.ts
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, mkdtempSync, mkdirSync, realpathSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isAbsolute, join } from 'node:path';
import { execFileSync } from 'node:child_process';

assert.equal(process.argv.length, 3, 'pass the pinned Node provider source file');
const source = readFileSync(process.argv[2]);
assert.equal(createHash('sha256').update(source).digest('hex'),
    '6249fae82fefd0c6862a09a5ef098cfd693b67ce9505e8d79cb59a0f4de4984f',
    'index.ts at deepseek-harness commit 687f282e8625c6b8d11ff58211a90524be2e4317');
const method = source.toString('utf8').match(/^  resolve\(request: PtcRunRequest\): PtcRunSpec \{\n([\s\S]*?)^  \}/m);
assert.ok(method, 'pinned resolve method');
const resolve = new Function('isAbsolute', 'clampTimeout', `return function(request) {${method[1]}}`)(
    isAbsolute, () => { throw Error('directory cases must not enter timeout resolution'); });
const cases = JSON.parse(readFileSync(new URL('../crates/kirin-program/tests/fixtures/deepseek_program_cwd.json', import.meta.url), 'utf8'));
const workspace = mkdtempSync(join(tmpdir(), 'kirin-cwd-reference-'));
try {
    const directories = [0,1,2].map(id => join(workspace, `日本語 space ${id}`));
    directories.forEach(path => mkdirSync(path));
    const host = {disposed:false, ctx:{sandboxPolicy:{resolve:() => ({workspaceRoot:directories[0]})}}};
    for (const test of cases) {
        const request = {timeoutMs:null}; // Avoid the independent timeout helper.
        if ('cwd' in test) request.cwd = test.cwd.replaceAll('$ONE',directories[1]).replaceAll('$TWO',directories[2]);
        let spec;
        try { spec = resolve.call(host, request); } catch (error) {
            assert.equal(test.accepted, false, `${test.name}: ${error.message}`);
            continue;
        }
        assert.equal(test.accepted, true, `${test.name}: unexpected acceptance`);
        const actual = execFileSync(process.execPath, ['-e','process.stdout.write(process.cwd())'], {cwd:spec.cwd, encoding:'utf8'});
        assert.equal(actual, realpathSync(directories[test.selected]), `${test.name}: actual process cwd`);
    }
    console.log(`program cwd reference: ${cases.length} cases passed`);
} finally { rmSync(workspace,{recursive:true,force:true}); }
