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
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadMcpResourceRuntime } from './pinned_mcp_resource_runtime.mjs';

assert.equal(process.argv.length, 4, 'pass upstream source root and TypeScript compiler path');
const root = resolve(process.argv[2]);
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { resource, prompt, serverContext, namespace, manifest } = await loadMcpResourceRuntime(root, ts);
const { registerServerContext } = serverContext.namespace;
const snapshotPath = new URL('../crates/kirin-mcp/tests/fixtures/deepseek_mcp_prompt_snapshots.json', import.meta.url);
// Record only when explicitly updating the checked fixture against verified actual
// sources. Ordinary runs compare every rendered MCP contribution byte-for-byte.
const updateSnapshots = process.env.KIRIN_UPDATE_MCP_PROMPT_SNAPSHOTS === '1';
const expectedSnapshots = updateSnapshots ? undefined : JSON.parse(readFileSync(snapshotPath, 'utf8'));
const snapshots = { commit: manifest.commit, prompts: [], histories: {} };
const promptIndices = new Map();
function recordPrompt(history, step, scope, text) {
  if (!promptIndices.has(text)) {
    promptIndices.set(text, snapshots.prompts.length);
    snapshots.prompts.push(text);
  }
  (snapshots.histories[history] ??= {})[step] ??= [];
  snapshots.histories[history][step][scope] = promptIndices.get(text);
  if (expectedSnapshots) {
    const index = expectedSnapshots.histories[history]?.[step]?.[scope];
    assert.equal(text, expectedSnapshots.prompts[index], `${history}, step ${step}, scope ${scope}: rendered MCP prompt`);
  }
}
const instructionText = id => `Literal ${'${value}'} {{secret}} 日本語 [provider:${id}]`;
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
  const checkVisible = async (visible, guidanceNames, step = 'disposed') => {
    assert.equal(visible.length, keys.length);
    for (const [scope, servers] of visible.entries()) {
      trace.length = 0;
      const names = Object.keys(servers).sort();
      if (guidanceNames) assert.deepEqual(names, guidanceNames[scope], 'shared literal guidance order');
      assert.deepEqual(ctx.tools.schemas(keys[scope]).map(tool => tool.name).sort(), names.length ? resourceTools : []);
      const assembly = await ctx.systemPrompt.assemble({ scope: keys[scope] });
      const mcpSections = assembly.sections.filter(section =>
        section.name === 'mcp-resource-servers' || section.name.startsWith('mcp:'));
      recordPrompt(test.name, String(step), scope,
        prompt.namespace.renderPrompt({ ...assembly, sections: mcpSections }));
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
          case 'check': await checkVisible(command.visible, command.guidance_names, step); break;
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

if (updateSnapshots) writeFileSync(snapshotPath, `${JSON.stringify(snapshots, null, 2)}\n`);
else assert.deepEqual(snapshots, expectedSnapshots, 'all checked MCP prompt snapshots must be consumed');
console.log(`Actual SystemPrompt rendered ${Object.values(snapshots.histories).reduce((sum, steps) => sum + Object.values(steps).reduce((count, scopes) => count + scopes.length, 0), 0)} exact MCP prompt snapshots`);
