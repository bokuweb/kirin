/**
 * Run joint skills/resources histories against actual pinned Cordis, scope,
 * SkillRegistry, ToolRuntime, SystemPrompt and McpResourceRuntime. Only external
 * providers are fixtures. No service, scope or runtime behavior is replaced.
 * node --experimental-vm-modules scripts/check_joint_scopes_reference.mjs \
 *   UPSTREAM_ROOT /absolute/path/to/typescript/lib/typescript.js
 * Fetch every source/data path from fixtures/deepseek_joint_scope_sources.json
 * at the recorded commit, preserving paths. Use the recorded TypeScript 6.0.3.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import vm from 'node:vm';

assert.equal(process.argv.length, 4, 'pass upstream source root and TypeScript compiler path');
const root = resolve(process.argv[2]);
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
assert.equal(ts.version, '6.0.3', 'use the recorded compiler version');
const manifest = JSON.parse(readFileSync(new URL('./fixtures/deepseek_joint_scope_sources.json', import.meta.url), 'utf8'));
assert.equal(manifest.commit, '687f282e8625c6b8d11ff58211a90524be2e4317');
assert.deepEqual(manifest.external, ['node:module', 'node:fs', 'node:os']);
function checkedSource(file, hashes) {
  const key = relative(root, file).split('\\').join('/');
  assert.ok(Object.hasOwn(hashes, key), `unapproved source/data: ${key}`);
  const source = readFileSync(file);
  assert.equal(createHash('sha256').update(source).digest('hex'), hashes[key], `source/data hash: ${key}`);
  return source;
}
// The real LLM attribution module uses createRequire(import.meta.url) to read
// this package.json. Verify that data dependency before evaluating any module.
for (const file of Object.keys(manifest.data)) checkedSource(resolve(root, file), manifest.data);
const modules = new Map();
function dependency(specifier, parent) {
  if (manifest.external.includes(specifier)) return specifier;
  if (specifier.startsWith('.')) return resolve(dirname(parent), specifier);
  assert.ok(Object.hasOwn(manifest.aliases, specifier), `unapproved import: ${specifier}`);
  return resolve(root, manifest.aliases[specifier]);
}
async function load(file) {
  if (modules.has(file)) return modules.get(file);
  if (manifest.external.includes(file)) {
    // Re-export the actual Node namespace, with no replacement behavior.
    const native = await import(file);
    const module = new vm.SyntheticModule(Object.keys(native), function () {
      for (const [name, value] of Object.entries(native)) this.setExport(name, value);
    }, { identifier: file });
    modules.set(file, module);
    return module;
  }
  const source = checkedSource(file, manifest.sha256);
  const javascript = ts.transpileModule(source.toString('utf8'), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
  }).outputText;
  const module = new vm.SourceTextModule(javascript, {
    identifier: file,
    initializeImportMeta(meta) { meta.url = pathToFileURL(file).href; },
  });
  modules.set(file, module);
  for (const specifier of module.dependencySpecifiers) await load(dependency(specifier, file));
  return module;
}
const resource = await load(resolve(root, 'packages/mcp/mcp-resources/src/index.ts'));
const skill = await load(resolve(root, 'packages/skill/skill/src/index.ts'));
const prompt = await load(resolve(root, 'packages/core/system-prompt/src/index.ts'));
for (const module of modules.values()) {
  if (module.status === 'unlinked') {
    await module.link((specifier, parent) => modules.get(dependency(specifier, parent.identifier)));
  }
}
assert.equal(modules.size, Object.keys(manifest.sha256).length + manifest.external.length,
  'manifest must match the executed dependency graph');
await resource.evaluate();
await prompt.evaluate();
await skill.evaluate();
const namespace = alias => modules.get(resolve(root, manifest.aliases[alias])).namespace;
const { Context } = namespace('@deepseek-ai/cordis');
const { bindScopeParent, createScope } = namespace('@deepseek-ai/dsh-scope');
const tools = namespace('@deepseek-ai/dsh-tools');

const cases = [
  ...JSON.parse(readFileSync(new URL('../crates/kirin-skills/tests/fixtures/deepseek_joint_scopes.json', import.meta.url), 'utf8')),
  ...JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_owned_scopes.json', import.meta.url), 'utf8')),
  ...JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_nested_scopes.json', import.meta.url), 'utf8')),
];
for (const test of cases) {
  const ctx = new Context();
  const keys = [undefined, {}, {}, {}, {}];
  const scopes = [], bindings = new Map(), registrations = new Map();
  const signals = [];
  try {
    await ctx.plugin(prompt.namespace.default);
    await ctx.plugin(tools.default);
    await ctx.plugin(resource.namespace.default);
    await ctx.plugin(skill.namespace.default, { collectCacheMaxEntries: 8 });
    await ctx.plugin({ inject: ['tools', 'mcpResources', 'skills'], apply(inner) {
      scopes.push(...keys.map(key => key === undefined ? { ctx: inner } : createScope(inner, key)));
    } });
    for (const [step, command] of test.commands.entries()) {
      const label = `${test.name}, step ${step}: ${JSON.stringify(command)}`;
      const run = async () => {
        switch (command.op) {
          case 'register': {
            const definition = () => ({ name: 'research', description: command.id, source: 'custom', provider: 'shared',
              invocation: { modelInvocable: true, userInvocable: true }, content: command.id });
            const disposeSkill = scopes[command.scope].ctx.skills.registerProvider(control => {
              signals.push(control.signal);
              return { name: 'shared', list: () => ({ candidates: [{ ...definition(), rank: 0, locator: command.id }], complete: true }),
                get: candidate => { assert.equal(candidate.locator, command.id, label); return definition(); } };
            });
            const disposeResource = scopes[command.scope].ctx.mcpResources.register('docs', {
              async request(request) { assert.deepEqual(request, { method: 'resources/read', uri: 'docs://same' }, label);
                return { provider: command.id }; },
            });
            registrations.set(command.id, { disposeSkill, disposeResource }); break;
          }
          case 'dispose_skill': await registrations.get(command.id).disposeSkill(); break;
          case 'dispose_resource': await registrations.get(command.id).disposeResource(); break;
          case 'dispose_scope': await scopes[command.scope].dispose(); break;
          case 'nest': scopes[command.scope] = createScope(scopes[command.parent].ctx, keys[command.scope]); break;
          case 'forget_handles': registrations.delete(command.id); break;
          // `via` identifies the Kirin API used. Actual Cordis has one host binding.
          case 'bind': bindings.set(command.scope, bindScopeParent(keys[command.scope], keys[command.parent])); break;
          case 'rebind': bindings.get(command.scope).rebind(keys[command.parent]); break;
          case 'drop_binding': bindings.delete(command.scope); break;
          case 'check':
            for (let node = 0; node < keys.length; node++) {
              const scope = keys[node];
              const snapshot = await ctx.skills.snapshot({ scope });
              assert.equal(snapshot.complete, true, label);
              assert.deepEqual(snapshot.skills.map(s => s.description), command.skills[node] === null ? [] : [command.skills[node]], label);
              const loaded = await ctx.skills.get('research', { scope });
              assert.equal(loaded?.content ?? null, command.skills[node], label);
              const schemas = ctx.tools.schemas(scope);
              const expectedTools = command.resources[node] === null ? [] : ['list_mcp_resource_templates', 'list_mcp_resources', 'read_mcp_resource'];
              assert.deepEqual(schemas.map(s => s.name).sort(), expectedTools, label);
              const assembly = await ctx.systemPrompt.assemble({ scope });
              assert.deepEqual(assembly.tools.map(s => s.name).sort(), expectedTools, label);
              const result = await ctx.tools.execute({ callId: 'joint-call', name: 'read_mcp_resource',
                arguments: { server: 'docs', uri: 'docs://same' }, agent: scope, signal: new AbortController().signal });
              if (command.resources[node] === null) assert.equal(result.isError, true, label);
              else { assert.equal(result.isError, false, label); assert.deepEqual(result.value, { provider: command.resources[node] }, label); }
            }
            break;
          default: throw new Error(`unknown joint operation ${command.op}`);
        }
      };
      if (command.error) await assert.rejects(run, undefined, label);
      else await run();
    }
  } finally { await ctx.fiber.dispose(); }
  assert.ok(signals.every(s => s.aborted), `${test.name}: actual Cordis teardown must abort skill providers`);
}
// Exercise actual Cordis inertia, including a raw disposer already claimed by
// another caller. The Rust owner joins synchronous adapter teardown; this probe
// does not claim Rust implements arbitrary Cordis async effects.
{
  const ctx = new Context();
  const owner = createScope(ctx, {});
  const events = [];
  let entered, release;
  const started = new Promise(resolve => { entered = resolve; });
  const gate = new Promise(resolve => { release = resolve; });
  owner.ctx.fiber.effect(() => () => { events.push('first'); });
  owner.ctx.fiber.effect(() => async () => { events.push('middle'); entered(); await gate; });
  owner.ctx.fiber.effect(() => () => { events.push('last'); });
  const raw = owner.rawDispose();
  try {
    await started;
    let finished = false;
    const first = owner.dispose().then(() => { finished = true; });
    const second = owner.dispose();
    await Promise.resolve();
    await Promise.resolve();
    assert.equal(finished, false, 'scope disposal must join previously claimed raw teardown');
    // Cordis invokes all effect disposers in reverse order and joins their
    // async work; a suspended disposer does not postpone the next invocation.
    assert.deepEqual(events, ['last', 'middle', 'first']);
    release();
    await Promise.all([raw, first, second]);
    assert.deepEqual(events, ['last', 'middle', 'first']);
  } finally { release(); await ctx.fiber.dispose(); }
}
// Ownership follows plugin fibers, independently of routing parent bindings.
// An ancestor must join a descendant's already-claimed raw teardown even when
// the intermediate raw disposer has also been claimed before ancestor close.
{
  const ctx = new Context();
  const parent = createScope(ctx, {});
  const child = createScope(parent.ctx, {});
  const leaf = createScope(child.ctx, {});
  let entered, release;
  const started = new Promise(resolve => { entered = resolve; });
  const gate = new Promise(resolve => { release = resolve; });
  let settled = false;
  leaf.ctx.fiber.effect(() => async () => { entered(); await gate; settled = true; });
  const deadline = setTimeout(() => { throw new Error('nested ownership teardown did not settle'); }, 5000);
  try {
    const leafRaw = leaf.rawDispose();
    await started;
    const childRaw = child.rawDispose();
    let finished = false;
    const first = parent.dispose().then(() => { finished = true; });
    const second = parent.dispose();
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(finished, false, 'ancestor must join already-claimed descendant teardown');
    assert.equal(settled, false);
    release();
    await Promise.all([leafRaw, childRaw, first, second]);
    assert.equal(settled, true);
    assert.throws(() => createScope(child.ctx, {}), /inactive context/);
  } finally { release(); await ctx.fiber.dispose(); clearTimeout(deadline); }
}
const { checkScopeEffects } = await import('./scope_effect_cases.mjs');
const effectCases = await checkScopeEffects(Context, createScope);
const { checkScopedValues, checkAnonymousValues, checkLiveValues } = await import('./scoped_value_cases.mjs');
const valueCases = await checkScopedValues(Context, namespace('@deepseek-ai/dsh-scope'));
const anonymousCases = await checkAnonymousValues(Context, namespace('@deepseek-ai/dsh-scope'));
const liveCases = checkLiveValues(namespace('@deepseek-ai/dsh-scope'));
console.log(`${cases.length} shared joint skills/resource histories, ${effectCases} async effect histories, ${valueCases} named registry histories, ${anonymousCases} anonymous registry histories, ${liveCases} live iteration histories and actual Cordis flat/nested disposal-join probes passed against ${Object.keys(manifest.sha256).length} actual hash-pinned TS modules and real Node builtins`);
