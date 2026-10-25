/** Run the entire pinned, pure retainContent module with explicit byte pricing. */
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import vm from 'node:vm';
assert.equal(process.argv.length,4,'pass pinned source root and TypeScript compiler path');
const fixture=JSON.parse(readFileSync(new URL('../crates/kirin-spill/tests/fixtures/deepseek_text_retention.json',import.meta.url),'utf8'));
assert.equal(fixture.reference_commit,'687f282e8625c6b8d11ff58211a90524be2e4317');
const source=readFileSync(resolve(process.argv[2],fixture.source));
assert.equal(createHash('sha256').update(source).digest('hex'),fixture.sha256,'pinned source hash');
const {default:ts}=await import(pathToFileURL(resolve(process.argv[3])).href);
assert.equal(ts.version,'6.0.3');
const js=ts.transpileModule(source.toString('utf8'),{compilerOptions:{target:ts.ScriptTarget.ES2022,module:ts.ModuleKind.ESNext}}).outputText;
const module=new vm.SourceTextModule(js);
await module.link(()=>{throw new Error('unexpected runtime dependency');});
await module.evaluate();
for(const test of fixture.cases){
 const actual=module.namespace.retainContent(test.blocks,test.budget,b=>Buffer.byteLength(b.text,'utf8'));
 const text=blocks=>blocks.map(b=>b.text).join('');
 assert.equal(text(actual.head),test.head,test.name);
 assert.equal(text(actual.tail),test.tail,test.name);
 assert.equal(actual.omittedBytes,test.omitted_bytes,test.name);
 assert.equal(actual.omittedImages,0,test.name);
}
console.log(`Actual pinned retainContent: ${fixture.cases.length} text cases with UTF-8 byte pricing`);
