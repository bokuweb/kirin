/**
 * Execute the pinned DeepSeek syncTools function against shared fixtures.
 *
 * Usage (Node >= 22.7):
 * node --experimental-vm-modules scripts/check_mcp_generation_reference.mjs /path/to/tools.ts
 *
 * Source: deepseek-ai/deepseek-harness, commit
 * 687f282e8625c6b8d11ff58211a90524be2e4317,
 * packages/mcp/mcp-client/src/tools.ts.
 *
 * This runs the actual tool bridge with a controlled client and registry. It
 * does not initialize the harness or MCP SDK and does not prove pagination,
 * transport, schema admission, tool execution or rich-result conformance.
 * Runtime dependencies outside this boundary fail closed if called.
 */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { stripTypeScriptTypes } from 'node:module';
import vm from 'node:vm';

const path = process.argv[2];
if (!path || process.argv.length !== 3) throw new Error('Pass the pinned tools.ts source path');
const source = (await readFile(path, 'utf8')).replace(/\n+$/, '');
const expectedHash = '0ae20947ea477ab4e6f070c44edb850c6a1ad106e020d762fa574448b4f50b08';
assert.equal(createHash('sha256').update(source).digest('hex'), expectedHash, 'reference source differs from the pinned snapshot');
const unavailable = () => { throw new Error('reference fixture left the tool discovery boundary'); };
const externals = {
  '@modelcontextprotocol/client': { specTypeSchemas: new Proxy({}, { get: unavailable }) },
  '@deepseek-ai/dsh-attachment': { isImageAdmissionError: unavailable },
  '@deepseek-ai/dsh-tools': { assertSupportedJsonSchema: unavailable },
};
const reference = new vm.SourceTextModule(stripTypeScriptTypes(source), { identifier: path });
await reference.link(async (specifier) => {
  const exports = specifier === 'node:crypto' || specifier === 'node:util'
    ? await import(specifier)
    : externals[specifier];
  assert.ok(exports, `unexpected runtime dependency: ${specifier}`);
  return new vm.SyntheticModule(Object.keys(exports), function () {
    for (const [name, value] of Object.entries(exports)) this.setExport(name, value);
  });
});
await reference.evaluate();
const { syncTools } = reference.namespace;
const cases = JSON.parse(await readFile(new URL('../crates/kirin-mcp/tests/fixtures/deepseek_tool_generations.json', import.meta.url), 'utf8'));
let transitions = 0;
for (const test of cases) {
  const registered = new Map();
  let advertisement = { tools: [[0, 0], [1, 0], [2, 0]] };
  let requests = 0;
  const client = {
    getServerCapabilities: () => ({ tools: {} }),
    async listTools(params, options) {
      assert.equal(params, undefined);
      assert.deepEqual(options, { cacheMode: 'refresh' });
      requests++;
      if (advertisement.error) throw new Error('fixture discovery unavailable');
      return { tools: advertisement.tools.map(([id, version]) => ({
        name: `t${id}`, description: `version ${version}`, inputSchema: { type: 'object' },
      })) };
    },
  };
  const context = {
    tools: { register(definition) {
      assert.ok(!registered.has(definition.name), 'duplicate registry entry');
      registered.set(definition.name, definition);
      return () => { registered.delete(definition.name); };
    } },
    logger: { error: unavailable },
  };
  const options = { registrationFailure: 'throw', serverName: 'test', toolCallTimeoutMs: 1000 };
  let previous = await syncTools(client, context, options, new Map());
  for (const [index, step] of test.steps.entries()) {
    advertisement = step;
    if (step.accepted) {
      previous = await syncTools(client, context, options, previous);
    } else {
      await assert.rejects(() => syncTools(client, context, options, previous),
        step.error ? /fixture discovery unavailable/ : /server listed tool .* more than once/);
    }
    const observed = [...registered.values()].map((definition) => {
      assert.deepEqual(definition.parameters, { type: 'object' });
      const name = /^mcp__test__t([0-2])$/.exec(definition.name);
      const description = /^version ([0-9]+)$/.exec(definition.description);
      assert.ok(name && description, 'unexpected canonical definition');
      return [Number(name[1]), Number(description[1])];
    }).sort(([a], [b]) => a - b);
    assert.deepEqual(observed, step.expected, `${test.name}, step ${index}`);
    assert.equal(previous.size, registered.size);
    assert.equal(requests, index + 2);
    transitions++;
  }
  for (const dispose of previous.values()) dispose();
  assert.equal(registered.size, 0);
}
console.log(`Pinned DeepSeek tool sync: ${cases.length} shared scenarios / ${transitions} transitions passed`);
