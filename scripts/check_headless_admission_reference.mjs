/** Run the pinned DeepSeek resolveAgent function with shared admission fixtures.
 * Verified with Node 26.12 (native `using` support): node --experimental-vm-modules scripts/check_headless_admission_reference.mjs /path/to/headless/src/index.ts
 * Only the admission functions execute. Query, registry and disposal are controlled
 * fixtures; this does not run upstream persistence, MCP, skills or its full CLI.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';

const path = process.argv[2];
if (!path || process.argv.length !== 3) throw new Error('Pass the pinned headless/src/index.ts path');
const source = (await readFile(path, 'utf8')).replace(/\n+$/, '');
assert.equal(createHash('sha256').update(source).digest('hex'),
  'b2e4e9c39c0f7aab11420974a852525d2a4b4e4183deffb8b25aef25499cdd87',
  'reference source differs from pinned DeepSeek 687f282e8625c6b8d11ff58211a90524be2e4317');
const start = source.indexOf('/** The Session facts that decide whether the runner may drive it directly. */');
const end = source.indexOf('/** Report an unexpected direct-driver failure', start);
assert.ok(start >= 0 && end > start);
const functions = source.slice(start, end);
const module = new vm.SourceTextModule(stripTypeScriptTypes(`
const SessionSeq = n => n;
class SessionQueryError extends Error { code = 'SESSION_QUERY_SESSION_NOT_FOUND' }
${functions}
export { resolveAgent, SessionQueryError };
`), { identifier: path });
await module.link(() => { throw new Error('fixture left the admission boundary'); });
await module.evaluate();
const { resolveAgent, SessionQueryError } = module.namespace;
const fixtures = JSON.parse(await readFile(new URL('../crates/kirin-cli/tests/fixtures/deepseek_headless_admission.json', import.meta.url), 'utf8'));
for (const test of fixtures) {
  let observed = 0, resumed = 0, disposed = 0;
  const header = test.saved_cwd === null ? {} : { cwd: test.saved_cwd };
  const session = { header, seq: 0, eventAt() { throw new Error('no fixture events'); } };
  const agent = { session };
  const ctx = { get(key) {
    if (key === 'sessionPersistence') return {};
    assert.equal(key, 'sessionQuery');
    return { async observeSession(id) {
      observed++;
      if (id !== test.saved_id) throw new SessionQueryError();
      return { header, events: [], [Symbol.dispose]() { disposed++; } };
    } };
  } };
  const agents = {
    get(id) { return test.live && id === test.saved_id ? agent : undefined; },
    async resume(options) {
      resumed++;
      assert.equal(options.resumeSessionId, test.saved_id);
      return { agent };
    },
  };
  let actual;
  try {
    assert.equal(await resolveAgent(ctx, agents, test.requested_id, { provider: 'fixture', model: 'fixture' }, () => {}, test.cwd), agent);
    actual = 'accepted';
  } catch (error) {
    const message = String(error.message);
    if (message.includes('does not exist; omit --session-id')) actual = 'unknown';
    else if (message.includes('recorded no working directory')) actual = 'unbound';
    else if (message.includes('was recorded in')) actual = 'cwd_mismatch';
    else if (message.includes('is live in this process')) actual = 'live';
    else throw error;
  }
  assert.equal(actual, test.expected, test.name);
  assert.equal(resumed, actual === 'accepted' ? 1 : 0, test.name);
  assert.equal(observed, test.live ? 0 : 1, test.name);
  assert.equal(disposed, ['unknown', 'live'].includes(actual) ? 0 : 1, test.name);
}
console.log(`Pinned DeepSeek headless admission: ${fixtures.length} shared fixtures passed`);
