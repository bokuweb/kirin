import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

// The registry, entry table, ownership and parent binding are real pinned
// exports. Only the strings contributed by the host are fixture data.
export async function checkScopedValues(Context, scope) {
  const { createScope, bindScopeParent, NamedEntries, ScopedLayers } = scope;
  const cases = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_scoped_values.json', import.meta.url), 'utf8'));
  for (const test of cases) {
    const ctx = new Context();
    const keys = [undefined, {}, {}, {}];
    const scopes = [{ ctx }, ...keys.slice(1).map(key => createScope(ctx, key))];
    const bindings = new Map(), handles = new Map(), snapshots = new Map();
    const layers = new ScopedLayers(() => {
      const entries = new NamedEntries(name => new Error(`duplicate name: ${name}`));
      return { entries, isEmpty: () => entries.isEmpty() };
    }, () => {});
    try {
      for (const [step, command] of test.commands.entries()) {
        const label = `${test.name}, step ${step}: ${JSON.stringify(command)}`;
        const run = async () => {
          const { op, id, scope: node } = command;
          switch (op) {
            case 'register':
              handles.set(id, layers.effect(scopes[node].ctx,
                layer => layer.entries.insert(command.name, command.value), { label: `fixture:${id}` }));
              break;
            case 'dispose': await handles.get(id)(); break;
            case 'forget': handles.delete(id); break;
            case 'close': await scopes[node].dispose(); break;
            case 'nest': scopes[node] = createScope(scopes[command.parent].ctx, keys[node]); break;
            case 'bind': bindings.set(node, bindScopeParent(keys[node], keys[command.parent])); break;
            case 'rebind': bindings.get(node).rebind(keys[command.parent]); break;
            case 'capture': snapshots.set(id, [...layers.merge(keys[node], layer => layer.entries)]); break;
            case 'check': assert.deepEqual([...layers.merge(keys[node], layer => layer.entries)], command.expected, label); break;
            case 'check_capture': assert.deepEqual(snapshots.get(id), command.expected, label); break;
            default: throw new Error(`unknown value fixture operation ${op}`);
          }
        };
        if (command.error) await assert.rejects(run, undefined, label);
        else await run();
      }
    } finally { await ctx.fiber.dispose(); }
    assert.equal(layers.merge(undefined, layer => layer.entries).size, 0, test.name);
    for (const key of keys.slice(1)) assert.equal(layers.peek(key), undefined, test.name);
  }
  return cases.length;
}

export async function checkAnonymousValues(Context, scope) {
  const { createScope, bindScopeParent, AnonymousEntries, ScopedLayers } = scope;
  const cases = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_anonymous_values.json', import.meta.url), 'utf8'));
  for (const test of cases) {
    const ctx = new Context();
    const keys = [undefined, {}, {}, {}];
    const scopes = [{ ctx }, ...keys.slice(1).map(key => createScope(ctx, key))];
    const bindings = new Map(), handles = new Map(), snapshots = new Map();
    const layers = new ScopedLayers(() => {
      const entries = new AnonymousEntries();
      return { entries, isEmpty: () => entries.isEmpty() };
    }, () => {});
    // Anonymous contributions accumulate in global-to-nearest layer order;
    // unlike named merge, no equality comparison or shadowing is involved.
    const values = node => [layers.global, ...layers.chainLayers(keys[node])]
      .flatMap(layer => [...layer.entries.values()]);
    try {
      for (const [step, command] of test.commands.entries()) {
        const label = `${test.name}, step ${step}: ${JSON.stringify(command)}`;
        const run = async () => {
          const { op, id, scope: node } = command;
          switch (op) {
            case 'append': handles.set(id, layers.effect(scopes[node].ctx,
              layer => layer.entries.append(command.value), { label: `anonymous:${id}` })); break;
            case 'dispose': await handles.get(id)(); break;
            case 'forget': handles.delete(id); break;
            case 'close': await scopes[node].dispose(); break;
            case 'nest': scopes[node] = createScope(scopes[command.parent].ctx, keys[node]); break;
            case 'bind': bindings.set(node, bindScopeParent(keys[node], keys[command.parent])); break;
            case 'rebind': bindings.get(node).rebind(keys[command.parent]); break;
            case 'capture': snapshots.set(id, values(node)); break;
            case 'check': assert.deepEqual(values(node), command.expected, label); break;
            case 'check_capture': assert.deepEqual(snapshots.get(id), command.expected, label); break;
            default: throw new Error(`unknown anonymous fixture operation ${op}`);
          }
        };
        if (command.error) await assert.rejects(run, undefined, label);
        else await run();
      }
    } finally { await ctx.fiber.dispose(); }
    assert.equal(layers.global.entries.isEmpty(), true, test.name);
    for (const key of keys.slice(1)) assert.equal(layers.peek(key), undefined, test.name);
  }
  return cases.length;
}
