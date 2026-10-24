/** Partial discovery through the actual pinned SkillRegistry and model skill tool.
 * Only provider I/O and working-directory resolution are fixture adapters.
 * This does not execute AgentService admission or persistence.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';

assert.equal(process.argv.length, 4, 'pass upstream root and TypeScript compiler path');
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { skillTool, namespace, manifest } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-skills/tests/fixtures/deepseek_partial_skill_loading.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
const { Context } = namespace('@deepseek-ai/cordis');
const { createScope } = namespace('@deepseek-ai/dsh-scope');
const ctx = new Context();
const agent = { cwd: '/fixtures/partial-loading' };
let scoped, state, control, bodies = 0, loads = 0;
try {
  await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
  await ctx.plugin(namespace('@deepseek-ai/dsh-skill').default);
  await ctx.plugin({ inject: ['tools', 'skills'], apply(inner) {
    inner.provide('workingDirectory', { async ensure(caller, signal) {
      assert.equal(caller, agent); signal.throwIfAborted(); return caller.cwd;
    } });
    const definition = () => ({ name: 'research', description: state.description,
      source: 'custom', provider: 'fixture', content: state.description,
      invocation: { modelInvocable: state.model, userInvocable: true } });
    inner.skills.registerProvider(owner => {
      control = owner;
      return { name: 'fixture', async list() {
        if (state.mode === 'failed') throw new Error('fixture discovery failure');
        return { candidates: [{ ...definition(), rank: 0, locator: 'research' }], complete: state.mode === 'complete' };
      }, async get(candidate, options) {
        assert.equal(candidate.locator, 'research');
        assert.equal(options.cwd, agent.cwd);
        assert.ok(options.signal instanceof AbortSignal);
        bodies++; return definition();
      } };
    });
    skillTool.namespace.apply(inner);
    scoped = createScope(inner, agent);
  } });
  for (const [index, action] of fixture.actions.entries()) {
    const label = `action ${index}: ${JSON.stringify(action)}`;
    if (action.op === 'set') { state = action; control.invalidate(); }
    else if (action.op === 'snapshot') {
      const snapshot = await ctx.skills.snapshot({ scope: agent, cwd: agent.cwd, signal: new AbortController().signal });
      assert.equal(snapshot.complete, action.complete, label);
      assert.deepEqual(snapshot.skills.map(info => info.description), action.description === null ? [] : [action.description], label);
    } else {
      assert.equal(action.op, 'load', label);
      const result = await ctx.tools.execute({ callId: `partial-${loads++}`, name: 'skill',
        arguments: { name: 'research' }, agent, signal: new AbortController().signal });
      assert.equal(result.isError, action.body === null, label);
      if (action.body === null) assert.equal(result.value, undefined, label);
      else assert.equal(result.value.content, action.body, label);
      assert.equal(bodies, action.bodies, label);
    }
  }
  assert.ok(scoped);
} finally { await ctx.fiber.dispose(); }
console.log(`Actual pinned partial skill loading: ${fixture.actions.length} actions, ${loads} model loads, ${bodies} body reads`);
