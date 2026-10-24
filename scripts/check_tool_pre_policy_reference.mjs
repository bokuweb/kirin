/** Actual hash-pinned Cordis/ToolRuntime; only tool and approval host adapters are fixtures. */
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
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_pre_policy.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
let probes = 0;
for (const history of fixture.histories) {
  const ctx = new Context(), keys = [undefined, {}, {}, {}], scopes = [], receipts = new Map(), trace = [];
  let binding, outcome = 'allowed-once', callId, agent, controller, approvals = 0;
  try {
    if (history.approval) ctx.provide('approval', { async request(request) {
      assert.equal(request.callId, callId); assert.equal(request.agent, agent);
      assert.equal(request.toolName, 'read'); assert.equal(request.reason, 'audit reason');
      assert.deepEqual(request.displayReason, {en:'Approve read?',ja:'読み取りを承認しますか？'});
      assert.ok(request.signal instanceof AbortSignal);
      trace.push('approval'); approvals++; return outcome;
    } });
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
    await ctx.plugin({ inject: ['tools'], apply(inner) {
      scopes.push({ ctx: inner }, createScope(inner, keys[1]), createScope(inner, keys[2]));
      binding = bindScopeParent(keys[3], keys[1]); scopes.push(createScope(inner, keys[3]));
      inner.tools.register({name:'read',description:'read',parameters:{type:'object'},
        output:{schema:{type:'string'},render:(_args,value)=>[{type:'text',text:value}]},
        async execute(args,exec) { assert.equal(exec.callId,callId); assert.deepEqual(args,{marker:'original'}); trace.push('body'); return 'body'; }
      });
    } });
    for (const [index, action] of history.actions.entries()) {
      const label = `${history.name} action ${index}`;
      if (action.op === 'pre') {
        receipts.set(action.id, scopes[action.scope].ctx.on('tools/pre-execute', async (exec, next) => {
          assert.equal(exec.callId,callId); assert.equal(exec.agent,agent); assert.deepEqual(exec.arguments,{marker:'original'});
          trace.push(`${action.id}+`);
          let result;
          if (action.kind.startsWith('abort-')) controller.abort();
          if (action.kind === 'abort-allow') result={kind:'allow'};
          else if (action.kind === 'deny' || action.kind === 'abort-deny') result={kind:'deny',reason:'policy denial'};
          else if (action.kind === 'cancel') result={kind:'cancel'};
          else if ((action.kind === 'ask' || action.kind === 'abort-ask')) result={kind:'ask',reason:'audit reason',displayReason:{en:'Approve read?',ja:'読み取りを承認しますか？'}};
          else { result=await next(); if(action.kind==='twice') result=await next(); }
          trace.push(`${action.id}-`); return result;
        }));
      } else if(action.op==='guard') receipts.set(action.id,scopes[action.scope].ctx.tools.guard(()=>{trace.push(action.id);return 'mandatory guard';}));
      else if(action.op==='remove') await receipts.get(action.id)();
      else if(action.op==='rebind') binding.rebind(keys[action.parent]);
      else if(action.op==='close') await scopes[action.scope].dispose();
      else if(action.op==='outcome') outcome=action.value;
      else if(action.op==='call') {
        trace.length=0; callId=`pre-${probes++}`; agent=keys[action.scope]; const before=approvals; controller=new AbortController();
        const result=await ctx.tools.execute({callId,name:'read',arguments:{marker:'original'},agent,signal:controller.signal});
        assert.deepEqual(trace,action.trace,label);
        assert.equal(approvals-before,action.trace.includes('approval')?1:0,label);
        assert.equal(result.isError,action.status!=='allowed',label);
        if(action.status==='allowed') assert.equal(result.value,'body',label);
        else if(action.status==='cancelled') assert.equal(result.error.info.code,'ABORTED_BEFORE_DISPATCH',label);
        else assert.equal(result.error.message,action.reason,label);
      } else assert.fail(`unknown action ${action.op}`);
    }
    console.log(`PASS ${history.name}`);
  } finally { await ctx.fiber.dispose(); }
}
console.log(`Actual ToolRuntime: ${fixture.histories.length} histories, ${probes} pre-execute probes`);
