/** Run last-mile content transforms through the actual hash-pinned ToolRuntime. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4);
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_finalization.json',import.meta.url),'utf8'));
assert.equal(manifest.commit,fixture.reference_commit);
const context={id:'deferred',role:'user',content:[{type:'text',text:'deferred'}],source:{kind:'example',form:'notice',summary:'deferred'}};
for(const test of fixture.cases){
 const ctx=new Context(),controller=new AbortController(),observed=[];
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({name:'read',description:'read',parameters:{type:'object'},output:{schema:{type:'integer'},render(_args,value){return [{type:'text',text:String(value)}];},presentationMeta(){return {view:'integer'};}},async execute(_args,exec){
    if(['error','panic'].includes(test.body))throw new Error('PRIVATE_BODY');
    if(test.body==='cancel')controller.abort();
    if(test.body==='conclude')exec.concludeTurn();
    if(test.body==='defer')exec.deferContext(context);
    return test.body==='invalid'?'invalid':3;
   },finalizeContent(exec,result){
    assert.equal(exec.name,'read');observed.push(result);
    if(test.finalizer==='none')return undefined;
    if(test.finalizer==='empty')return [];
    if(['throw','panic'].includes(test.finalizer))throw new Error('PRIVATE_FINALIZER');
    if(test.finalizer==='invalid')return [17];
    return [{type:'text',text:result.isError?'final:error':'final:success'}];
   }});
   if(test.wrapper)inner.on('tools/execute',async(_exec,next)=>{
    const result=await next();
    if(test.wrapper==='throw')throw new Error('PRIVATE_WRAPPER');
    if(test.wrapper==='replace')return {isError:false,value:7,content:[]};
    return result;
   });
   if(test.pre)inner.on('tools/pre-execute',async()=>{
    if(test.pre==='deny')return {kind:'deny',reason:'policy'};
    if(test.pre==='cancel')return {kind:'cancel'};
    throw new Error('PRIVATE_PRE');
   });
   if(test.post)inner.on('tools/post-execute',async()=>{
    if(test.post==='throw')throw new Error('PRIVATE_POST');
    if(test.post==='block')return {kind:'block',feedback:[{type:'text',text:'blocked'}]};
    if(test.post==='value')return {kind:'accept',value:9};
    return {kind:'accept',content:[{type:'text',text:'reviewed'}]};
   });
  }});
  if(test.preaborted)controller.abort();
  const result=await ctx.tools.execute({callId:'c',name:'read',arguments:test.bad_args?[]:{},signal:controller.signal});
  assert.equal(observed.length,1,test.name);
  assert.equal(observed[0].isError,test.input_error,test.name);
  const text=r=>r.content.filter(c=>c.type==='text').map(c=>c.text).join('\n');
  if(test.input_text!==undefined)assert.equal(text(observed[0]),test.input_text,test.name);
  assert.equal(result.isError,test.error,test.name);
  assert.deepEqual(result.value,test.value,test.name);
  if(test.text!==null)assert.equal(text(result),test.text,test.name);
  assert.deepEqual(result.meta,test.meta,test.name);
  assert.equal((result.additionalContexts??[]).length,test.contexts,test.name);
  assert.equal(result.concludesTurn===true,test.concludes===true,test.name);
  console.log(`PASS ${test.name}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} finalization cases`);
