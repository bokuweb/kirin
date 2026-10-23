/** Execute the pinned DeepSeek session filter module against shared Rust fixtures.
 * node --experimental-vm-modules scripts/check_session_filters_reference.mjs /path/to/filters.ts
 * Covers ID/cwd/created-at predicates, not live projections, storage or ordering.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';
const path = process.argv[2];
if (!path || process.argv.length !== 3) throw new Error('Pass the pinned session-query/src/filters.ts path');
const source = (await readFile(path, 'utf8')).replace(/\n+$/, '');
assert.equal(createHash('sha256').update(source).digest('hex'),
  '847e08330dce97a3deba14397fe108cd1b28830a9160e2b78e7fe1bb1b1614b4',
  'reference differs from pinned DeepSeek 687f282e8625c6b8d11ff58211a90524be2e4317');
class SessionQueryError extends Error { constructor(message, code) { super(message); this.code = code; } }
const config = new vm.SyntheticModule(['SessionQueryError'], function () { this.setExport('SessionQueryError', SessionQueryError); });
const module = new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: path });
await module.link(name => { assert.equal(name, './config.ts'); return config; });
await module.evaluate();
const { materializeSessionResultFilters, filterSessionResults } = module.namespace;
const fixtures = JSON.parse(await readFile(new URL('../crates/kirin-store/tests/fixtures/session_filters.json', import.meta.url), 'utf8'));
const records = fixtures.records.map(r => ({ header: { id: r.id, cwd: r.cwd, createdAt: r.time }, live: false, persisted: true }));
for (const test of fixtures.cases) {
  const q = test.query, filters = [];
  if (q.ids !== undefined) filters.push({ kind: 'id', values: q.ids });
  if (q.cwds !== undefined) filters.push({ kind: 'cwd', values: q.cwds });
  if (q.from !== undefined || q.to !== undefined) filters.push({ kind: 'created-at', from: q.from, to: q.to });
  if (test.expected === null) {
    assert.throws(() => materializeSessionResultFilters(filters), e => e.code === 'SESSION_QUERY_INVALID_FILTER', test.name);
    continue;
  }
  const actual = filterSessionResults(records, materializeSessionResultFilters(filters)).map(r => r.header.id);
  assert.deepEqual(actual, test.expected, test.name);
}
console.log(`DeepSeek session filters: ${fixtures.cases.length} shared cases passed`);
