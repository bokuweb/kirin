/** Actual pinned registry, tool-skill listener and durable Session histories.
 * This runner does not execute AgentService admission or a storage backend.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';

assert.equal(process.argv.length, 4, 'pass upstream root and TypeScript compiler path');
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { skillTool, namespace, manifest } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const { Context } = namespace('@deepseek-ai/cordis');
const { createScope, scopeTarget } = namespace('@deepseek-ai/dsh-scope');
const { Session, SessionId } = namespace('@deepseek-ai/dsh-session');
const { createUserMessage } = namespace('@deepseek-ai/dsh-llm');
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-core/tests/fixtures/deepseek_skill_catalog_completeness.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
let steps = 0;
for (const history of fixture.histories) {
  const ctx = new Context();
  const agent = { session: Session.create(SessionId(history.name)), cwd: '/fixtures/completeness' };
  let state, control, scoped, restriction, lists = 0, enabled = true;
  try {
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-skill').default);
    await ctx.plugin({ inject: ['tools', 'skills'], apply(inner) {
      inner.provide('workingDirectory', { async ensure(caller, signal) {
        assert.equal(caller, agent); signal.throwIfAborted(); return caller.cwd;
      } });
      inner.skills.registerProvider(owner => {
        control = owner;
        return { name: 'fixture', list: async () => {
          lists++;
          if (state.mode === 'failed') throw new Error('fixture discovery failure');
          return { candidates: [{ name: 'research', description: state.description,
            source: 'custom', provider: 'fixture', rank: 0, locator: 'research',
            invocation: { modelInvocable: state.model, userInvocable: true },
          }], complete: state.mode === 'complete' };
        }, get: async () => assert.fail('metadata publication must not read bodies') };
      });
      skillTool.namespace.apply(inner);
      scoped = createScope(inner, agent);
    } });
    for (const [index, action] of history.actions.entries()) {
      const label = `${history.name} action ${index}`;
      switch (action.op) {
        case 'set': state = action; control.invalidate(); break;
        case 'visibility':
          if (action.enabled !== enabled) {
            if (action.enabled) { await restriction(); restriction = undefined; }
            else restriction = scoped.ctx.tools.restrict({ deny: ['skill'] });
            enabled = action.enabled;
          }
          break;
        case 'restore':
          agent.session = Session.create(SessionId(history.name), JSON.parse(JSON.stringify(agent.session.snapshotEvents())));
          break;
        case 'prune': {
          const nodes = [...agent.session.surface.nodes];
          assert.ok(nodes.length > 0, label);
          agent.session.append('user/message', createUserMessage({ content: [{ type: 'text', text: 'Summary' }], source: { kind: 'fixture-summary' } }), {
            surfaceOp: { op: 'replace', startSeq: nodes[0], endSeq: nodes.at(-1) }, sourceEventSeqs: nodes,
          });
          break;
        }
        default: {
          assert.equal(action.op, 'step', label);
          const user = createUserMessage({ content: [{ type: 'text', text: 'hello' }], source: { kind: 'user' } });
          const before = lists;
          const decision = await ctx.waterfall(scopeTarget(agent, agent), 'agent/pre-step', {
            agent, messages: [user], turn: ++steps, step: 1, signal: new AbortController().signal,
          }, async () => ({ kind: 'enter', messages: [user] }));
          assert.equal(decision.kind, 'enter', label);
          if (!enabled) assert.equal(lists, before, label);
          const catalogs = decision.messages.filter(message => message.source.kind === 'skill-catalog');
          assert.equal(catalogs.length, action.expected === null ? 0 : 1, label);
          if (action.expected !== null) {
            assert.deepEqual(catalogs[0].source.entries, action.expected.entries, label);
            assert.equal(catalogs[0].source.update === true, action.expected.update, label);
          }
          for (const message of decision.messages) agent.session.append('user/message', message, { surfaceOp: 'append' });
          agent.session = Session.create(SessionId(history.name), JSON.parse(JSON.stringify(agent.session.snapshotEvents())));
        }
      }
    }
    console.log(`PASS ${history.name}`);
  } finally { await ctx.fiber.dispose(); }
}
console.log(`Actual incomplete catalog comparison: ${fixture.histories.length} histories, ${steps} pre-step decisions`);
