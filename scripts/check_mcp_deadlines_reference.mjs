/**
 * Shared legacy stdio/Streamable HTTP deadline/cancellation scenarios, using the real pinned
 * upstream MCP client SDK and DeepSeek syncTools bridge (for tool calls).
 *
 * node --experimental-vm-modules scripts/check_mcp_deadlines_reference.mjs \
 *   /path/to/pinned/tools.ts /path/to/sdk-project /path/to/shared_request_deadlines
 *
 * The SDK project must contain @modelcontextprotocol/client@2.2.0, the version
 * used by DeepSeek 687f282e8625c6b8d11ff58211a90524be2e4317. The Rust fixture
 * binary is built by cargo test -p kirin-mcp --test shared_request_deadlines.
 * No SDK/transport methods are stubbed. Resource calls exercise the SDK directly;
 * this does not execute the upstream scoped resource service or modern negotiation.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFile, mkdtemp, rm } from 'node:fs/promises';
import { createRequire, stripTypeScriptTypes } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import { createInterface } from 'node:readline';
import vm from 'node:vm';

assert.equal(process.argv.length, 5, 'Pass pinned tools.ts, SDK project and Rust fixture binary');
const [sourcePath, sdkRoot, fixturePath] = process.argv.slice(2).map(path => resolve(path));
const requireSdk = createRequire(pathToFileURL(join(sdkRoot, 'package.json')));
const sdk = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client')));
const { StdioClientTransport } = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client/stdio')));
const sdkPackage = JSON.parse(await readFile(join(sdkRoot, 'node_modules/@modelcontextprotocol/client/package.json'), 'utf8'));
assert.equal(sdkPackage.version, '2.2.0', 'unexpected upstream SDK version');
const source = (await readFile(sourcePath, 'utf8')).replace(/\n+$/, '');
assert.equal(createHash('sha256').update(source).digest('hex'),
  '0ae20947ea477ab4e6f070c44edb850c6a1ad106e020d762fa574448b4f50b08',
  'reference source differs from the pinned snapshot');
const unavailable = () => { throw new Error('fixture left the text-only tool boundary'); };
const externals = {
  '@modelcontextprotocol/client': sdk,
  '@deepseek-ai/dsh-attachment': { isImageAdmissionError: unavailable },
  '@deepseek-ai/dsh-tools': { assertSupportedJsonSchema: unavailable },
};
const reference = new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: sourcePath });
await reference.link(async (specifier) => {
  const exports = specifier === 'node:crypto' || specifier === 'node:util'
    ? await import(specifier)
    : externals[specifier];
  assert.ok(exports, `unexpected reference dependency ${specifier}`);
  return new vm.SyntheticModule(Object.keys(exports), function () {
    for (const [key, value] of Object.entries(exports)) this.setExport(key, value);
  });
});
await reference.evaluate();
const scenarios = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/request_deadlines.json', import.meta.url), 'utf8'));

async function journal(path) {
  let text;
  try { text = await readFile(path, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return []; throw error; }
  // The producer can still be appending the last line.
  return text.split('\n').slice(0, -1).map(line => JSON.parse(line));
}
async function waitFor(path, predicate) {
  const deadline = Date.now() + 3000;
  while (!predicate(await journal(path))) {
    assert.ok(Date.now() < deadline, 'wire observation did not arrive');
    await delay(5);
  }
}

async function httpServer(scenario, path, mode) {
  const child = spawn(fixturePath, ['--http-wire-server', scenario.method, path, mode], {
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  const lines = createInterface({ input: child.stdout });
  const exited = once(child, 'exit');
  const close = async () => {
    lines.close();
    if (child.exitCode === null && child.signalCode === null) child.kill();
    await exited;
  };
  try {
    const url = await Promise.race([
      once(lines, 'line').then(([line]) => new URL(line)),
      exited.then(() => { throw new Error('HTTP fixture exited before publishing its URL'); }),
      delay(3000, undefined, { ref: false }).then(() => { throw new Error('HTTP fixture startup exceeded outer bound'); }),
    ]);
    return { url, close };
  } catch (error) {
    await close();
    throw error;
  }
}

const transports = ['stdio', 'http-headers', 'http-json-body', 'http-sse'];
async function check(mode, scenario) {
  const dir = await mkdtemp(join(tmpdir(), 'kirin-sdk-deadlines-'));
  const path = join(dir, 'wire.jsonl');
  const client = new sdk.Client({ name: 'deadline-reference', version: '1' });
  let server;
  try {
    server = mode === 'stdio' ? undefined : await httpServer(scenario, path, mode);
    const transport = server
      ? new sdk.StreamableHTTPClientTransport(server.url)
      : new StdioClientTransport({
        command: fixturePath, args: ['--wire-server', scenario.method, path], stderr: 'pipe',
      });
    // Both sides use the same legacy initialize handshake. Modern negotiation,
    // probe siblings and recovery are outside these shared cases.
    await client.connect(transport, { prior: { kind: 'legacy' }, timeout: 3000 });
    let tool;
    if (scenario.tool === 'wait') {
      await reference.namespace.syncTools(client, {
        tools: { register(definition) { tool = definition; return () => {}; } },
        logger: { error: unavailable },
      }, {
        serverName: 'alpha', registrationFailure: 'throw', toolCallTimeoutMs: scenario.timeout_ms,
      }, new Map());
      assert.ok(tool, 'tool discovery must register the upstream definition');
    }
    const invoke = (signal) => {
      const options = { signal, timeout: scenario.timeout_ms, cacheMode: 'refresh' };
      switch (scenario.tool) {
        case 'wait': return tool.execute({}, { signal });
        case 'list_mcp_resources': return client.listResources(undefined, options);
        case 'list_mcp_resource_templates': return client.listResourceTemplates(undefined, options);
        case 'read_mcp_resource': return client.readResource({ uri: 'note://value' }, options);
        default: throw new Error('unknown scenario tool');
      }
    };
    const abort = new AbortController();
    const result = invoke(abort.signal).then(value => ({ value }), error => ({ error }));
    if (scenario.mode === 'cancel') {
      await waitFor(path, events => events.some(event =>
        mode === 'http-json-body' || mode === 'http-sse'
          ? event.phase === 'body-started'
          : event.method === scenario.method));
      abort.abort(new Error('fixture cancellation'));
    }
    const settled = await Promise.race([
      result,
      delay(3000, undefined, { ref: false }).then(() => { throw new Error('operation exceeded outer bound'); }),
    ]);
    assert.ok(settled.error, `${scenario.name}: first operation must reject`);
    if (scenario.mode === 'timeout') {
      assert.equal(settled.error.code, sdk.SdkErrorCode.RequestTimeout);
    } else {
      // SDK 2.2.0 wraps AbortSignal rejection in REQUEST_TIMEOUT as well.
      // Kirin exposes Error::Cancelled; compare the wire effects separately
      // rather than claiming the SDK's raw error representation is identical.
      assert.equal(settled.error.code, sdk.SdkErrorCode.RequestTimeout);
      assert.ok(settled.error.message.includes(abort.signal.reason.message));
    }
    await waitFor(path, events => events.some(event => event.method === 'notifications/cancelled'));
    const subsequent = await Promise.race([
      invoke(new AbortController().signal),
      delay(3000, undefined, { ref: false }).then(() => { throw new Error('subsequent operation exceeded outer bound'); }),
    ]);
    assert.deepEqual(subsequent, scenario.expected_result);
    await client.close();
    const events = await journal(path);
    assert.equal(events.filter(event => event.phase === 'body-started').length,
      mode === 'http-json-body' || mode === 'http-sse' ? 1 : 0);
    const calls = events.filter(event => event.method === scenario.method);
    const cancellations = events.filter(event => event.method === 'notifications/cancelled');
    assert.equal(calls.length, scenario.expected_requests, `${scenario.name}: request count`);
    assert.equal(cancellations.length, scenario.expected_cancellations);
    assert.equal(cancellations[0].params.requestId, calls[0].id);
    assert.notEqual(calls[0].id, calls[1].id);
    assert.equal(events.filter(event => event.method === 'initialize').length, 1, 'must not reconnect');
    console.log(`Pinned MCP SDK deadline/cancellation: ${mode}/${scenario.name} passed`);
  } finally {
    try { await client.close(); }
    finally {
      await server?.close();
      await rm(dir, { recursive: true, force: true });
    }
  }
}
for (const mode of transports) {
  for (const scenario of scenarios) await check(mode, scenario);
}
console.log(`Pinned DeepSeek MCP SDK: ${scenarios.length * transports.length} shared stdio/HTTP scenarios passed`);
