/**
 * Execute actual pinned scope parent functions and ScopedLayers merge on shared histories.
 * Node 24: node --experimental-vm-modules scripts/check_mcp_resource_parents_reference.mjs scope-index.ts scope-store.ts
 * Sources: deepseek-ai/deepseek-harness 687f282e8625c6b8d11ff58211a90524be2e4317,
 * packages/core/scope/src/{index,store}.ts. Cordis import, context creation and
 * synchronous effect ownership are controlled adapters; no Cordis runtime,
 * resource service, SDK, transport or asynchronous teardown is executed here.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';
assert.equal(process.argv.length, 4, 'pass pinned scope index.ts and store.ts paths');
async function load(path, hash) {
  const source = await readFile(path, 'utf8');
  assert.equal(createHash('sha256').update(source).digest('hex'), hash, 'reference source differs from pinned snapshot');
  let javascript;
  try { javascript = stripTypeScriptTypes(source, {mode:'transform'}); }
  catch (error) { throw new Error('Use Node 24: this reference requires TypeScript parameter-property transformation (removed in Node 26)', {cause:error}); }
  return new vm.SourceTextModule(javascript, { identifier: path });
}
const scope = await load(process.argv[2], '074b8f0c3fa2e240effd0a7e65c54be7c14debc1e53bb712334ce20d15affe4a');
const store = await load(process.argv[3], 'e2f6c98e271cbae483393ccd1e5212a255def165a8a591d308efbd827af67278');
class Context { static filter = Symbol('controlled-context-filter'); }
const cordis = new vm.SyntheticModule(['Context'], function () { this.setExport('Context', Context); });
await scope.link((specifier) => {
  if (specifier === './store.ts') return store;
  if (specifier === './index.ts') return scope;
  assert.equal(specifier, '@deepseek-ai/cordis');
  return cordis;
});
await scope.evaluate();
function context() {
  const ctx = {
    plugin() { return { ctx: { extend(values) { return Object.assign(Object.create(ctx), values); } }, dispose() {} }; },
    effect(generator) {
      const undos = [];
      let active = true;
      const dispose = () => { if (active) { active = false; for (const undo of undos.reverse()) undo(); } };
      try { for (const undo of generator()) undos.push(undo); } catch (error) { dispose(); throw error; }
      return dispose;
    },
  };
  return ctx;
}
const cases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/deepseek_resource_parents.json', import.meta.url), 'utf8'));
for (const test of cases) {
  const { bindScopeParent, createScope, ScopedLayers, NamedEntries } = scope.namespace;
  const root = context();
  const keys = [undefined, {}, {}, {}, {}];
  const contexts = keys.map(key => key === undefined ? root : createScope(root, key).ctx);
  const layers = new ScopedLayers(() => ({ servers: new NamedEntries(() => new Error('duplicate')), isEmpty() { return this.servers.isEmpty(); } }), () => {});
  const bindings = new Map();
  const registrations = new Map();
  for (const [step, command] of test.commands.entries()) {
    const run = () => {
      const key = keys[command.scope];
      switch (command.op) {
        case 'register': {
          const dispose = layers.effect(contexts[command.scope], layer => layer.servers.insert('docs', command.id), {label:'reference.provider'});
          registrations.set(command.scope, dispose); break;
        }
        case 'dispose': registrations.get(command.scope)?.(); break;
        case 'bind': bindings.set(command.scope, bindScopeParent(key, keys[command.parent])); break;
        case 'rebind': bindings.get(command.scope).rebind(keys[command.parent]); break;
        case 'drop_binding': bindings.delete(command.scope); break;
        case 'check': assert.deepEqual(keys.map(key => layers.merge(key, layer => layer.servers).get('docs') ?? null), command.selected, test.name); break;
        default: throw new Error(`unknown operation ${command.op}`);
      }
    };
    if (command.error) assert.throws(run, undefined, `${test.name}, step ${step}`);
    else run();
  }
  for (const dispose of registrations.values()) dispose();
}
console.log(`${cases.length} shared parent-binding/visibility histories passed`);
