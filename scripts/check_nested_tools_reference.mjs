/** Execute nested native composites through the complete pinned ToolRuntime. */
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length,4);
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
const {Context}=namespace('@deepseek-ai/cordis');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_nested_tools.json',import.meta.url),'utf8'));
assert.equal(manifest.commit,fixture.reference_commit);
const context=id=>({id,role:'user',content:[{type:'text',text:id}],source:{kind:'example',form:'notice',summary:id}});
const stages=[
 ...['outer','middle','leaf'].flatMap(name=>['pre','guard','before','body'].map(stage=>`${name}:${stage}`)),
 ...['leaf','middle','outer'].flatMap(name=>['after','project','post','final'].map(stage=>`${name}:${stage}`)),
];
let runs=0;
for(const test of fixture.cases){
 const ctx=new Context(),agent={name:'child'},tokens=[];
 let controller,seen,bodies,controllers;
 function observe(stage,exec){
  seen.push(`${exec.name}:${stage}`);
  const parent=exec.name==='outer'?undefined:bodies.get(exec.name==='middle'?'outer':'middle')?.token;
  assert.equal(exec.parent,parent);assert.equal(exec.rootCallId,'root');
  assert.equal(exec.callId,exec.name==='outer'?'root':'reused');
  assert.equal(exec.agent,agent);assert.deepEqual(exec.arguments,{n:1});
  assert.equal(Object.isFrozen(exec.arguments),true);
  const prior=tokens.find(record=>record.run===runs&&record.name===exec.name);
  if(prior)assert.equal(prior.token,exec.token);
  else {assert.ok(!tokens.some(record=>record.token===exec.token));tokens.push({run:runs,name:exec.name,token:exec.token});}
 }
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin({inject:['tools'],apply(inner){
   for(const name of ['outer','middle','leaf'])inner.tools.register({
    name,description:name,parameters:{type:'object',properties:{n:{type:'integer'}},required:['n']},
    output:{schema:{type:'integer'},render(_args,value){return [{type:'text',text:String(value)}];}},
    async execute(_args,exec){
     observe('body',exec);bodies.set(name,exec);
     if(name==='leaf'){
      exec.deferContext(context('leaf'));
      if(test.mode==='leaf_error')throw new Error('PRIVATE');
      if(test.mode==='child_cancel')controllers.get('leaf').abort();
      if(test.mode==='parent_cancel')controller.abort();
      if(!['no_conclusion','child_cancel','parent_cancel'].includes(test.mode))exec.concludeTurn();
      return 7;
     }
     exec.deferContext(context(`${name}-before`));
     const child=new AbortController();
     controllers.set(name==='outer'?'middle':'leaf',child);
     const abort=()=>child.abort();
     exec.signal.addEventListener('abort',abort,{once:true});
     if(exec.signal.aborted)child.abort();
     let result;
     try{
      result=await inner.tools.execute({callId:'reused',rootCallId:exec.rootCallId,
       name:name==='outer'?'middle':'leaf',arguments:{n:1},parent:exec.token,
       agent:exec.agent,signal:child.signal});
     }finally{exec.signal.removeEventListener('abort',abort);}
     for(const item of result.additionalContexts??[])exec.deferContext(item);
     exec.deferContext(context(`${name}-after`));
     if(result.concludesTurn)exec.concludeTurn();
     if(name==='outer'&&test.mode==='outer_error')throw new Error('PRIVATE');
     return 7;
    },
    projectContent(exec){observe('project',exec);},
    finalizeContent(exec){observe('final',exec);},
   });
   inner.on('tools/pre-execute',async(exec,next)=>{observe('pre',exec);return next();});
   inner.tools.guard(exec=>{observe('guard',exec);});
   inner.on('tools/execute',async(exec,next)=>{
    observe('before',exec);const result=await next();
    observe('after',exec);return result;
   });
   inner.on('tools/post-execute',async(exec,_result,next)=>{
    observe('post',exec);
    return ((test.mode==='middle_block'&&exec.name==='middle')||(test.mode==='outer_block'&&exec.name==='outer'))
     ?{kind:'block',feedback:[{type:'text',text:'blocked'}]}:next();
   });
  }});
  for(let round=0;round<2;round++){
   controller=new AbortController();seen=[];bodies=new Map();controllers=new Map();runs++;
   const result=await ctx.tools.execute({callId:'root',name:'outer',arguments:{n:1},agent,signal:controller.signal});
   assert.equal(result.isError,test.error,test.mode);
   assert.equal(result.concludesTurn===true,test.concludes,test.mode);
   assert.deepEqual((result.additionalContexts??[]).map(item=>item.id),test.contexts??fixture.contexts,test.mode);
   assert.deepEqual(seen,stages,test.mode);
   assert.equal(controller.signal.aborted,test.mode==='parent_cancel',test.mode);
  }
  console.log(`PASS ${test.mode}`);
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual ToolRuntime: ${fixture.cases.length} nested histories, ${runs} outer executions`);
