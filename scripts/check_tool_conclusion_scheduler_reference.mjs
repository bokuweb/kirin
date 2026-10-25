/** Execute the hash-pinned scheduler with actual ToolRuntime and Session classes. */
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import vm from 'node:vm';
import {loadSkillInvocationRuntime} from './pinned_skill_invocation_runtime.mjs';

assert.equal(process.argv.length,5,
 'usage: node --experimental-vm-modules script runtime-root agent-loop-root typescript.js');
const {default:ts}=await import(pathToFileURL(resolve(process.argv[4])).href);
const {namespace,manifest}=await loadSkillInvocationRuntime(resolve(process.argv[2]),ts);
assert.equal(manifest.commit,'687f282e8625c6b8d11ff58211a90524be2e4317');
const file=resolve(process.argv[3],'packages/core/agent-loop/src/tool-calls.ts');
const source=readFileSync(file);
assert.equal(createHash('sha256').update(source).digest('hex'),
 '5c7e8d8ff0028b436efdd13e5dffa4801d2311c211c3af039e7dab705f87b303');
const scheduler=new vm.SourceTextModule(ts.transpileModule(source.toString('utf8'),{
 compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.ESNext},
}).outputText,{identifier:file});
const imports=['@deepseek-ai/dsh-llm','@deepseek-ai/dsh-tools','@deepseek-ai/dsh-util-values'];
assert.deepEqual([...scheduler.dependencySpecifiers].sort(),[...imports].sort());
await scheduler.link(specifier=>{
 assert.ok(imports.includes(specifier));
 const actual=namespace(specifier);
 // Bridge the real loaded namespaces unchanged; no scheduler/runtime substitutes.
 return new vm.SyntheticModule(Object.keys(actual),function(){
  for(const name of Object.keys(actual))this.setExport(name,actual[name]);
 },{identifier:specifier});
});
await scheduler.evaluate();
const {executeToolCalls}=scheduler.namespace;
const {Context}=namespace('@deepseek-ai/cordis');
const {Session,SessionId}=namespace('@deepseek-ai/dsh-session');
const {ToolCallId}=namespace('@deepseek-ai/dsh-llm');
let count=0;
for(const parallel of [false,true])for(const requests of [[false,false],[true,false],[false,true],[true,true]]){
 const ctx=new Context(),session=Session.create(SessionId(`conclusion-${count}`)),ran=[];
 try{
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  // Host wiring only. The complete Agent/AgentLoop state machine is not loaded.
  const agent={session};
  ctx.agents={requireInitiator:()=>agent};
  ctx.agentLoop={config:{maxParallelToolCalls:{get:()=>2}}};
  await ctx.plugin({inject:['tools'],apply(inner){
   requests.forEach((request,index)=>inner.tools.register({
    name:`tool${index}`,description:'conclusion probe',parameters:{type:'object'},
    output:{schema:{type:'integer'},render(_args,value){return [{type:'text',text:`result${value}`}];}},
    isConcurrencySafe:()=>parallel,
    async execute(_args,exec){
     ran.push(index);
     if(request)exec.concludeTurn();
     return index;
    },
   }));
  }});
  const calls=requests.map((_,index)=>({type:'tool_call',id:ToolCallId(`call${index}`),
   name:`tool${index}`,arguments:'{}'}));
  const outcome=await executeToolCalls(ctx,1,1,calls,new AbortController().signal,
   ()=>assert.fail('no additional contexts in this probe'));
  assert.deepEqual(outcome,{concluded:requests.some(Boolean)});
  assert.deepEqual(ran,[0,1],'remaining bodies must run after a conclusion');
  const results=session.snapshotEvents().filter(event=>event.type==='tool/result');
  assert.deepEqual(results.map(event=>event.data.message.toolCallId),['call0','call1']);
  assert.ok(results.every(event=>!event.data.message.isError));
  console.log(`PASS ${parallel?'parallel':'exclusive'} ${requests.join(',')}`);
  count++;
 }finally{await ctx.fiber.dispose();}
}
console.log(`Actual scheduler + ToolRuntime + Session: ${count} batch-conclusion cases`);
