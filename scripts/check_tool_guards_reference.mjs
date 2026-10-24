/** Replay guard ownership/order histories in the actual hash-pinned ToolRuntime. */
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
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_guards.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
let dispatches = 0;
for (const history of fixture.histories) {
  const ctx = new Context(), keys = [undefined, {}, {}, {}], scopes = [], receipts = new Map(), trace = [];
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
      if (action.op === 'tool') {
        scopes[action.scope].ctx.tools.register({ name: action.name, description: action.label,
          parameters: { type: 'object' },
          output: { schema: { type: 'string' }, render: value => [{ type: 'text', text: value }] },
          async execute() { calls++; return action.label; },
        });
      } else if (action.op === 'guard') {
        receipts.set(action.id, scopes[action.scope].ctx.tools.guard(exec => {
          trace.push(action.id);
          if (action.reason !== null && (!action.name || action.name === exec.name)
            && (!action.when_flag || exec.arguments.block === true)) return action.reason;
        }));
      } else if (action.op === 'remove') await receipts.get(action.id)();
      else if (action.op === 'rebind') binding.rebind(keys[action.parent]);
      else if (action.op === 'close') await scopes[action.scope].dispose();
      else if (action.op === 'call') {
        trace.length = 0;
        const before = calls;
        const result = await ctx.tools.execute({ callId: `guard-${dispatches++}`, name: action.name ?? 'read',
          arguments: action.arguments ?? {}, agent: keys[action.scope], signal: new AbortController().signal });
        assert.deepEqual(trace, action.trace, label);
        assert.equal(result.isError, action.denial !== null, label);
        assert.equal(calls, before + (action.denial === null ? 1 : 0), label);
        if (action.denial === null) assert.equal(result.value, action.value, label);
        if (action.denial !== null) assert.deepEqual(result.content, [{type:'text', text:`Error: ${action.denial}`}], label);
      } else assert.fail(`unknown action ${action.op}`);
    }
    console.log(`PASS ${history.name}`);
  } finally { await ctx.fiber.dispose(); }
}
console.log(`Actual ToolRuntime: ${fixture.histories.length} histories, ${dispatches} guarded dispatch probes`);
