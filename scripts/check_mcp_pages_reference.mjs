/**
 * Run shared resource/template pagination cases through real SDK 2.2.0.
 * node scripts/check_mcp_pages_reference.mjs /path/to/sdk-project /path/to/shared_resource_pages
 * Build the fixture with cargo test --locked -p kirin-mcp --test shared_resource_pages.
 * Exercises legacy negotiation over stdio, JSON HTTP and SSE HTTP, without SDK
 * or transport substitutions. Does not execute the upstream scoped runtime.
 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFile, mkdtemp, rm } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { pathToFileURL } from 'node:url';

assert.equal(process.argv.length, 4, 'Pass SDK project and Rust fixture executable');
const [sdkRoot, executable] = process.argv.slice(2).map(path => resolve(path));
const requireSdk = createRequire(pathToFileURL(join(sdkRoot, 'package.json')));
const { Client, StreamableHTTPClientTransport } = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client')));
const { StdioClientTransport } = await import(pathToFileURL(requireSdk.resolve('@modelcontextprotocol/client/stdio')));
assert.equal(JSON.parse(await readFile(join(sdkRoot, 'node_modules/@modelcontextprotocol/client/package.json'), 'utf8')).version, '2.2.0');
const cases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/resource_pages.json', import.meta.url), 'utf8'));

async function startServer(scenario, journal, mode) {
  const child = spawn(executable, ['--http-wire-server', scenario.name, journal, mode], { stdio: ['ignore', 'pipe', 'inherit'] });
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
      exited.then(() => { throw new Error('HTTP fixture exited during startup'); }),
      delay(3000, undefined, { ref: false }).then(() => { throw new Error('HTTP fixture startup timed out'); }),
    ]);
    return { url, close };
  } catch (error) { await close(); throw error; }
}

for (const mode of ['stdio', 'json', 'sse']) {
  for (const scenario of cases) {
    const directory = await mkdtemp(join(tmpdir(), 'kirin-pages-'));
    const journal = join(directory, 'wire.jsonl');
    const client = new Client({ name: 'page-reference', version: '1' });
    let server;
    try {
      server = mode === 'stdio' ? undefined : await startServer(scenario, journal, mode);
      const transport = server ? new StreamableHTTPClientTransport(server.url) : new StdioClientTransport({
        command: executable, args: ['--wire-server', scenario.name, journal], stderr: 'inherit',
      });
      await client.connect(transport, { prior: { kind: 'legacy' }, timeout: 3000 });
      const params = scenario.start === null ? undefined : { cursor: scenario.start };
      for (let i = 0; i < 2; i++) {
        const invoke = () => scenario.method === 'resources/list'
          ? client.listResources(params, { cacheMode: 'refresh', timeout: 3000 })
          : client.listResourceTemplates(params, { cacheMode: 'refresh', timeout: 3000 });
        if (scenario.expected === null) {
          await assert.rejects(invoke, error => error.code === -32603 && /page unavailable/.test(error.message));
        } else {
          assert.deepEqual(await invoke(), scenario.expected, `${scenario.name} over ${mode}`);
        }
      }
      await client.close();
      const events = (await readFile(journal, 'utf8')).trim().split('\n').map(line => JSON.parse(line));
      const requests = events.filter(event => event.method === scenario.method);
      assert.deepEqual(requests.map(event => event.params?.cursor ?? null), [...scenario.trace, ...scenario.trace]);
      assert.equal(new Set(requests.map(event => event.id)).size, requests.length);
      assert.equal(events.filter(event => event.method === 'initialize').length, 1);
    } finally {
      await client.close();
      if (server) await server.close();
      await rm(directory, { recursive: true, force: true });
    }
  }
}
console.log(`Actual SDK 2.2.0 resource pagination: ${cases.length * 3} shared scenarios / ${cases.length * 6} fresh invocations passed`);
