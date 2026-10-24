/** Probe post decisions in the actual pinned ToolRuntime, sharing Rust fixtures. */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4,'pass upstream root and TypeScript compiler path');
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_post_policy.json',import.meta.url),'utf8'));
assert.equal(fixture.reference_commit,manifest.commit);
for(const test of fixture.cases){
 const ctx=new Context();let renders=0;
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({name:'read',description:'read',parameters:{type:'object'},output:{schema:{oneOf:[{type:'integer'},{type:'null'}]},render(args,value){renders++;return [{type:'text',text:`${args.prefix}:${JSON.stringify(value)}`}];},presentationMeta(_args,value){return {value};}},async execute(){if(test.mode.endsWith('-error'))throw new Error('PRIVATE_BODY');return 3;}});
   inner.on('tools/post-execute',async(_exec,result,next)=>{
    switch(test.mode){
     case 'content':case 'content-error':return {kind:'accept',content:[{type:'text',text:'reviewed'}]};
     case 'empty':return {kind:'accept',content:[]};
     case 'value':case 'value-error':return {kind:'accept',value:7};
     case 'null':return {kind:'accept',value:null};
     case 'invalid':return {kind:'accept',value:'wrong type'};
     case 'block':return {kind:'block',feedback:[{type:'text',text:'blocked'}]};
     case 'empty-block':return {kind:'block',feedback:[]};
     case 'throw':throw new Error('PRIVATE_POST_PAYLOAD');
     case 'delegate':return next();
     case 'twice':await next();return next();
     default:return {kind:'accept'};
    }
   });
   if(['delegate','twice'].includes(test.mode)){
    inner.on('tools/post-execute',async(_exec,result,next)=>{assert.equal(result.value,3);return next();});
    inner.on('tools/post-execute',async()=>({kind:'accept',value:7}));
   }
  }});
  const result=await ctx.tools.execute({callId:'original',name:'read',arguments:{prefix:'p'},signal:new AbortController().signal});
  assert.equal(result.isError,test.error,test.name);assert.equal(renders,test.renders,test.name);
  if(test.text!==null)assert.equal(result.content.filter(c=>c.type==='text').map(c=>c.text).join('\n'),test.text,test.name);
  if(!test.error){assert.deepEqual(result.value,test.value,test.name);assert.deepEqual(result.meta,{value:test.value},test.name);}
  if(['block','empty-block'].includes(test.mode)){assert.equal(result.value,undefined);assert.equal(result.meta,undefined);}
  console.log(`PASS ${test.name}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} post-execute policy cases`);
