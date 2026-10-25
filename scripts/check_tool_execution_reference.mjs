/** Compare immutable execution identity across the actual hash-pinned ToolRuntime. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4);
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_execution.json',import.meta.url),'utf8'));
assert.equal(manifest.commit,fixture.reference_commit);
for(const test of fixture.cases){
 const ctx=new Context(),controller=new AbortController(),seen=[],tokens=[];
 const agent={name:'child'};
 function observe(stage,exec){
  seen.push(stage);tokens.push(exec.token);
  assert.equal(typeof exec.token,'symbol');
  assert.equal(exec.agent,agent);assert.equal(exec.callId,'reused');
  assert.equal(exec.rootCallId,'reused');assert.equal(exec.name,'probe');
  assert.deepEqual(exec.arguments,{n:1});
  assert.equal(Object.isFrozen(exec.arguments),true);
 }
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({name:'probe',description:'probe',parameters:{type:'object'},
    output:{schema:{type:'integer'},render(_args,value){return [{type:'text',text:String(value)}];}},
    async execute(_args,exec){observe('body',exec);if(test.name==='body_throw')throw new Error('PRIVATE');return 7;},
    projectContent(exec){observe('project',exec);if(test.name==='project_throw')throw new Error('PRIVATE');},
    finalizeContent(exec){observe('final',exec);if(test.name==='final_throw')throw new Error('PRIVATE');},
   });
   inner.on('tools/pre-execute',async(exec,next)=>{observe('pre',exec);if(test.name==='pre_throw')throw new Error('PRIVATE');return test.name==='pre_deny'?{kind:'deny',reason:'blocked'}:next();});
   inner.tools.guard(exec=>{observe('guard',exec);if(test.name==='guard_throw')throw new Error('PRIVATE');return test.name==='guard_deny'?'blocked':undefined;});
   inner.on('tools/execute',async(exec,next)=>{
    observe('before',exec);
    if(test.name==='repeat')await next();
    const result=test.name==='short'?{isError:false,value:7,content:[]}:await next();
    observe('after',exec);return result;
   });
   inner.on('tools/post-execute',async(exec,_result,next)=>{observe('post',exec);return test.name==='post_block'?{kind:'block',feedback:[{type:'text',text:'blocked'}]}:next();});
  }});
  let previous;
  for(let round=0;round<2;round++){
   seen.length=0;tokens.length=0;
   if(test.name==='cancel_before')controller.abort();
   const result=await ctx.tools.execute({callId:'reused',name:'probe',arguments:{n:1},agent,signal:controller.signal});
   assert.equal(result.isError,test.error,test.name);
   assert.deepEqual(seen,test.stages,test.name);
   assert.ok(tokens.every(token=>token===tokens[0]),test.name);
   assert.notEqual(tokens[0],previous,'replayed IDs mint fresh identity');previous=tokens[0];
  }
  console.log(`PASS ${test.name}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} identity histories, ${fixture.cases.length*2} executions`);
