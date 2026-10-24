/** Execute scoped around-dispatch histories in the actual hash-pinned ToolRuntime. */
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
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_middleware.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
let probes = 0;
for (const history of fixture.histories) {
  const ctx = new Context(), keys = [undefined, {}, {}, {}], scopes = [], receipts = new Map(), trace = [];
  let binding, bodies = 0, failures = history.failures ?? 0, callId;
  try {
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
    await ctx.plugin({ inject: ['tools'], apply(inner) {
      scopes.push({ ctx: inner }, createScope(inner, keys[1]), createScope(inner, keys[2]));
      binding = bindScopeParent(keys[3], keys[1]);
      scopes.push(createScope(inner, keys[3]));
      inner.tools.register({ name: 'read', description: 'body', parameters: { type: 'object' },
        output: { schema: { type: 'string' }, render: (_args, value) => [{ type: 'text', text: value }] },
        async execute(args, exec) {
          assert.equal(exec.callId, callId); assert.deepEqual(args, { marker: 'original' });
          trace.push('body'); bodies++;
          if (failures > 0) { failures--; throw new Error('transient body'); }
          return 'body';
        },
      });
    } });
    for (const [index, action] of history.actions.entries()) {
      const label = `${history.name} action ${index}`;
      if (action.op === 'wrap') {
        receipts.set(action.id, scopes[action.scope].ctx.on('tools/execute', async (exec, next) => {
          assert.equal(exec.callId, callId); assert.deepEqual(exec.arguments, { marker: 'original' });
          trace.push(`${action.id}+`);
          let result;
          if (action.kind === 'short') result = { value: 'short', content: [{type:'text', text:'short'}], isError: false };
          else if (action.kind === 'deny') result = { content: [{type:'text', text:'denied'}], isError: true, error: {message:'denied'} };
          else {
            result = await next();
            if (action.kind === 'retry' && result.isError) result = await next();
          }
          trace.push(`${action.id}-`);
          return result;
        }));
      } else if (action.op === 'remove') await receipts.get(action.id)();
      else if (action.op === 'rebind') binding.rebind(keys[action.parent]);
      else if (action.op === 'close') await scopes[action.scope].dispose();
      else if (action.op === 'call') {
        trace.length = 0; const before = bodies; callId = `middleware-${probes++}`;
        const result = await ctx.tools.execute({ callId, name: 'read', arguments: {marker:'original'},
          agent: keys[action.scope], signal: new AbortController().signal });
        assert.deepEqual(trace, action.trace, label);
        assert.equal(result.isError, action.error, label);
        assert.equal(bodies - before, action.bodies, label);
        assert.equal(result.content.map(block => block.text).join('\n'), action.value, label);
        if (!action.error) assert.equal(result.value, action.value, label);
      } else assert.fail(`unknown action ${action.op}`);
    }
    console.log(`PASS ${history.name}`);
  } finally { await ctx.fiber.dispose(); }
}
console.log(`Actual ToolRuntime: ${fixture.histories.length} histories, ${probes} around-dispatch probes`);
