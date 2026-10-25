/** Execute the actual pinned run_code queue through a controlled evaluator adapter.
 * The adapter calls supplied bindings; it does not evaluate a program or replace scheduling.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';
assert.equal(process.argv.length, 4, 'pass upstream source root and TypeScript compiler path');
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { namespace, manifest } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const { Context } = namespace('@deepseek-ai/cordis');
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_tool_scheduler.json', import.meta.url), 'utf8'));
assert.equal(manifest.commit, fixture.reference_commit);
const deferred = () => {
    let resolve;
    const promise = new Promise(r => { resolve = r; });
    return { promise, resolve };
};
for (const scenario of fixture.cases) {
    const ctx = new Context(), seen = [], observed = new Map(), body = Array.from({ length: 3 }, deferred), post = Array.from({ length: 3 }, deferred);
    const signal = new AbortController();
    let replace, dispose;
    const record = (stage, n) => { const event = `${stage}:${n}`; seen.push(event); observed.get(event)?.resolve(); };
    const until = async (event) => {
        if (seen.includes(event)) return;
        const gate = deferred();
        observed.set(event, gate);
        await gate.promise;
    };
    const invoke = async (bindings) => {
        const fn = bindings[0].functions.probe;
        const first = fn({ n: 0 });
        first.catch(() => { });
        await until('body:0');
        const second = fn({ n: 1 });
        second.catch(() => { });
        if (scenario.mode === 'parallel') {
            await until('body:1');
            body[1].resolve();
            await until('done:1');
            assert.ok(!seen.some(e => e.startsWith('post:')));
            body[0].resolve();
            await until('post:0');
            post[0].resolve();
            await first;
            await until('post:1');
            post[1].resolve();
            await second;
        }
        else if (scenario.mode === 'exclusive') {
            const third = fn({ n: 2 });
            third.catch(() => { });
            dispose();
            replace(n => n !== 1);
            body[0].resolve();
            await until('post:0');
            post[0].resolve();
            await first;
            await until('body:1');
            body[1].resolve();
            await until('post:1');
            assert.ok(!seen.includes('pre:2'));
            post[1].resolve();
            await second;
            await until('body:2');
            body[2].resolve();
            post[2].resolve();
            await third;
        }
        else {
            signal.abort();
            await until('post:0');
            post[0].resolve();
            await Promise.allSettled([first, second]);
        }
        return { logs: [], value: 7 };
    };
    try {
        ctx.provide('ptcRuntime', { language: 'typescript', programFormat: 'function-body', resolve(input) { return input; }, run(input) { return invoke(input.bindings); } });
        await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
        await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default, { mode: 'ptc', maxParallelSubCalls: scenario.mode === 'cancel' ? 1 : 2 });
        await ctx.plugin({ inject: ['tools'], apply(inner) {
                replace = classifier => {
                    dispose = inner.tools.register({ name: 'probe', description: 'probe', parameters: { type: 'object', properties: { n: { type: 'integer' } }, required: ['n'] },
                        isConcurrencySafe: args => classifier(args.n),
                        output: { schema: { type: 'integer' }, render() { return [{ type: 'text', text: '7' }]; } },
                        async execute(args, exec) {
                            record('body', args.n);
                            let abort;
                            const cancelled = new Promise(resolve => {
                                abort = () => { record('cleanup', args.n); resolve(); };
                                if (exec.signal.aborted)
                                    abort();
                                else
                                    exec.signal.addEventListener('abort', abort, { once: true });
                            });
                            try {
                                await Promise.race([body[args.n].promise, cancelled]);
                            }
                            finally {
                                exec.signal.removeEventListener('abort', abort);
                            }
                            record('done', args.n);
                            return 7;
                        },
                    });
                };
                replace(n => scenario.mode !== 'exclusive' || n !== 0);
                inner.on('tools/pre-execute', async (exec, next) => { if (exec.name === 'probe')
                    record('pre', exec.arguments.n); return next(); });
                inner.on('tools/post-execute', async (exec, _result, next) => {
                    if (exec.name === 'probe') {
                        record('post', exec.arguments.n);
                        await post[exec.arguments.n].promise;
                        record('committed', exec.arguments.n);
                    }
                    return next();
                });
            } });
        const result = await ctx.tools.execute({ callId: 'root', name: 'run_code', arguments: { code: 'controlled-adapter', description: 'queue comparison' }, signal: signal.signal });
        assert.equal(result.isError, scenario.mode === 'cancel', scenario.mode);
        assert.deepEqual(seen, scenario.events, scenario.mode);
        console.log(`PASS ${scenario.mode}`);
    }
    finally {
        await ctx.fiber.dispose();
    }
}
console.log(`Actual run_code queue: ${fixture.cases.length} controlled scenarios (no evaluator claim)`);
