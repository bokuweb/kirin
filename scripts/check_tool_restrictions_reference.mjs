/** Replay the shared registry histories through the hash-checked actual ToolRuntime. */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';

assert.equal(process.argv.length, 4, 'pass upstream root and TypeScript compiler path');
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { namespace, manifest } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const { Context } = namespace('@deepseek-ai/cordis');
const { createScope, bindScopeParent } = namespace('@deepseek-ai/dsh-scope');
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_restrictions.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
let observations = 0, dispatches = 0;
for (const history of fixture.histories) {
  const ctx = new Context(), keys = [undefined, {}, {}, {}], scopes = [], receipts = new Map();
  let binding, calls = 0;
  try {
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
    await ctx.plugin({ inject: ['tools'], apply(inner) {
      scopes.push({ ctx: inner }, createScope(inner, keys[1]), createScope(inner, keys[2]));
      binding = bindScopeParent(keys[3], keys[1]);
      scopes.push(createScope(inner, keys[3]));
    } });
    for (const [index, action] of history.actions.entries()) {
      const label = `${history.name} action ${index}`;
      if (action.op === 'snapshot') {
        assert.deepEqual(ctx.tools.schemas(keys[action.scope]).map(t => `${t.name}:${t.description}`), action.expected, label);
        for (const name of ['read', 'write', 'own']) {
          const expected = action.expected.find(entry => entry.startsWith(`${name}:`));
          const before = calls;
          const result = await ctx.tools.execute({ callId: `restriction-${dispatches++}`, name,
            arguments: {}, agent: keys[action.scope], signal: new AbortController().signal });
          assert.equal(result.isError, expected === undefined, label);
          assert.equal(calls, before + (expected === undefined ? 0 : 1), label);
          if (expected !== undefined) assert.equal(result.value, expected.slice(name.length + 1), label);
        }
        observations++;
      } else if (action.op === 'register') {
        receipts.set(action.id, scopes[action.scope].ctx.tools.register({
          name: action.name, description: action.label, parameters: { type: 'object' },
          output: { schema: { type: 'string' }, render: value => [{ type: 'text', text: value }] },
          async execute() { calls++; return action.label; },
        }));
      } else if (action.op === 'restrict') {
        const filter = {};
        if (Object.hasOwn(action, 'allow')) filter.allow = action.allow;
        if (Object.hasOwn(action, 'deny')) filter.deny = action.deny;
        const apply = () => scopes[action.scope].ctx.tools.restrict(filter);
        if (action.reject) assert.throws(apply, undefined, label);
        else receipts.set(action.id, apply());
      } else if (action.op === 'dispose') await receipts.get(action.id)();
      else if (action.op === 'rebind') binding.rebind(keys[action.parent]);
      else assert.fail(`unknown fixture action: ${action.op}`);
    }
    console.log(`PASS ${history.name}`);
  } finally { await ctx.fiber.dispose(); }
}
console.log(`Actual ToolRuntime: ${fixture.histories.length} histories, ${observations} ordered catalog observations, ${dispatches} dispatch probes`);
