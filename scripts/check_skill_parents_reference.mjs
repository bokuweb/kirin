/**
 * Execute the actual pinned Cordis runtime, scopes and SkillRegistry on the
 * same histories as kirin-skills/tests/parent_conformance.rs. No runtime/service stubs.
 * Node 24: node --experimental-vm-modules scripts/check_skill_parents_reference.mjs UPSTREAM_ROOT
 * Download paths in fixtures/deepseek_skill_registry_sources.json from the
 * recorded commit into UPSTREAM_ROOT, preserving their relative paths.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';

assert.equal(process.argv.length, 3, 'pass the pinned upstream source root');
const root = resolve(process.argv[2]);
const manifest = JSON.parse(readFileSync(new URL('./fixtures/deepseek_skill_registry_sources.json', import.meta.url), 'utf8'));
assert.equal(manifest.commit, '687f282e8625c6b8d11ff58211a90524be2e4317');
const aliases = {
  '@deepseek-ai/cordis': 'vendor/cordis/src/index.ts',
  '@deepseek-ai/cosmokit': 'vendor/cosmokit/src/index.ts',
  '@deepseek-ai/schemastery': 'vendor/schemastery/src/index.ts',
  '@deepseek-ai/dsh-scope': 'packages/core/scope/src/index.ts',
  '@deepseek-ai/dsh-util-values': 'packages/util/values/src/index.ts',
};
const modules = new Map();
function dependency(specifier, parent) {
  if (specifier.startsWith('.')) return resolve(dirname(parent), specifier);
  assert.ok(Object.hasOwn(aliases, specifier), `unapproved import: ${specifier}`);
  return resolve(root, aliases[specifier]);
}
function load(path) {
  if (modules.has(path)) return modules.get(path);
  const key = relative(root, path).split('\\').join('/');
  assert.ok(Object.hasOwn(manifest.sha256, key), `unapproved source: ${key}`);
  const source = readFileSync(path);
  assert.equal(createHash('sha256').update(source).digest('hex'), manifest.sha256[key], `source hash: ${key}`);
  let javascript;
  try { javascript = stripTypeScriptTypes(source.toString('utf8'), { mode: 'transform' }); }
  catch (error) { throw new Error('Use Node 24; TypeScript transformation was removed in Node 26', { cause: error }); }
  const module = new vm.SourceTextModule(javascript, { identifier: path });
  modules.set(path, module);
  for (const specifier of module.dependencySpecifiers) load(dependency(specifier, path));
  return module;
}
const entry = load(resolve(root, 'packages/skill/skill/src/index.ts'));
await entry.link((specifier, parent) => modules.get(dependency(specifier, parent.identifier)));
await entry.evaluate();
assert.equal(modules.size, Object.keys(manifest.sha256).length, 'manifest must match the executed dependency graph');
const { Context } = modules.get(resolve(root, aliases['@deepseek-ai/cordis'])).namespace;
const { bindScopeParent, createScope } = modules.get(resolve(root, aliases['@deepseek-ai/dsh-scope'])).namespace;
const cases = JSON.parse(readFileSync(new URL('../crates/kirin-skills/tests/fixtures/deepseek_skill_parents.json', import.meta.url), 'utf8'));

for (const test of cases) {
  const ctx = new Context();
  const scopes = [];
  const registrations = new Map();
  const signals = [];
  const warnings = [];
  try {
    ctx.logger.exporter({ colors: false, levels: { default: 3 }, export(message) {
      if (message.type === 'warn') warnings.push(String(message.args[0]));
    } });
    await ctx.plugin(entry.namespace.default, { collectCacheMaxEntries: test.capacity });
    const keys = [undefined, {}, {}, {}, {}];
    // Mint from a real dependency-injected plugin so that scopes inherit the
    // service capability and own their provider effects through actual fibers.
    await ctx.plugin({ inject: ['skills'], apply(inner) {
      scopes.push(...keys.map(key => key === undefined ? { ctx: inner } : createScope(inner, key)));
    } });
    const bindings = new Map();
    for (const [step, command] of test.commands.entries()) {
      const label = `${test.name}, step ${step}: ${JSON.stringify(command)}`;
      const run = async () => {
        switch (command.op) {
          case 'register': {
            const state = { body: command.id, complete: command.complete ?? true, fail: command.fail ?? false };
            const definition = () => ({ name: 'research', description: state.body, source: 'custom', provider: command.provider,
              invocation: { modelInvocable: true, userInvocable: true }, content: state.body });
            let control;
            const dispose = scopes[command.scope].ctx.skills.registerProvider(value => {
              control = value; signals.push(value.signal);
              return { name: command.provider,
                list: () => {
                  if (state.fail) throw new Error('fixture unavailable');
                  return { candidates: [{ ...definition(), rank: command.rank, locator: command.id }], complete: state.complete };
                },
                get: candidate => { assert.equal(candidate.locator, command.id, label); return definition(); } };
            });
            registrations.set(command.id, { state, control, dispose }); break;
          }
          case 'dispose': await registrations.get(command.id).dispose(); break;
          case 'dispose_scope': await scopes[command.scope].dispose(); break;
          case 'update': {
            const registration = registrations.get(command.id);
            registration.state.body = command.body;
            registration.state.complete = command.complete ?? true;
            registration.state.fail = command.fail ?? false;
            registration.control.invalidate(); break;
          }
          case 'bind': bindings.set(command.scope, bindScopeParent(keys[command.scope], keys[command.parent])); break;
          case 'rebind': bindings.get(command.scope).rebind(keys[command.parent]); break;
          case 'drop_binding': bindings.delete(command.scope); break;
          case 'check': {
            for (const [node, selected] of command.selected.entries()) {
              const options = { scope: keys[node] };
              const warningStart = warnings.length;
              const snapshot = await ctx.skills.snapshot(options);
              if (command.issues) {
                const failed = command.issues[node].filter(issue => issue[2] === 'failed').map(issue => issue[1]).sort();
                const actual = warnings.slice(warningStart).flatMap(message => {
                  const match = /^skill provider "(.*)" skipped: Error: fixture unavailable$/.exec(message);
                  return match ? [match[1]] : [];
                }).sort();
                assert.deepEqual(actual, failed, `${label}, view ${node}: actual provider warnings`);
              }
              assert.equal(snapshot.complete, command.complete?.[node] ?? true, label);
              assert.deepEqual(snapshot.skills.map(skill => [skill.description, skill.provider]), selected === null ? [] : [selected], label);
              if (snapshot.complete) {
                const loaded = await ctx.skills.get('research', options);
                assert.equal(loaded?.content ?? null, selected?.[0] ?? null, label);
              }
            }
            break;
          }
          default: throw new Error(`unknown operation ${command.op}`);
        }
      };
      if (command.error) await assert.rejects(run, undefined, label);
      else await run();
    }
  } finally { await ctx.fiber.dispose(); }
  assert.ok(signals.every(signal => signal.aborted), `${test.name}: actual Cordis teardown must abort every provider`);
}
console.log(`${cases.length} shared skill-parent/provider histories passed against ${modules.size} hash-pinned actual runtime modules`);
