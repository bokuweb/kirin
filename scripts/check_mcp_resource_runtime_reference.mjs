/**
 * Execute the real pinned Cordis, ToolRuntime, SystemPrompt and McpResourceRuntime
 * and client server-context registration on the shared Rust histories. Only
 * external resource providers and their instruction snapshots are fixtures.
 *
 * node --experimental-vm-modules scripts/check_mcp_resource_runtime_reference.mjs \
 *   UPSTREAM_ROOT /absolute/path/to/typescript/lib/typescript.js
 *
 * Download the source/data paths in fixtures/deepseek_mcp_resource_runtime_sources.json
 * from its recorded commit, preserving paths. Supply TypeScript 6.0.3 (the pinned
 * upstream compiler family); decorators require its transformation, not Node's stripper.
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
const manifest = JSON.parse(readFileSync(new URL('./fixtures/deepseek_mcp_resource_runtime_sources.json', import.meta.url), 'utf8'));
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
const prompt = await load(resolve(root, 'packages/core/system-prompt/src/index.ts'));
const serverContext = await load(resolve(root, 'packages/mcp/mcp-client/src/server-context.ts'));
for (const module of modules.values()) {
  if (module.status === 'unlinked') {
    await module.link((specifier, parent) => modules.get(dependency(specifier, parent.identifier)));
  }
}
assert.equal(modules.size, Object.keys(manifest.sha256).length + manifest.external.length,
  'manifest must match the executed dependency graph');
await resource.evaluate();
await prompt.evaluate();
await serverContext.evaluate();
const { registerServerContext } = serverContext.namespace;
const instructionText = id => `Literal ${'${value}'} {{secret}} 日本語 [provider:${id}]`;
const namespace = alias => modules.get(resolve(root, manifest.aliases[alias])).namespace;
const { Context } = namespace('@deepseek-ai/cordis');
const { bindScopeParent, createScope } = namespace('@deepseek-ai/dsh-scope');
const tools = namespace('@deepseek-ai/dsh-tools');
const cases = JSON.parse(readFileSync(new URL('../crates/kirin-mcp/tests/fixtures/deepseek_resource_runtime.json', import.meta.url), 'utf8'));
// Reuse the earlier Rust parent/merge histories through the full service too.
// This is only fixture format conversion; service/context behavior is upstream.
const parentCases = JSON.parse(readFileSync(new URL('../crates/kirin-mcp/tests/fixtures/deepseek_resource_parents.json', import.meta.url), 'utf8'));
for (const test of parentCases) {
  const owners = new Map();
  cases.push({ name: test.name, commands: test.commands.map(command => {
    if (command.op === 'register') {
      if (!command.error) owners.set(command.scope, command.id);
      return { ...command, server: 'docs' };
    }
    if (command.op === 'dispose') return { ...command, id: owners.get(command.scope) };
    if (command.op === 'check') return { op: 'check', visible: command.selected.map(id => id === null ? {} : { docs: id }) };
    return command;
  }) });
}
const resourceTools = ['list_mcp_resource_templates', 'list_mcp_resources', 'read_mcp_resource'];

function deferred() {
  let resolve;
  const promise = new Promise(done => { resolve = done; });
  return { promise, resolve };
}
async function bounded(promise) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error('resource runtime history timed out')), 5000);
    })]);
  } finally { clearTimeout(timer); }
}
function expectedRequest(command) {
  const method = {
    list_mcp_resources: 'resources/list',
    list_mcp_resource_templates: 'resources/templates/list',
    read_mcp_resource: 'resources/read',
  }[command.tool];
  assert.ok(method, `unknown tool ${command.tool}`);
  const request = { method };
  for (const key of ['cursor', 'uri']) {
    if (Object.hasOwn(command.arguments, key)) request[key] = command.arguments[key];
  }
  return request;
}
function expectedValue(command) {
  return { provider: command.provider, request: expectedRequest(command) };
}
function checkResult(result, command) {
  assert.equal(result.isError, command.error ?? false, JSON.stringify(result));
  if (!command.error) {
    assert.deepEqual(result.value, expectedValue(command));
    assert.equal(result.content.length, 1);
    assert.equal(result.content[0].type, 'text');
    const prefix = `MCP server: ${command.arguments.server}\n`;
    assert.ok(result.content[0].text.startsWith(prefix));
    assert.deepEqual(JSON.parse(result.content[0].text.slice(prefix.length)), expectedValue(command));
  }
}

for (const test of cases) {
  const ctx = new Context();
  const keys = [undefined, {}, {}, {}, {}];
  const scopes = [];
  const trace = [];
  const registrations = new Map();
  const bindings = new Map();
  const pending = new Map();
  const invoke = command => ctx.tools.execute({
    callId: 'shared-resource-runtime', name: command.tool, arguments: command.arguments,
    agent: keys[command.scope], signal: new AbortController().signal,
  });
  const checkTrace = command => assert.deepEqual(trace, command.provider === null ? [] : [{
    ...expectedValue(command), scope: command.scope,
  }]);
  const checkVisible = async (visible, guidanceNames) => {
    assert.equal(visible.length, keys.length);
    for (const [scope, servers] of visible.entries()) {
      trace.length = 0;
      const names = Object.keys(servers).sort();
      if (guidanceNames) assert.deepEqual(names, guidanceNames[scope], 'shared literal guidance order');
      assert.deepEqual(ctx.tools.schemas(keys[scope]).map(tool => tool.name).sort(), names.length ? resourceTools : []);
      const assembly = await ctx.systemPrompt.assemble({ scope: keys[scope] });
      assert.deepEqual(assembly.tools.map(tool => tool.name).sort(), names.length ? resourceTools : [],
        'model-facing tool schemas must follow the same caller scope');
      const guidance = assembly.sections.filter(section => section.name === 'mcp-resource-servers' && section.text !== '');
      assert.equal(guidance.length, names.length ? 1 : 0);
      if (names.length) {
        const text = guidance[0].text;
        const marker = 'as the server argument: ';
        assert.ok(text.includes(marker));
        assert.deepEqual(JSON.parse(text.slice(text.indexOf(marker) + marker.length, -1)), names);
      }
      const bodies = assembly.sections.filter(section => section.name.startsWith('mcp:') && section.text !== '');
      assert.deepEqual(Object.fromEntries(bodies.map(section => [section.name.slice(4), section.text])),
        Object.fromEntries(Object.entries(servers).map(([name, id]) => [name, instructionText(id)])),
        'server instructions must follow the same scope, shadowing and literal-text rules');
      assert.deepEqual(trace, [], 'catalog/prompt assembly must not read a resource');
      for (const server of names) {
        trace.length = 0;
        const command = { scope, tool: 'read_mcp_resource', arguments: { server, uri: 'docs://same' }, provider: servers[server] };
        checkResult(await bounded(invoke(command)), command);
        checkTrace(command);
      }
    }
  };
  try {
    await ctx.plugin(prompt.namespace.default);
    await ctx.plugin(tools.default);
    await ctx.plugin(resource.namespace.default);
    // Real injected contexts and real Cordis fibers own every registration.
    await ctx.plugin({ inject: ['tools', 'mcpResources'], apply(inner) {
      scopes.push(...keys.map(key => key === undefined ? { ctx: inner } : createScope(inner, key)));
    } });
    for (const [step, command] of test.commands.entries()) {
      const label = `${test.name}, step ${step}: ${JSON.stringify(command)}`;
      const mutation = ['register', 'dispose', 'dispose_scope', 'bind', 'rebind', 'drop_binding'].includes(command.op);
      if (mutation) trace.length = 0;
      const run = async () => {
        switch (command.op) {
          case 'register': {
            const entered = deferred();
            const release = deferred();
            const provider = {
              async request(request, exec) {
                const value = { provider: command.id, request };
                trace.push({ ...value, scope: keys.indexOf(exec.agent) });
                entered.resolve();
                if (command.hold) await release.promise;
                if (command.fail) throw new Error('provider failure');
                return value;
              },
            };
            if (command.error) {
              // Preserve the shared admission-error probe at the public registry
              // boundary; Cordis inject callbacks report failures asynchronously.
              const dispose = scopes[command.scope].ctx.mcpResources.register(command.server, provider);
              await dispose();
              break;
            }
            const fiber = scopes[command.scope].ctx.plugin({ apply(inner) {
              registerServerContext(inner, command.server, {
                resources: provider, instructions: () => instructionText(command.id),
              });
            } });
            try { await fiber; } catch (error) { await fiber.dispose(); throw error; }
            const dispose = () => fiber.dispose();
            registrations.set(command.id, { dispose, entered, release });
            break;
          }
          case 'dispose': await registrations.get(command.id).dispose(); break;
          case 'dispose_scope': await scopes[command.scope].dispose(); break;
          case 'bind': bindings.set(command.scope, bindScopeParent(keys[command.scope], keys[command.parent])); break;
          case 'rebind': bindings.get(command.scope).rebind(keys[command.parent]); break;
          case 'drop_binding': bindings.delete(command.scope); break;
          case 'check': await checkVisible(command.visible, command.guidance_names); break;
          case 'call': {
            trace.length = 0;
            checkResult(await bounded(invoke(command)), command);
            checkTrace(command);
            break;
          }
          case 'start': {
            trace.length = 0;
            const task = invoke(command);
            // Observe an early rejection while waiting for provider entry.
            task.catch(() => {});
            const registration = registrations.get(command.provider);
            await bounded(registration.entered.promise);
            checkTrace(command);
            pending.set(command.id, { task, registration, command });
            break;
          }
          case 'finish': {
            const call = pending.get(command.id);
            call.registration.release.resolve();
            checkResult(await bounded(call.task), call.command);
            pending.delete(command.id);
            break;
          }
          default: throw new Error(`unknown command ${command.op}`);
        }
      };
      // Tool errors are result envelopes; registration/binding errors throw.
      if (command.error && command.op !== 'call') await assert.rejects(run, undefined, label);
      else {
        try { await bounded(run()); }
        catch (cause) { throw new Error(label, { cause }); }
      }
      if (mutation) assert.deepEqual(trace, [], `${label}: registry mutation must not read a resource`);
    }
    assert.equal(pending.size, 0);
    for (const registration of registrations.values()) await registration.dispose();
    await checkVisible([{}, {}, {}, {}, {}]);
  } finally {
    for (const registration of registrations.values()) registration.release.resolve();
    await bounded(ctx.fiber.dispose());
  }
}
console.log(`${cases.length} shared MCP runtime histories passed against ${Object.keys(manifest.sha256).length} hash-pinned actual source modules, actual Node builtins and one checked package.json`);
