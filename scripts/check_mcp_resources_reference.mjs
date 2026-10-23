/**
 * Execute pinned DeepSeek resource tool mapping and rendering on shared fixtures.
 * Node >= 22.7: node --experimental-vm-modules scripts/check_mcp_resources_reference.mjs tools.ts render.ts
 * Sources: deepseek-ai/deepseek-harness commit 687f282e8625c6b8d11ff58211a90524be2e4317,
 * packages/mcp/mcp-resources/src/{tools,render}.ts (unmodified UTF-8 bytes).
 * Controlled tool registration/request callbacks isolate this pure boundary.
 * This does not execute Cordis scopes, the upstream registry, SDK or transport.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';

assert.equal(process.argv.length, 4, 'pass pinned tools.ts and render.ts paths');
async function load(path, hash) {
  const source = await readFile(path, 'utf8');
  assert.equal(createHash('sha256').update(source).digest('hex'), hash, 'reference source differs from pinned snapshot');
  return new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: path });
}
const render = await load(process.argv[3], '10a9d2bea66851c5cbf47c263bd673f20b72072d0dd514baf8a8bd2a0e68822c');
await render.link((specifier) => { throw new Error(`unexpected render dependency: ${specifier}`); });
await render.evaluate();
const tools = await load(process.argv[2], 'a415aa6edea0ae5efdb71e02bb48d79a454ce97e0cc9f3b5f0c15631d5994090');
await tools.link((specifier) => {
  if (specifier === './render.ts') return render;
  assert.equal(specifier, '@deepseek-ai/dsh-tools');
  return new vm.SyntheticModule(['defineTool'], function () {
    this.setExport('defineTool', (spec) => spec);
  });
});
await tools.evaluate();
const cases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/deepseek_resource_projection.json', import.meta.url), 'utf8'));
const registered = new Map();
const context = {
  tools: { register(spec) {
    assert.ok(!registered.has(spec.name));
    registered.set(spec.name, spec);
    return () => registered.delete(spec.name);
  } },
  effect(generator, name) {
    assert.equal(name, 'mcpResources.resourceTools');
    const disposers = [...generator()];
    return () => { for (const dispose of disposers) dispose(); };
  },
};
let scenario;
let calls;
const execution = { signal: new AbortController().signal };
const dispose = tools.namespace.registerResourceTools(context, async (server, request, exec) => {
  calls++;
  assert.equal(server, scenario.arguments.server);
  assert.deepEqual(request, scenario.request);
  assert.equal(exec, execution);
  return scenario.response;
});
assert.equal(registered.size, 3);
for (scenario of cases) {
  calls = 0;
  const tool = registered.get(scenario.tool);
  const value = await tool.execute(scenario.arguments, execution);
  assert.equal(calls, 1, scenario.name);
  assert.deepEqual(value, scenario.response, scenario.name);
  const blocks = tool.output.render(scenario.arguments, value);
  assert.equal(blocks.length, 1);
  assert.equal(blocks[0].type, 'text');
  const prefix = `MCP server: ${scenario.arguments.server}\n`;
  assert.ok(blocks[0].text.startsWith(prefix));
  assert.deepEqual(JSON.parse(blocks[0].text.slice(prefix.length)), scenario.projection, scenario.name);
}
dispose();
dispose();
assert.equal(registered.size, 0);
console.log(`${cases.length} shared resource mapping/projection fixtures passed`);
