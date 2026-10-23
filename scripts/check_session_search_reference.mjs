/** Execute actual pinned DeepSeek SQLite schema, query helpers, _querySessions and _queryEvents
 * against the shared Rust corpus. Time is zero for every document: Kirin's
 * checkpoints have message indices but no per-event timestamps.
 * node --experimental-vm-modules scripts/check_session_search_reference.mjs /path/to/sqlite/src
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import { join } from 'node:path';
import vm from 'node:vm';
const root = process.argv[2];
assert.equal(process.argv.length, 3, 'Pass pinned session-query-sqlite/src directory');
const hashes = {
  'query.ts': 'b29363581b715a1eb50509d7c5ff039d7d4004926160cd88ffcbadaa44ca1c48',
  'index.ts': '72868e4ae967fee94967df5939ee092a582249ff7b37afc4fe0cf7660d48b8d3',
  'schema.ts': '2cc4c7c8e50409847599a048922d55ef4ffbd1ac2309502f3a5a06420bc1a28f',
};
const sources = {};
for (const [name, hash] of Object.entries(hashes)) {
  const source = await readFile(join(root,name),'utf8');
  assert.equal(createHash('sha256').update(source).digest('hex'),hash,
    `reference differs from DeepSeek 687f282e8625c6b8d11ff58211a90524be2e4317: ${name}`);
  sources[name] = source;
}
class SessionQueryError extends Error { constructor(message,code) { super(message);this.code=code; } }
// Metadata-filter conformance is covered separately. This corpus deliberately
// supplies empty filters, so these materializers cannot affect text or ranking.
const exports = { SessionQueryError, materializeSessionEventResultFilters: x=>x, materializeSessionResultFilters:x=>x };
const config = new vm.SyntheticModule(Object.keys(exports),function(){for(const [k,v] of Object.entries(exports))this.setExport(k,v);});
const query = new vm.SourceTextModule(stripTypeScriptTypes(sources['query.ts']));
await query.link(name=>{ assert.equal(name,'@deepseek-ai/dsh-session-query');return config; });
await query.evaluate();
const schema = await import(`data:text/javascript;base64,${Buffer.from(stripTypeScriptTypes(sources['schema.ts'])).toString('base64')}`);
const db = await schema.openSearchDatabase(':memory:','delete');
const context = vm.createContext({Buffer, ...Object.fromEntries(Object.getOwnPropertyNames(query.namespace).map(k=>[k,query.namespace[k]]))});
const index = sources['index.ts'];
const functions = index.slice(index.indexOf('function selectedDocumentsSql()'),index.indexOf('function observeLive('));
vm.runInContext(stripTypeScriptTypes(functions),context);
const method = index.slice(index.indexOf('  private _querySessions('), index.indexOf('  private _targetObservation(')).replaceAll('private ','');
const runner = vm.runInContext(stripTypeScriptTypes(`new (class {${method}})()`),context);
runner._requireDb = ()=>db;
const fixturePath = new URL('../crates/kirin-store/tests/fixtures/session_search.json',import.meta.url);
const fixtures = JSON.parse(await readFile(fixturePath,'utf8'));
for (const record of fixtures.records) {
  db.prepare('INSERT INTO persisted_sessions(id,version,created_at,revision,generation) VALUES (?,1,0,?,0)').run(record.id,'fixture');
  for(const [seq,raw] of record.texts.entries()) {
    const text = query.namespace.sanitizeFtsText(raw.trim());
    db.prepare('INSERT INTO persisted_docs(text,session_id,seq,type,time,surface,codepoint_length) VALUES (?,?,?,?,?,?,?)')
      .run(text,record.id,seq,'user/message',0,'user',Array.from(text).length);
  }
}
for(const test of fixtures.cases) {
  const normalized = query.namespace.normalizeSessionRequest({query:test.text,limit:100},{defaultLimit:100,maxLimit:100});
  const rows = runner._querySessions(normalized,0,{service:{}});
  const actual = rows.map(r=>({id:r.session_id,index:r.seq,matches:r.match_count,chars:r.document_length,
    snippet:query.namespace.makeSnippet(r.marked_text,test.snippet_chars)}));
  assert.deepEqual(actual,test.expected,`${test.text} / ${test.snippet_chars}`);
}
for (const test of fixtures.message_cases) {
  const normalized = query.namespace.normalizeEventRequest({sessionId:test.id, query:test.text, limit:test.limit},
    {defaultLimit:100,maxLimit:1000});
  const rows = runner._queryEvents(normalized,test.offset,{service:{}});
  const actual = rows.slice(0,test.limit).map(r=>({id:r.session_id,index:r.seq,matches:r.match_count,chars:r.document_length,
    snippet:query.namespace.makeSnippet(r.marked_text,test.snippet_chars)}));
  assert.deepEqual(actual,test.expected,`messages ${test.id} / ${test.text} / ${test.offset}`);
  assert.equal(rows.length > test.limit,test.more);
}
db.close();
console.log(`DeepSeek FTS5 actual SQL/helpers: ${fixtures.cases.length} session + ${fixtures.message_cases.length} message shared cases passed`);
