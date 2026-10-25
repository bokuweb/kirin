/** Check policy/body/commit boundaries through the pinned runtime's scheduler capability. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4);
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const tools=namespace('@deepseek-ai/dsh-tools');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_stages.json',import.meta.url),'utf8'));
assert.equal(manifest.commit,fixture.reference_commit);
let runs=0;
for(const test of fixture.cases){
 const ctx=new Context(),seen=[],executions=[],tokens=[];
 const observe=(stage,exec)=>{seen.push(stage);executions.push(exec);};
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(tools.default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({
    name:'probe',description:'probe',parameters:{type:'object'},
    output:{schema:{type:'integer'},render(){return [{type:'text',text:'7'}];}},
    execute(_args,exec){observe('body',exec);if(test.mode==='body_error')throw Error('PRIVATE');return 7;},
    projectContent(exec){observe('project',exec);},
    finalizeContent(exec){observe('final',exec);},
   });
   inner.on('tools/pre-execute',async(exec,next)=>{
    observe('pre',exec);
    if(test.mode==='pre_failure')throw Error('PRIVATE');
    return test.mode==='pre_denied'?{kind:'deny',reason:'blocked'}:next();
   });
   inner.tools.guard(exec=>{observe('guard',exec);return test.mode==='guard_denied'?'blocked':undefined;});
   inner.on('tools/execute',async(exec,next)=>{
    observe('before',exec);if(test.mode==='middleware_failure')throw Error('PRIVATE');
    const result=await next();observe('after',exec);return result;
   });
   inner.on('tools/post-execute',async(exec,_result,next)=>{
    observe('post',exec);if(test.mode==='post_failure')throw Error('PRIVATE');return next();
   });
  }});
  const scheduler=ctx.tools[tools.TOOL_RUNTIME_SCHEDULER];
  for(let round=0;round<2;round++){
   seen.length=0;executions.length=0;
   const prepared=await scheduler.prepare({callId:'reused',name:'probe',arguments:{},signal:new AbortController().signal});
   assert.deepEqual(seen,test.prepare,`${test.mode}:prepare`);
   const dispatched=prepared.kind==='dispatch'?await scheduler.dispatch(prepared.exec):prepared;
   assert.deepEqual(seen,[...test.prepare,...test.dispatch],`${test.mode}:dispatch`);
   const result=dispatched.kind==='post-result'
    ?await scheduler.finalize(prepared.exec,dispatched.result):scheduler.finish(prepared.exec,dispatched.result);
   assert.deepEqual(seen,[...test.prepare,...test.dispatch,...test.finish],`${test.mode}:finish`);
   assert.equal(result.isError===true,test.error,test.mode);
   assert.ok(!tokens.includes(prepared.exec.token));tokens.push(prepared.exec.token);
   for(const exec of executions){assert.equal(exec.token,prepared.exec.token);assert.equal(exec.callId,'reused');}
   runs++;
  }
  console.log(`PASS ${test.mode}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime staged scheduler: ${fixture.cases.length} scenarios, ${runs} executions`);
