/** Exercise canonical value normalization in the actual hash-pinned ToolRuntime. */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4,'pass upstream root and TypeScript compiler path');
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_output.json',import.meta.url),'utf8'));
assert.equal(fixture.reference_commit,manifest.commit);
let probes=0;
for(const test of fixture.cases){
 const ctx=new Context(),trace=[]; let saved;
 try {
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   inner.tools.register({name:'read',description:'read',parameters:{type:'object'},output:{
    schema:test.schema,
    render(args,value){trace.push('render');if(test.mode==='render-fail')throw new Error('PRIVATE_RENDER_DETAIL');return [{type:'text',text:`${args.prefix}:${JSON.stringify(value)}`}];},
    presentationMeta(args){return {prefix:args.prefix};}
   },async execute(){trace.push('body');return test.value;}});
   inner.on('tools/execute',async(_exec,next)=>{
    if(test.mode==='short')return {value:['wrapped'],content:[{type:'text',text:'FORGED'}],meta:{forged:true},isError:false};
    if(test.mode==='missing')return {content:[{type:'text',text:'missing'}],isError:false};
    if(test.mode==='error')return {content:[{type:'text',text:'wrapper error'}],meta:null,isError:true,error:{message:'wrapper error'}};
    if(test.mode==='save'&&saved)return saved;
    const result=await next();
    if(test.mode==='save')saved=result;
    if(test.mode==='rebuild')return {...result};
    if(test.mode==='replace')return {...result,value:['wrapped'],content:[{type:'text',text:'FORGED'}],meta:{forged:true}};
    return result;
   });
  }});
  for(const expected of test.calls){
   trace.length=0;
   const result=await ctx.tools.execute({callId:`output-${probes++}`,name:'read',arguments:{prefix:expected.prefix},signal:new AbortController().signal});
   assert.deepEqual(trace,expected.trace,test.name);
   assert.equal(result.isError,expected.error,test.name);
   if(!expected.error){
    assert.deepEqual(result.value,expected.value,test.name);
    assert.deepEqual(result.content,[{type:'text',text:`${expected.prefix}:${JSON.stringify(expected.value)}`}],test.name);
    assert.deepEqual(result.meta,{prefix:expected.prefix},test.name);
   }else if(test.mode==='error'){
    assert.deepEqual(result.content,[{type:'text',text:'wrapper error'}]);assert.equal(result.meta,null);
   }
  }
  console.log(`PASS ${test.name}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} cases, ${probes} canonical output probes`);
