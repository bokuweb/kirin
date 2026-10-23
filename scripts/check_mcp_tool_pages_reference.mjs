/**
 * Shared paginated tool generations through pinned DeepSeek syncTools + SDK 2.2.0.
 * node --experimental-vm-modules scripts/check_mcp_tool_pages_reference.mjs /path/to/tools.ts /path/to/sdk-project /path/to/shared_tool_pages
 * The registry is the fixture boundary. Discovery, pagination, caching, duplicate
 * rejection and subsequent calls execute the actual bridge and SDK code.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { readFile, mkdtemp, rm } from 'node:fs/promises';
import { createRequire, stripTypeScriptTypes } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';
import vm from 'node:vm';

assert.equal(process.argv.length, 5, 'Pass pinned tools.ts, SDK project and Rust fixture');
const [sourcePath, sdkRoot, executable] = process.argv.slice(2).map(path => resolve(path));
const requireSdk = createRequire(pathToFileURL(join(sdkRoot, 'package.json')));
const sdk = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client')));
const { StdioClientTransport } = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client/stdio')));
assert.equal(JSON.parse(await readFile(join(sdkRoot, 'node_modules/@modelcontextprotocol/client/package.json'), 'utf8')).version, '2.2.0');
const source = (await readFile(sourcePath, 'utf8')).replace(/\n+$/, '');
assert.equal(createHash('sha256').update(source).digest('hex'), '0ae20947ea477ab4e6f070c44edb850c6a1ad106e020d762fa574448b4f50b08', 'reference source differs from pinned snapshot');
const unavailable = () => { throw new Error('fixture left paginated tool boundary'); };
const externals = {
  '@modelcontextprotocol/client': { specTypeSchemas: sdk.specTypeSchemas },
  '@deepseek-ai/dsh-attachment': { isImageAdmissionError: unavailable },
  '@deepseek-ai/dsh-tools': { assertSupportedJsonSchema: unavailable },
};
const reference = new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: sourcePath });
await reference.link(async specifier => {
  const exports = specifier === 'node:crypto' || specifier === 'node:util' ? await import(specifier) : externals[specifier];
  assert.ok(exports, `unexpected runtime dependency: ${specifier}`);
  return new vm.SyntheticModule(Object.keys(exports), function () {
    for (const [name, value] of Object.entries(exports)) this.setExport(name, value);
  });
});
await reference.evaluate();
const { syncTools } = reference.namespace;
const cases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/tool_pages.json', import.meta.url), 'utf8'));

async function startServer(scenario, journal, mode, modern) {
  const child = spawn(executable, ['--http-wire-server', scenario.name, journal, mode, String(modern)], { stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', chunk => { stderr = (stderr + chunk).slice(-8192); });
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
      exited.then(() => { throw new Error(`HTTP fixture exited: ${stderr}`); }),
      delay(5000, undefined, { ref: false }).then(() => { throw new Error(`HTTP fixture startup timed out: ${stderr}`); }),
    ]);
    return { url, close };
  } catch (error) { await close(); throw error; }
}
for (const mode of ['stdio', 'json', 'sse']) {
  for (const modern of [false, true]) {
    for (const scenario of cases) {
      const directory = await mkdtemp(join(tmpdir(), 'kirin-tool-pages-'));
      const journal = join(directory, 'wire.jsonl');
      const client = new sdk.Client({ name: 'tool-page-reference', version: '1' }, {
        versionNegotiation: { mode: modern ? { pin: '2026-07-28' } : 'legacy' },
      });
      const registered = new Map();
      const context = { tools: { register(definition) {
        assert.ok(!registered.has(definition.name));
        registered.set(definition.name, definition);
        return () => { assert.equal(registered.get(definition.name), definition); registered.delete(definition.name); };
      } }, logger: { error: unavailable } };
      const options = { registrationFailure: 'throw', serverName: 'test', toolCallTimeoutMs: 3000 };
      let previous = new Map();
      let server;
      try {
        server = mode === 'stdio' ? undefined : await startServer(scenario, journal, mode, modern);
        const transport = server ? new sdk.StreamableHTTPClientTransport(server.url) : new StdioClientTransport({
          command: executable, args: ['--wire-server', scenario.name, journal, String(modern)], stderr: 'inherit',
        });
        await client.connect(transport, { timeout: 3000 });
        previous = await syncTools(client, context, options, previous);
        for (let step = 0; step < 2; step++) {
          if (scenario.accepted) previous = await syncTools(client, context, options, previous);
          else await assert.rejects(() => syncTools(client, context, options, previous),
            /page unavailable|server listed tool .* more than once/);
          const observed = [...registered.values()].map(tool => [tool.name, tool.description]).sort();
          assert.deepEqual(observed, scenario.expected.map(id => [`mcp__test__t${id}`, `version ${Number(scenario.accepted)}`]));
          for (const id of scenario.expected) {
            const tool = registered.get(`mcp__test__t${id}`);
            assert.deepEqual(await tool.execute({}, { signal: new AbortController().signal }), {
              content: [], structuredContent: { wire: `t${id}` },
            });
          }
        }
        for (const dispose of previous.values()) dispose();
        assert.equal(registered.size, 0);
        await client.close();
        const events = (await readFile(journal, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
        const lists = events.filter(event => event.method === 'tools/list');
        assert.deepEqual(lists.map(event => event.params?.cursor ?? null), [null, ...scenario.trace, ...scenario.trace]);
        assert.equal(new Set(lists.map(event => JSON.stringify(event.id))).size, lists.length);
        assert.equal(events.filter(event => event.method === 'initialize').length, modern ? 0 : 1);
        const calls = events.filter(event => event.method === 'tools/call');
        assert.deepEqual(calls.map(event => event.params.name), [...scenario.expected, ...scenario.expected].map(id => `t${id}`));
      } finally {
        try { await client.close(); }
        finally { if (server) await server.close(); await rm(directory, { recursive: true, force: true }); }
      }
      console.log(`Pinned DeepSeek bridge/SDK tool pagination: ${scenario.name}/${mode}/modern=${modern} passed`);
    }
  }
}
console.log(`Pinned DeepSeek bridge/SDK tool pagination: ${cases.length * 6} shared histories passed`);
