/** Compare turn-conclusion authority against the actual hash-pinned ToolRuntime. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4);
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_conclusion.json',import.meta.url),'utf8'));
assert.equal(manifest.commit,fixture.reference_commit);
for(const test of fixture.cases){
 const ctx=new Context(),controller=new AbortController();
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({name:'end',description:'end',parameters:{type:'object'},output:{schema:{type:'integer'},render(_args,value){return [{type:'text',text:String(value)}];}},async execute(_args,exec){
    if(test.request){exec.concludeTurn();exec.concludeTurn();}
    if(test.cancel)controller.abort();
    if(['error','panic'].includes(test.body))throw new Error('PRIVATE');
    return test.body==='invalid'?'invalid':3;
   }});
   if(test.wrapper!=='none')inner.on('tools/execute',async(_exec,next)=>{
    if(test.wrapper==='short')return {isError:false,value:3,content:[],concludesTurn:true};
    const result=await next();
    if(test.wrapper==='revive')return {isError:false,value:3,content:[]};
    return {...result,...test.wrapper==='forge'?{concludesTurn:true}:{}};
   });
   inner.on('tools/post-execute',async()=>{
    if(test.post==='throw')throw new Error('PRIVATE');
    if(test.post==='block')return {kind:'block',feedback:[{type:'text',text:'blocked'}]};
    if(test.post==='value')return {kind:'accept',value:7};
    if(test.post==='content')return {kind:'accept',content:[{type:'text',text:'reviewed'}]};
    return {kind:'accept'};
   });
  }});
  const result=await ctx.tools.execute({callId:'call',name:'end',arguments:{},signal:controller.signal});
  assert.equal(result.concludesTurn===true,test.expected,test.name);
  assert.equal(result.isError,test.error,test.name);
  console.log(`PASS ${test.name}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} turn-conclusion cases`);
