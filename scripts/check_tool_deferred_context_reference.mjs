/** Execute deferred-context cases through the actual hash-pinned ToolRuntime. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4);
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_deferred_contexts.json',import.meta.url),'utf8'));
assert.equal(manifest.commit,fixture.reference_commit);
const context=id=>({id,role:'user',content:[{type:'text',text:id}],source:{kind:'example',form:'notice',summary:id}});
for(const test of fixture.cases){
 const ctx=new Context(),controller=new AbortController();
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({name:'read',description:'read',parameters:{type:'object'},output:{schema:{type:'integer'},render(_args,value){return [{type:'text',text:String(value)}];}},async execute(_args,exec){
    if(test.body==='cancel_before_defer')controller.abort();
    exec.deferContext(context('first'));exec.deferContext(context('second'));
    if(test.body==='cancel')controller.abort();
    if(['error','panic'].includes(test.body))throw new Error('PRIVATE');
    return test.body==='invalid'?'invalid':3;
   }});
   if(test.wrapper!=='none')inner.on('tools/execute',async(_exec,next)=>{
    if(test.wrapper==='short')return {isError:false,value:7,content:[],additionalContexts:[context('wrapper')]};
    const result=await next();
    if(test.wrapper==='throw')throw new Error('PRIVATE');
    if(test.wrapper==='repeat')await next();
    if(test.wrapper==='cancel')controller.abort();
    if(['replace','revive'].includes(test.wrapper))return {isError:false,value:7,content:[],additionalContexts:[context('wrapper')]};
    return {...result,additionalContexts:[context('wrapper')]};
   });
   inner.on('tools/post-execute',async()=>{
    if(test.post==='throw')throw new Error('PRIVATE');
    const additionalContexts=[context('policy')];
    if(test.post==='block')return {kind:'block',feedback:[{type:'text',text:'blocked'}],additionalContexts};
    if(test.post==='value')return {kind:'accept',value:9,additionalContexts};
    if(test.post==='content')return {kind:'accept',content:[{type:'text',text:'reviewed'}],additionalContexts};
    return {kind:'accept'};
   });
  }});
  const result=await ctx.tools.execute({callId:'c',name:'read',arguments:{},signal:controller.signal});
  assert.equal(result.isError,test.error,test.name);
  assert.deepEqual((result.additionalContexts??[]).map(c=>c.id),test.expected,test.name);
  for(const c of result.additionalContexts??[])assert.deepEqual(c,context(c.id));
  console.log(`PASS ${test.name}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} deferred-context cases`);
