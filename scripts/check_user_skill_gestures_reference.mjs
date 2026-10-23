/**
 * Shared direct-user cases through actual pinned tool-skill pre-step listeners,
 * Cordis waterfall, SkillRegistry and an actual empty Session. Only provider
 * I/O, working directory and the enclosing agent's data are fixtures.
 * This does not execute AgentService admission or persist the returned batch.
 *
 * node --experimental-vm-modules scripts/check_user_skill_gestures_reference.mjs \
 *   UPSTREAM_ROOT /absolute/path/to/typescript/lib/typescript.js
 * Uses the same complete, hash-checked source/data manifest as invocation tests.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';

assert.equal(process.argv.length, 4, 'pass upstream root and TypeScript compiler path');
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { skillTool, namespace } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const { Context } = namespace('@deepseek-ai/cordis');
const { scopeTarget } = namespace('@deepseek-ai/dsh-scope');
const { Session, SessionId } = namespace('@deepseek-ai/dsh-session');
const { createUserMessage } = namespace('@deepseek-ai/dsh-llm');
const skills = namespace('@deepseek-ai/dsh-skill');
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-core/tests/fixtures/deepseek_user_skill_gestures.json', import.meta.url), 'utf8'));
for (const test of fixture.cases) {
  const ctx = new Context();
  const agent = { session: Session.create(SessionId('gestures')), cwd: '/fixtures/user-gestures' };
  const trace = [];
  const definitions = fixture.skills.map(info => ({
    name: info.name, description: info.name, source: 'custom', provider: 'fixture',
    invocation: { modelInvocable: info.model, userInvocable: info.user }, content: `BODY_${info.name}`,
  }));
  try {
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
    await ctx.plugin(skills.default);
    await ctx.plugin({ inject: ['tools', 'skills'], apply(inner) {
      inner.provide('workingDirectory', { async ensure(caller, signal) {
        assert.equal(caller, agent); signal.throwIfAborted(); return caller.cwd;
      } });
      inner.skills.registerProvider(() => ({ name: 'fixture',
        list: async () => ({ candidates: definitions.map(info => ({ ...info, rank: 0, locator: info.name })), complete: true }),
        get: async (candidate, options) => {
          assert.equal(options.scope, agent); assert.equal(options.cwd, agent.cwd);
          assert.ok(options.signal instanceof AbortSignal);
          trace.push(candidate.name);
          return definitions.find(info => info.name === candidate.name);
        },
      }));
      skillTool.namespace.apply(inner);
    } });
    const user = createUserMessage({ content: [{ type: 'text', text: test.prompt }], source: { kind: 'user' } });
    const background = createUserMessage({ content: [{ type: 'text', text: test.background ?? '/hidden' }], source: { kind: 'fixture-context' } });
    // A later listener's added user-role text is not the claimed direct-user batch.
    const later = createUserMessage({ content: [{ type: 'text', text: '/one' }], source: { kind: 'user' } });
    const messages = [user, background];
    const payload = { agent, messages, turn: 1, step: 1, signal: new AbortController().signal };
    const decision = await ctx.waterfall(scopeTarget(agent, agent), 'agent/pre-step', payload,
      async () => ({ kind: 'enter', messages: [...messages, later] }));
    assert.equal(decision.kind, 'enter', test.name);
    assert.deepEqual(decision.messages.slice(0, 3), [...messages, later], test.name);
    const injected = decision.messages.filter(message => message.source.kind === 'skill-invocation');
    assert.deepEqual(injected.map(message => message.source.name), test.selected, test.name);
    assert.deepEqual(decision.messages.slice(-injected.length || decision.messages.length), injected,
      `instructions come after background/catalog: ${test.name}`);
    for (const message of injected) {
      const definition = definitions.find(info => info.name === message.source.name);
      assert.equal(message.content[0].text, skills.renderSkillContent(definition), test.name);
    }
    const catalogs = decision.messages.filter(message => message.source.kind === 'skill-catalog');
    assert.equal(catalogs.length, 1, test.name);
    assert.deepEqual(catalogs[0].source.entries.map(entry => entry.name).sort(),
      fixture.skills.filter(info => info.model).map(info => info.name).sort(), test.name);
    const priorTrace = [...trace];
    assert.deepEqual(await ctx.waterfall(scopeTarget(agent, agent), 'agent/pre-step', payload,
      async () => ({ kind: 'reject' })), { kind: 'reject' }, test.name);
    assert.deepEqual(trace, priorTrace, `rejected step performs no body I/O: ${test.name}`);
    assert.equal(agent.session.seq, 0, 'pre-step returned data without inventing durable admission');
  } finally {
    await ctx.fiber.dispose();
  }
  console.log(`PASS ${test.name}`);
}
console.log(`Actual pinned pre-step skill gestures: ${fixture.cases.length} shared cases`);
