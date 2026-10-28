/**
 * Run the hash-pinned DeepSeek connection supervisor and syncTools, with actual
 * SDK 2.2.0 stdio/HTTP transports, against the same raw wire fixtures as Kirin.
 *
 * node --experimental-vm-modules scripts/check_mcp_recovery_reference.mjs \
 *   UPSTREAM_ROOT TYPESCRIPT_COMPILER SDK_PROJECT RUST_SHARED_RECOVERY_BINARY
 *
 * Source commit: 687f282e8625c6b8d11ff58211a90524be2e4317. Download the five
 * paths/hashes below and fixtures/deepseek_mcp_resource_runtime_sources.json
 * into UPSTREAM_ROOT. Stdio histories also execute actual Cordis scoped resource
 * registration and SystemPrompt assembly. Config admission and the credential-
 * scrubbing transport factory remain outside this comparison.
 * The transport factory seam constructs real SDK transports without modifying
 * any SDK methods. The registry/logger are observation fixtures. Unused schema
 * rendering and attachment admission fail closed. No simulated supervisor.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import vm from 'node:vm';
import { loadMcpResourceRuntime } from './pinned_mcp_resource_runtime.mjs';

assert.equal(process.argv.length, 6, 'Pass upstream root, TypeScript compiler, SDK project and fixture binary');
const [root, compiler, sdkRoot, fixture] = process.argv.slice(2).map(path => resolve(path));
const { default: ts } = await import(pathToFileURL(compiler));
assert.equal(ts.version, '6.0.3', 'use the pinned upstream compiler family');
const requireSdk = createRequire(pathToFileURL(join(sdkRoot, 'package.json')));
const sdk = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client')));
const { StdioClientTransport } = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client/stdio')));
assert.equal(JSON.parse(await readFile(join(sdkRoot, 'node_modules/@modelcontextprotocol/client/package.json'), 'utf8')).version, '2.2.0');
const hashes = {
  'packages/mcp/mcp-client/src/connection.ts': '06dc1b3a1297b8b23f6ac5c44f3ba6740716c76db71c28cfb8f14d6c0340030e',
  'packages/mcp/mcp-client/src/tools.ts': '59203150bda479a990afcdaf60483a35a836887926892e1074e02d0294c01af9',
  'packages/util/timeout/src/index.ts': 'cadc1aea5b85854f59ca68cee8b7d08c4ebdd378d1c8e081e0031423c262e6b1',
  'packages/util/values/src/index.ts': 'b550a5db58f714197e49c3a5bfb4c241f33b859c95f772957a50d89c3b917fd8',
  'packages/util/values/src/partial-json.ts': 'd06228f26e0c670dc18615082b5be283f72a1562220c977c3c5d54edc0b5971e',
};
const unavailable = () => { throw new Error('reference left the text-only supervisor boundary'); };
const externals = {
  '@modelcontextprotocol/client': sdk,
  '@deepseek-ai/dsh-attachment': { isImageAdmissionError: unavailable },
  '@deepseek-ai/dsh-tools': { assertSupportedJsonSchema: unavailable },
  'transport-fixture': { createTransport(config) {
    if (config.transport === 'http') return new sdk.StreamableHTTPClientTransport(new URL(config.url));
    assert.equal(config.transport, 'stdio');
    return new StdioClientTransport({ command: config.command, args: config.args, env: config.env });
  } },
};
const aliases = {
  '@deepseek-ai/dsh-timeout': 'packages/util/timeout/src/index.ts',
  '@deepseek-ai/dsh-util-values': 'packages/util/values/src/index.ts',
};
const modules = new Map();
for (const [file, hash] of Object.entries(hashes)) {
  const source = await readFile(join(root, file), 'utf8');
  assert.equal(createHash('sha256').update(source).digest('hex'), hash, `source hash: ${file}`);
  modules.set(file, new vm.SourceTextModule(ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText, { identifier: file }));
}
function dependency(specifier, parent) {
  if (specifier === './transport.ts' && parent.endsWith('/connection.ts')) return 'transport-fixture';
  if (specifier.startsWith('.')) return join(dirname(parent), specifier);
  return aliases[specifier] ?? specifier;
}
for (const module of [...modules.values()]) {
  for (const specifier of module.dependencySpecifiers) {
    const key = dependency(specifier, module.identifier);
    if (modules.has(key)) continue;
    const exports = key === 'node:crypto' || key === 'node:util' ? await import(key) : externals[key];
    assert.ok(exports, `unexpected reference dependency: ${key}`);
    modules.set(key, new vm.SyntheticModule(Object.keys(exports), function () {
      for (const [name, value] of Object.entries(exports)) this.setExport(name, value);
    }, { identifier: key }));
  }
}
const reference = modules.get('packages/mcp/mcp-client/src/connection.ts');
await reference.link((specifier, parent) => modules.get(dependency(specifier, parent.identifier)));
await reference.evaluate();
const { startConnection, resolveReconnectPolicy } = reference.namespace;
const scenarios = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/recovery.json', import.meta.url), 'utf8'));
async function events(directory) {
  try { return (await readFile(join(directory, 'wire.jsonl'), 'utf8')).split('\n').slice(0, -1).map(line => JSON.parse(line)); }
  catch (error) { if (error.code === 'ENOENT') return []; throw error; }
}
async function waitFor(predicate, describe) {
  const deadline = Date.now() + 8000;
  while (!await predicate()) {
    if (Date.now() >= deadline) throw new Error(`recovery observation exceeded outer bound${describe ? `: ${await describe()}` : ''}`);
    await delay(5);
  }
}
async function address() {
  const socket = createServer();
  await new Promise(done => socket.listen(0, '127.0.0.1', done));
  const address = `127.0.0.1:${socket.address().port}`;
  await new Promise((done, reject) => socket.close(error => error ? reject(error) : done()));
  return address;
}
async function released(address) {
  const socket = createServer();
  try {
    const [host, port] = address.split(':');
    await new Promise((done, reject) => {
      socket.once('error', reject);
      socket.listen(Number(port), host, done);
    });
  } finally {
    if (socket.listening) await new Promise(done => socket.close(done));
  }
}
function snapshot(registered, handle, generation) {
  assert.deepEqual([...registered.values()].map(tool => [tool.name, tool.description]).sort(), [
    ['mcp__server__read', `generation-${generation}`], ['mcp__server__write', `generation-${generation}`],
  ]);
  assert.equal(handle.instructions(), `### MCP server: server\n\nguidance-${generation}`);
}
const scopedRuntime = await loadMcpResourceRuntime(root, ts);
async function scopedPrompt(handle) {
  const { Context } = scopedRuntime.namespace('@deepseek-ai/cordis');
  const { createScope } = scopedRuntime.namespace('@deepseek-ai/dsh-scope');
  const tools = scopedRuntime.namespace('@deepseek-ai/dsh-tools');
  const { registerServerContext } = scopedRuntime.serverContext.namespace;
  const mcpPrompt = assembly => scopedRuntime.prompt.namespace.renderPrompt({
    ...assembly, sections: assembly.sections.filter(section =>
      section.name === 'mcp-resource-servers' || section.name.startsWith('mcp:')),
  });
  const ctx = new Context();
  const key = {};
  const nestedKey = {};
  const siblingKey = {};
  try {
    await ctx.plugin(scopedRuntime.prompt.namespace.default);
    await ctx.plugin(tools.default);
    await ctx.plugin(scopedRuntime.resource.namespace.default);
    let scope;
    await ctx.plugin({ inject: ['tools', 'mcpResources'], apply(inner) {
      scope = createScope(inner, key);
      createScope(scope.ctx, nestedKey, { parent: key });
      createScope(inner, siblingKey);
    } });
    const registration = scope.ctx.plugin({ apply(inner) { registerServerContext(inner, 'server', handle); } });
    await registration;
    async function isolated(scope) {
      const assembly = await ctx.systemPrompt.assemble({ scope });
      assert.equal(mcpPrompt(assembly), '', 'unrelated and retired scopes have no MCP prompt contribution');
      assert.deepEqual(assembly.tools, [], 'a connection must not expose resource tools outside its scope');
      assert.equal(assembly.sections.filter(section =>
        (section.name === 'mcp-resource-servers' || section.name.startsWith('mcp:')) && section.text !== '').length, 0,
      'a connection must not expose server names or guidance outside its scope');
    }
    return {
      async snapshot(generation, body = generation === undefined ? '' : `### MCP server: server\n\nguidance-${generation}`) {
        // Assemble the registered scope and its descendant alongside unrelated
        // scopes through the real asynchronous SystemPrompt service.
        await Promise.all([key, nestedKey].map(async scope => {
          const assembly = await ctx.systemPrompt.assemble({ scope });
          assert.deepEqual(assembly.tools.map(tool => tool.name).sort(),
            ['list_mcp_resource_templates', 'list_mcp_resources', 'read_mcp_resource']);
          const names = assembly.sections.filter(section => section.name === 'mcp-resource-servers' && section.text !== '');
          assert.equal(names.length, 1, 'connection outage must retain resource registration');
          const marker = 'as the server argument: ';
          assert.ok(names[0].text.includes(marker));
          assert.deepEqual(JSON.parse(names[0].text.slice(names[0].text.indexOf(marker) + marker.length, -1)), ['server']);
          const bodies = assembly.sections.filter(section => section.name.startsWith('mcp:') && section.text !== '');
          assert.deepEqual(bodies.map(section => [section.name, section.text]), body === '' ? [] :
            [['mcp:server', body]],
            'scoped prompt must consume the current successful connection snapshot');
          assert.equal(mcpPrompt(assembly),
            '## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: ["server"].'
            + (body === '' ? '' : `\n\n${body}`),
            'complete MCP contribution preserves literal whitespace and section separators');
        }));
        await Promise.all([undefined, siblingKey].map(isolated));
      },
      async retire() {
        await registration.dispose();
        await Promise.all([key, nestedKey, undefined, siblingKey].map(isolated));
      },
      dispose: () => ctx.fiber.dispose(),
    };
  } catch (error) {
    await ctx.fiber.dispose();
    throw error;
  }
}
const instructionCases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/instructions.json', import.meta.url), 'utf8'));
const expand = segments => segments.map(({ text, repeat }) => text.repeat(repeat)).join('');
for (const scenario of instructionCases) {
  for (const modern of [false, true]) {
    const directory = await mkdtemp(join(tmpdir(), 'kirin-reference-instructions-'));
    const socket = await address();
    const registered = new Map();
    let handle;
    let prompt;
    try {
      handle = startConnection({
        tools: { register(tool) {
          assert.ok(!registered.has(tool.name));
          registered.set(tool.name, tool);
          return () => { assert.equal(registered.get(tool.name), tool); registered.delete(tool.name); };
        } },
        logger: Object.fromEntries(['info', 'warn', 'error'].map(level => [level, () => {}])),
      }, {
        serverName: 'server', transport: 'stdio', command: fixture,
        args: ['--instructions-server', scenario.name, String(modern), directory, socket], env: {},
        failOnStartupError: true, toolCallTimeoutMs: 3000,
      }, resolveReconnectPolicy({ enabled: false, initialDelayMs: 10, maxDelayMs: 30000, maxAttempts: 2 }, 'test'));
      let timeout;
      let outcome;
      try {
        outcome = await Promise.race([handle.ready, new Promise((_, reject) => {
          timeout = setTimeout(() => reject(new Error(`instructions stalled: ${scenario.name}`)), 8000);
        })]);
      } finally { clearTimeout(timeout); }
      assert.equal(!outcome.error, scenario.expected !== null, `${scenario.name} modern=${modern}`);
      if (scenario.expected === null) assert.match(String(outcome.error), /server instructions exceed maxInstructionBytes/);
      const expected = scenario.expected === null ? '' : expand(scenario.expected);
      assert.equal(handle.instructions(), expected, `${scenario.name} modern=${modern}`);
      assert.equal(registered.size, scenario.expected === null ? 0 : 1);
      prompt = await scopedPrompt(handle);
      await prompt.snapshot(undefined, expected);
      await handle.dispose();
      assert.equal(registered.size, 0);
      assert.equal(handle.instructions(), '');
      await prompt.snapshot();
      const before = await events(directory);
      assert.equal(before.filter(event => event.request?.method === 'tools/list').length, scenario.expected === null ? 0 : 1);
      await released(socket);
    } finally {
      try { if (prompt) await prompt.dispose(); }
      finally { try { if (handle) await handle.dispose(); } finally { await rm(directory, { recursive: true, force: true }); } }
    }
    console.log(`Pinned DeepSeek supervisor/SDK literal instructions: ${scenario.name} modern=${modern} passed`);
  }
}
console.log(`Pinned DeepSeek supervisor/SDK literal instructions: ${instructionCases.length * 2} shared cases passed`);
if (process.env.KIRIN_MCP_INSTRUCTIONS_ONLY === '1') process.exit(0);
for (const scenario of scenarios) {
  const directory = await mkdtemp(join(tmpdir(), 'kirin-reference-recovery-'));
  const socket = await address();
  const registered = new Map();
  const logs = [];
  let handle;
  let prompt;
  try {
    handle = startConnection({
      tools: { register(tool) {
        assert.ok(!registered.has(tool.name), 'duplicate registration');
        registered.set(tool.name, tool);
        return () => { assert.equal(registered.get(tool.name), tool); registered.delete(tool.name); };
      } },
      logger: Object.fromEntries(['info', 'warn', 'error'].map(level => [level, message => logs.push({ level, message })])),
    }, {
      serverName: 'server', transport: 'stdio', command: fixture,
      args: ['--wire-server', scenario.name, directory, socket], env: {},
      failOnStartupError: true, toolCallTimeoutMs: 3000,
    }, resolveReconnectPolicy({ enabled: scenario.enabled, initialDelayMs: 10, maxDelayMs: 30000, maxAttempts: 2 }, 'test'));
    assert.deepEqual(await handle.ready, {});
    prompt = await scopedPrompt(handle);
    snapshot(registered, handle, 1);
    await prompt.snapshot(1);
    const execution = () => ({ signal: new AbortController().signal });
    await assert.rejects(registered.get('mcp__server__write').execute({}, execution()), 'accepted call without a reply must fail');
    if (scenario.enabled) {
      for (let generation = 2; generation <= scenario.expected_initializations; generation++) {
        await waitFor(async () => (await events(directory)).some(event => event.event === 'catalog-held' && event.generation === generation));
        snapshot(registered, handle, 1);
        await prompt.snapshot(1);
        if (scenario.outcome === 'disposed') break;
        await writeFile(join(directory, `release-${generation}`), '');
      }
    }
    switch (scenario.outcome) {
      case 'recovered': {
        const generation = scenario.expected_initializations;
        await waitFor(() => handle.instructions().includes(`guidance-${generation}`));
        snapshot(registered, handle, generation);
        await prompt.snapshot(generation);
        assert.deepEqual(await registered.get('mcp__server__read').execute({}, execution()), {
          content: [], structuredContent: { generation },
        });
        break;
      }
      case 'withdrawn':
        await waitFor(() => registered.size === 0);
        await delay(100);
        assert.equal(registered.size, 0);
        assert.equal(handle.instructions(), '');
        await prompt.snapshot();
        assert.ok(logs.some(log => log.level === 'error' && log.message.includes('giving up after 2')));
        break;
      case 'retained':
        await delay(100);
        snapshot(registered, handle, 1);
        await prompt.snapshot(1);
        await assert.rejects(registered.get('mcp__server__read').execute({}, execution()));
        break;
      case 'disposed': break;
      default: throw new Error(`unknown outcome: ${scenario.outcome}`);
    }
    await handle.dispose();
    assert.equal(registered.size, 0);
    assert.equal(handle.instructions(), '');
    await prompt.snapshot();
    const before = await events(directory);
    await delay(100);
    assert.deepEqual(await events(directory), before, 'closed supervisor must remain quiescent');
    await released(socket);
    assert.ok(!before.some(event => event.event === 'overlap'));
    const requests = before.filter(event => event.request).map(event => event.request);
    assert.equal(requests.filter(r => r.method === 'server/discover').length, scenario.expected_initializations, 'each automatic SDK negotiation probes discovery');
    assert.equal(requests.filter(r => r.method === 'initialize').length, scenario.modern ? 0 : scenario.expected_initializations);
    assert.equal(requests.filter(r => r.method === 'tools/list').length, scenario.expected_initializations);
    assert.deepEqual(requests.filter(r => r.method === 'tools/call').map(r => r.params.name),
      scenario.outcome === 'recovered' ? ['write', 'read'] : ['write']);
    for (let generation = 1; generation <= scenario.expected_initializations; generation++) {
      const generationRequests = before.filter(event => event.generation === generation && event.request?.id !== undefined).map(event => event.request);
      const hasCall = generation === 1 || (scenario.outcome === 'recovered' && generation === scenario.expected_initializations);
      const handshake = scenario.modern ? 'server/discover' : 'initialize';
      assert.deepEqual(generationRequests.map(request => request.method), hasCall
        ? [handshake, 'tools/list', 'tools/call'] : [handshake, 'tools/list']);
    }
    // SDK auto uses a disposable probe process, then a separate session process.
    // Request IDs are scoped to a transport, not the logical recovery generation.
    for (const pid of new Set(before.filter(event => event.request?.id !== undefined).map(event => event.pid))) {
      const processRequests = before.filter(event => event.pid === pid && event.request?.id !== undefined).map(event => event.request);
      assert.equal(new Set(processRequests.map(request => JSON.stringify(request.id))).size, processRequests.length);
    }
    const expectedTrace = [[1, 'write', {}]];
    if (scenario.outcome === 'recovered') expectedTrace.push([scenario.expected_initializations, 'read', {}]);
    assert.deepEqual(before.filter(event => event.request?.method === 'tools/call').map(event => [event.generation, event.request.params.name, event.request.params.arguments]), expectedTrace);

  } finally {
    if (handle) await handle.dispose();
    if (prompt) await prompt.dispose();
    await rm(directory, { recursive: true, force: true });
  }
  console.log(`Pinned DeepSeek supervisor/SDK recovery: ${scenario.name} passed`);
}
console.log(`Pinned DeepSeek supervisor/SDK recovery: ${scenarios.length} shared histories passed with scoped prompt assembly (${Object.keys(scopedRuntime.manifest.sha256).length} actual resource/prompt source modules)`);

const httpScenarios = (await Promise.all(['http_recovery.json', 'http_calls.json', 'http_streams.json', 'http_notifications.json'].map(async name => JSON.parse(await readFile(new URL(`../crates/kirin-mcp/tests/fixtures/${name}`, import.meta.url), 'utf8'))))).flat();
const streamCalls = scenario => scenario.failure === 'shared_retry_update' ? 3 :
  ['concurrent', 'shared_retry', 'shared_retry_zero'].includes(scenario.failure) ? 2 : 1;
for (const scenario of httpScenarios) {
  for (const modern of [false, true]) {
    if (modern && scenario.outcome === 'notification') continue;
    for (const sse of [false, true]) {
      const directory = await mkdtemp(join(tmpdir(), 'kirin-reference-http-recovery-'));
      const child = spawn(fixture, ['--http-server', scenario.name, directory, modern ? 'modern' : 'legacy', sse ? 'sse' : 'json', '127.0.0.1:0'], { stdio: ['ignore', 'ignore', 'pipe'] });
      let stderr = '';
      child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-8192); });
      const exited = new Promise(done => child.once('exit', (code, signal) => done({ code, signal })));
      const registered = new Map();
      const logs = [];
      let handle;
      let prompt;
      try {
        let url;
        await waitFor(async () => {
          assert.equal(child.exitCode, null, stderr);
          // The file can be visible before its single write completes.
          try { url = await readFile(join(directory, 'url'), 'utf8'); return URL.canParse(url) && url.endsWith('/mcp'); }
          catch (error) { if (error.code === 'ENOENT') return false; throw error; }
        });
        handle = startConnection({
          tools: { register(tool) {
            assert.ok(!registered.has(tool.name));
            registered.set(tool.name, tool);
            return () => { assert.equal(registered.get(tool.name), tool); registered.delete(tool.name); };
          } },
          logger: Object.fromEntries(['info', 'warn', 'error'].map(level => [level, message => logs.push({ level, message })])),
        }, {
          serverName: 'server', transport: 'http', url,
          failOnStartupError: true, toolCallTimeoutMs: 3000,
        }, resolveReconnectPolicy({ enabled: scenario.enabled, initialDelayMs: 10, maxDelayMs: 30000, maxAttempts: 2 }, 'test'));
        prompt = await scopedPrompt(handle);
        for (let generation = 1; generation <= scenario.expected_initializations; generation++) {
          await waitFor(async () => {
            assert.equal(child.exitCode, null, stderr);
            return (await events(directory)).some(event => event.event === 'catalog-held' && event.generation === generation);
          }, async () => JSON.stringify({ scenario: scenario.name, modern, sse, generation, stderr,
            logs: logs.slice(-6), events: (await events(directory)).slice(-8) }));
          assert.equal(registered.size, 0, 'failed/incomplete startup catalog must not publish');
          assert.equal(handle.instructions(), '');
          await prompt.snapshot();
          if (scenario.outcome === 'disposed' && generation > 1) break;
          await writeFile(join(directory, `release-${generation}`), '');
          if (generation === 1) {
            const ready = await handle.ready;
            if (['request_failed', 'stream', 'notification'].includes(scenario.outcome)) assert.ok(!ready.error);
            else assert.ok(ready.error, 'startup reports the initial failure');
          }
        }
        if (scenario.outcome === 'stream') {
          await waitFor(() => handle.instructions().includes('guidance-1'));
          snapshot(registered, handle, 1);
          await prompt.snapshot(1);
          const execute = (args = {}, signal = new AbortController().signal) => registered.get('mcp__server__write').execute(args, { signal });
          if (scenario.failure.startsWith('shared_retry')) {
            const cancel = new AbortController();
            try {
              for (let call = 0; call < streamCalls(scenario); call++) {
                let timeout;
                try {
                  assert.deepEqual(await Promise.race([
                    execute({}, cancel.signal),
                    new Promise((_, reject) => { timeout = setTimeout(() => reject(new Error('SSE retry preference was not shared across responses')), 750); }),
                  ]), { content: [], structuredContent: { generation: 1 } });
                } finally { clearTimeout(timeout); }
              }
            } finally { cancel.abort(); }
          } else if (scenario.failure.startsWith('get_') || scenario.failure.startsWith('post_fields_')) {
            const cancel = new AbortController();
            let settled = false;
            const pending = execute({}, cancel.signal).then(value => ({ value }), error => ({ error })).then(outcome => { settled = true; return outcome; });
            let timeout;
            try {
              const check = async () => {
                if (['get_405', 'get_503_exhausted', 'get_content_invalid'].includes(scenario.failure)) {
                  await waitFor(async () => (await events(directory)).filter(e => typeof e.get === 'string').length >= scenario.resume_steps.length);
                  await delay(150);
                  assert.equal((await events(directory)).filter(e => typeof e.get === 'string').length, scenario.resume_steps.length);
                  assert.equal(settled, false, 'terminal GET settled the call before cancellation or its deadline');
                  if (scenario.terminal_settlement === 'dispose') await handle.dispose();
                  else if (scenario.terminal_settlement !== 'deadline') cancel.abort();
                  assert.ok((await pending).error);
                } else assert.deepEqual((await pending).value, { content: [], structuredContent: { generation: 1 } });
              };
              await Promise.race([check(), new Promise((_, reject) => { timeout = setTimeout(() => reject(new Error('SSE retry ignored the server interval or exhausted budget')), scenario.terminal_settlement === 'deadline' ? 4000 : 750); })]);
            } finally { clearTimeout(timeout); cancel.abort(); }
          } else if (['cancel', 'dispose', 'retry_cancel', 'retry_dispose'].includes(scenario.failure)) {
            const cancel = new AbortController();
            const pending = execute({}, cancel.signal).then(value => ({ value }), error => ({ error }));
            await waitFor(async () => (await events(directory)).some(e => e.get === 'stream-1-0'));
            await prompt.snapshot(1);
            if (scenario.failure.endsWith('cancel')) cancel.abort();
            else await handle.dispose();
            assert.ok((await pending).error);
            // Legacy cancellation can retain the response stream for protocol cleanup.
            // Disposal below must close it, regardless of when cancellation settles.
          } else if (['unprimed', 'error'].includes(scenario.failure)) {
            await assert.rejects(execute());
          } else if (scenario.failure === 'concurrent') {
            const values = await Promise.all([execute({ slot: 'first' }), execute({ slot: 'second' })]);
            assert.deepEqual(values, ['first', 'second'].map(slot => ({ content: [], structuredContent: { generation: 1, slot } })));
          } else {
            assert.deepEqual(await execute(), { content: [], structuredContent: { generation: 1 } });
          }
          if (!scenario.failure.endsWith('dispose') && scenario.terminal_settlement !== 'dispose') {
            snapshot(registered, handle, 1);
            await prompt.snapshot(1);
            assert.deepEqual(await registered.get('mcp__server__read').execute({}, { signal: new AbortController().signal }), { content: [], structuredContent: { generation: 1 } });
          }
        } else if (scenario.outcome === 'notification') {
          await waitFor(() => handle.instructions().includes('guidance-1'));
          snapshot(registered, handle, 1);
          await prompt.snapshot(1);
          await writeFile(join(directory, 'release-notifications'), '');
          await waitFor(async () => (await events(directory)).filter(e => Object.hasOwn(e, 'notification_get')).length >= scenario.get_tokens.length);
          if (['cursor_reset', 'retry_reset'].includes(scenario.failure) || scenario.failure.startsWith('response_')) {
            await waitFor(async () => (await events(directory)).filter(e => e.request?.method === 'tools/list').length === 2);
          }
          await delay(100);
          snapshot(registered, handle, 1);
          await prompt.snapshot(1);
          assert.deepEqual(await registered.get('mcp__server__read').execute({}, { signal: new AbortController().signal }), { content: [], structuredContent: { generation: 1 } });
          assert.deepEqual((await events(directory)).filter(e => Object.hasOwn(e, 'notification_get')).map(e => e.notification_get), scenario.get_tokens);
        } else if (['recovered', 'request_failed'].includes(scenario.outcome)) {
          const generation = scenario.expected_initializations;
          await waitFor(() => handle.instructions().includes(`guidance-${generation}`));
          snapshot(registered, handle, generation);
          await prompt.snapshot(generation);
          if (scenario.outcome === 'request_failed') {
            await assert.rejects(registered.get('mcp__server__write').execute({}, { signal: new AbortController().signal }));
            await delay(100);
            snapshot(registered, handle, generation);
            await prompt.snapshot(generation);
          }
          assert.deepEqual(await registered.get('mcp__server__read').execute({}, { signal: new AbortController().signal }), {
            content: [], structuredContent: { generation },
          });
        } else if (scenario.outcome !== 'disposed') {
          if (scenario.outcome === 'withdrawn') await waitFor(() => logs.some(log => log.message.includes('giving up after 2')));
          await delay(100);
          assert.equal(registered.size, 0);
          assert.equal(handle.instructions(), '');
          await prompt.snapshot();
        }
        await handle.dispose();
        if (scenario.outcome === 'stream' && ['cancel', 'dispose'].includes(scenario.failure)) {
          await waitFor(async () => (await events(directory)).some(e => e.event === 'resume-closed'));
        }
        assert.equal(registered.size, 0);
        assert.equal(handle.instructions(), '');
        await prompt.snapshot();
        await prompt.retire();
        const before = await events(directory);
        await delay(scenario.failure.startsWith('retry_') ? 1100 : 100);
        assert.deepEqual(await events(directory), before, 'closed HTTP supervisor must remain quiescent');
        assert.equal(child.exitCode, null, stderr);
        const requests = before.filter(event => event.request).map(event => event.request);
        assert.equal(requests.filter(r => r.method === 'server/discover').length, scenario.expected_initializations);
        assert.equal(requests.filter(r => r.method === 'initialize').length, modern ? 0 : scenario.expected_initializations);
        for (let generation = 1; generation <= scenario.expected_initializations; generation++) {
          const generationRequests = before.filter(event => event.generation === generation && event.request?.id !== undefined).map(event => event.request);
          const expected = [modern ? 'server/discover' : 'initialize', 'tools/list'];
          if (scenario.outcome === 'notification') {
            if (['cursor_reset', 'retry_reset'].includes(scenario.failure) || scenario.failure.startsWith('response_')) expected.push('tools/list');
            expected.push('tools/call');
          }
          if (scenario.outcome === 'stream') {
            expected.push(...Array(streamCalls(scenario)).fill('tools/call'));
            if (!scenario.failure.endsWith('dispose') && scenario.terminal_settlement !== 'dispose') expected.push('tools/call');
          } else if (scenario.outcome === 'request_failed') expected.push('tools/call');
          if (['recovered', 'request_failed'].includes(scenario.outcome) && generation === scenario.expected_initializations) expected.push('tools/call');
          assert.deepEqual(generationRequests.map(request => request.method), expected);
          assert.equal(new Set(generationRequests.map(request => JSON.stringify(request.id))).size, generationRequests.length);
        }
        const expectedTrace = scenario.outcome === 'request_failed' ? [[1, 'write', {}], [1, 'read', {}]] : ['recovered', 'notification'].includes(scenario.outcome) ? [[scenario.expected_initializations, 'read', {}]] : [];
        const trace = before.filter(event => event.request?.method === 'tools/call').map(event => [event.generation, event.request.params.name, event.request.params.arguments]);
        if (scenario.outcome === 'stream') {
          const concurrent = scenario.failure === 'concurrent';
          const gets = before.filter(e => typeof e.get === 'string').map(e => e.get);
          if (concurrent) gets.sort();
          assert.deepEqual(gets, concurrent ? ['stream-1-0', 'stream-2-0'] : scenario.resume_steps.map(step => `stream-${streamCalls(scenario)}-${step}`));
          assert.equal(before.filter(e => e.event === 'cursorless-resume').length, scenario.cursorless_steps ?? 0);
          assert.equal(before.filter(e => e.event === 'mutation-accepted').length, streamCalls(scenario));
          expectedTrace.push(...(concurrent ? [[1, 'write', { slot: 'first' }], [1, 'write', { slot: 'second' }]] : Array.from({ length: streamCalls(scenario) }, () => [1, 'write', {}])));
          if (!scenario.failure.endsWith('dispose') && scenario.terminal_settlement !== 'dispose') expectedTrace.push([1, 'read', {}]);
          if (concurrent) { const order = (a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b)); trace.sort(order); expectedTrace.sort(order); }
        }
        if (scenario.outcome === 'request_failed') assert.equal(before.filter(e => e.event === 'mutation-accepted').length, 1);
        assert.deepEqual(trace, expectedTrace);
      } finally {
        try {
          if (handle) await handle.dispose();
          if (prompt) await prompt.dispose();
        }
        finally { child.kill('SIGKILL'); await exited; await rm(directory, { recursive: true, force: true }); }
      }
      console.log(`Pinned DeepSeek supervisor/SDK HTTP recovery: ${scenario.name}/${modern ? 'modern' : 'legacy'}/${sse ? 'sse' : 'json'} passed`);
    }
  }
}
console.log(`Pinned DeepSeek supervisor/SDK HTTP recovery: ${httpScenarios.reduce((count, scenario) => count + (scenario.outcome === 'notification' ? 2 : 4), 0)} shared histories passed with scoped prompt assembly`);

const negotiationCases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/stdio_negotiation.json', import.meta.url), 'utf8'));
for (const mode of negotiationCases) {
  const directory = await mkdtemp(join(tmpdir(), 'kirin-reference-stdio-negotiation-'));
  const socket = await address();
  const registered = new Map();
  let handle;
  try {
    handle = startConnection({
      tools: { register(tool) {
        assert.ok(!registered.has(tool.name));
        registered.set(tool.name, tool);
        return () => { assert.equal(registered.get(tool.name), tool); registered.delete(tool.name); };
      } },
      logger: Object.fromEntries(['info', 'warn', 'error'].map(level => [level, () => {}])),
    }, {
      serverName: 'server', transport: 'stdio', command: fixture,
      args: ['--negotiation-server', mode, directory, socket], env: {},
      failOnStartupError: true, toolCallTimeoutMs: 3000,
    }, resolveReconnectPolicy({ enabled: false, initialDelayMs: 10, maxDelayMs: 30000, maxAttempts: 2 }, 'test'));
    const ready = await handle.ready;
    if (['reject_modern', 'repeated_corrective'].includes(mode)) assert.ok(ready.error, 'modern rejection must not downgrade');
    else {
      assert.equal(ready.error, undefined);
      assert.equal(registered.size, 1);
      assert.ok(handle.instructions().includes('negotiated guidance'));
      assert.deepEqual(await registered.get('mcp__server__read').execute({}, { signal: new AbortController().signal }), {
        content: [], structuredContent: { negotiated: true },
      });
    }
    await handle.dispose();
    assert.equal(registered.size, 0);
    assert.equal(handle.instructions(), '');
    const before = await events(directory);
    assert.ok(!before.some(event => event.event === 'overlap'));
    const pids = before.filter(event => event.event === 'spawn').map(event => event.pid);
    assert.equal(pids.length, ['reject_modern', 'repeated_corrective'].includes(mode) ? 1 : 2);
    for (const [index, pid] of pids.entries()) {
      const requests = before.filter(event => event.pid === pid && event.request?.id !== undefined).map(event => event.request);
      assert.deepEqual(requests.map(request => request.method), index === 0 ? (['corrective', 'repeated_corrective'].includes(mode) ? ['server/discover', 'server/discover'] : ['server/discover'])
        : ['modern', 'corrective'].includes(mode) ? ['tools/list', 'tools/call'] : ['initialize', 'tools/list', 'tools/call']);
      assert.equal(new Set(requests.map(request => JSON.stringify(request.id))).size, requests.length);
    }
    await delay(100);
    assert.deepEqual(await events(directory), before);
    await released(socket);
  } finally {
    try { if (handle) await handle.dispose(); }
    finally { await rm(directory, { recursive: true, force: true }); }
  }
  console.log(`Pinned DeepSeek supervisor/SDK stdio negotiation: ${mode} passed`);
}
console.log(`Pinned DeepSeek supervisor/SDK stdio negotiation: ${negotiationCases.length} shared cases passed`);

const httpNegotiationCases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/http_negotiation.json', import.meta.url), 'utf8'));
for (const scenario of httpNegotiationCases) {
  for (const sse of [false, true]) {
    const directory = await mkdtemp(join(tmpdir(), 'kirin-reference-http-negotiation-'));
    const child = spawn(fixture, ['--http-negotiation-server', scenario.name, directory, sse ? 'sse' : 'json'], { stdio: ['ignore', 'ignore', 'pipe'] });
    let stderr = '';
    child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-8192); });
    const exited = new Promise(done => child.once('exit', done));
    const registered = new Map();
    let handle;
    try {
      let url;
      await waitFor(async () => {
        assert.equal(child.exitCode, null, stderr);
        try { url = await readFile(join(directory, 'url'), 'utf8'); return URL.canParse(url) && url.endsWith('/mcp'); }
        catch (error) { if (error.code === 'ENOENT') return false; throw error; }
      });
      handle = startConnection({
        tools: { register(tool) {
          assert.ok(!registered.has(tool.name));
          registered.set(tool.name, tool);
          return () => { assert.equal(registered.get(tool.name), tool); registered.delete(tool.name); };
        } },
        logger: Object.fromEntries(['info', 'warn', 'error'].map(level => [level, () => {}])),
      }, {
        serverName: 'server', transport: 'http', url,
        failOnStartupError: true, toolCallTimeoutMs: 3000,
      }, resolveReconnectPolicy({ enabled: false, initialDelayMs: 10, maxDelayMs: 30000, maxAttempts: 2 }, 'test'));
      let timeout;
      let ready;
      try {
        ready = await Promise.race([handle.ready, new Promise((_, reject) => {
          timeout = setTimeout(() => reject(new Error(`HTTP negotiation stalled: ${scenario.name}`)), 8000);
        })]);
      } finally { clearTimeout(timeout); }
      assert.equal(!ready.error, scenario.success, `${scenario.name} sse=${sse}`);
      if (scenario.success) {
        assert.equal(registered.size, 1);
        assert.ok(handle.instructions().includes('negotiated guidance'));
        assert.deepEqual(await registered.get('mcp__server__read').execute({}, { signal: new AbortController().signal }), {
          content: [], structuredContent: { negotiated: true },
        });
      } else {
        assert.equal(registered.size, 0);
        assert.equal(handle.instructions(), '');
      }
      await handle.dispose();
      assert.equal(registered.size, 0);
      assert.equal(handle.instructions(), '');
      const before = await events(directory);
      const requests = before.filter(event => event.request?.id !== undefined).map(event => event.request);
      assert.deepEqual(requests.map(request => request.method), [
        ...Array(scenario.discoveries).fill('server/discover'),
        ...(scenario.success ? [...(scenario.modern ? [] : ['initialize']), 'tools/list', 'tools/call'] : []),
      ]);
      assert.equal(new Set(requests.map(request => JSON.stringify(request.id))).size, requests.length);
      await delay(100);
      assert.deepEqual(await events(directory), before, 'disposed HTTP negotiation must remain quiescent');
    } finally {
      try { if (handle) await handle.dispose(); }
      finally {
        child.kill();
        await exited;
        await rm(directory, { recursive: true, force: true });
      }
    }
    console.log(`Pinned DeepSeek supervisor/SDK HTTP negotiation: ${scenario.name} ${sse ? 'sse' : 'json'} passed`);
  }
}
console.log(`Pinned DeepSeek supervisor/SDK HTTP negotiation: ${httpNegotiationCases.length * 2} shared cases passed`);
