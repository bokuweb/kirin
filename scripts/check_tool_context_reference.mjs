/** Exercise context composition against the actual, hash-verified ToolRuntime. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4);
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_contexts.json',import.meta.url),'utf8'));
assert.equal(manifest.commit,fixture.reference_commit);
const context=id=>({id,role:'user',source:{kind:'example',form:'notice',summary:id},content:[{type:'text',text:id}]});
for(const test of fixture.cases){
 const ctx=new Context();
 try {
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({name:'read',description:'read',parameters:{type:'object'},output:{schema:{type:'integer'},render(_args,value){return [{type:'text',text:String(value)}];}},async execute(){return 3;}});
   inner.on('tools/execute',async(_exec,next)=>{
    const result=await next();
    return {...result,...test.failed?{isError:true,error:{message:'failed'}}:{},additionalContexts:test.body.map(context)};
   });
   inner.on('tools/post-execute',async()=>{
    const additionalContexts=test.policy.map(context);
    if(test.mode==='throw')throw new Error('PRIVATE');
    if(test.mode==='block')return {kind:'block',feedback:[{type:'text',text:'blocked'}],additionalContexts};
    if(test.mode==='value')return {kind:'accept',value:7,additionalContexts};
    if(test.mode==='content')return {kind:'accept',content:[{type:'text',text:'reviewed'}],additionalContexts};
    return {kind:'accept',additionalContexts};
   });
  }});
  const result=await ctx.tools.execute({callId:'c',name:'read',arguments:{},signal:new AbortController().signal});
  assert.equal(result.isError,test.error,test.name);
  assert.deepEqual((result.additionalContexts??[]).map(c=>c.id),test.expected,test.name);
  for(const c of result.additionalContexts??[])assert.deepEqual(c,context(c.id));
  console.log(`PASS ${test.name}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} context composition cases`);
