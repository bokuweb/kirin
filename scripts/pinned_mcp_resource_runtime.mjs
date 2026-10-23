/** Load the hash-checked actual resource/prompt service graph without fixtures. */
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, relative, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import vm from 'node:vm';

export async function loadMcpResourceRuntime(root, ts) {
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
  const namespace = alias => modules.get(resolve(root, manifest.aliases[alias])).namespace;
  return { resource, prompt, serverContext, namespace, manifest };
}
