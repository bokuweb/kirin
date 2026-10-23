/**
 * Execute shared publication histories through actual pinned tool-skill listeners,
 * SkillRegistry, Cordis and durable Session append/restore/surface replacement.
 * AgentService and backend storage are outside this runner's boundary.
 * Run with the same arguments/compiler as check_user_skill_gestures_reference.mjs.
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
const { scopeTarget } = namespace('@deepseek-ai/dsh-scope');
const { Session, SessionId } = namespace('@deepseek-ai/dsh-session');
const { createUserMessage } = namespace('@deepseek-ai/dsh-llm');
const skill = namespace('@deepseek-ai/dsh-skill');
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-core/tests/fixtures/deepseek_skill_catalog.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit, 'fixture and executed reference must use the same commit');
let steps = 0;
for (const test of fixture.histories) {
  const ctx = new Context();
  const agent = { session: Session.create(SessionId(test.name)), cwd: '/fixtures/catalog' };
  let definitions = [];
  let control;
  try {
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
    await ctx.plugin(skill.default);
    await ctx.plugin({ inject: ['tools', 'skills'], apply(inner) {
      inner.provide('workingDirectory', { async ensure(caller, signal) {
        assert.equal(caller, agent); signal.throwIfAborted(); return caller.cwd;
      } });
      inner.skills.registerProvider(owner => {
        control = owner;
        return { name: 'fixture',
          list: async () => ({ candidates: definitions.map(info => ({ ...info, rank: 0, locator: info.name })), complete: true }),
          get: async () => { assert.fail('catalog publication must never read bodies'); },
        };
      });
      skillTool.namespace.apply(inner);
    } });
    for (const [index, action] of test.actions.entries()) {
      const label = `${test.name} action ${index}`;
      if (action.op === 'set') {
        definitions = action.skills.map(info => ({ ...info, source: 'custom', provider: 'fixture',
          invocation: { modelInvocable: info.model, userInvocable: true }, content: `BODY_${info.version ?? 0}`,
        }));
        control.invalidate();
      } else if (action.op === 'resume') {
        const events = JSON.parse(JSON.stringify(agent.session.snapshotEvents()));
        agent.session = Session.create(SessionId(test.name), events);
      } else if (action.op === 'compact') {
        const nodes = [...agent.session.surface.nodes];
        assert.ok(nodes.length > 0, label);
        agent.session.append('user/message', createUserMessage({
          content: [{ type: 'text', text: 'Summary data' }], source: { kind: 'fixture-summary' },
        }), { surfaceOp: { op: 'replace', startSeq: nodes[0], endSeq: nodes.at(-1) }, sourceEventSeqs: nodes });
      } else {
        assert.equal(action.op, 'step', label);
        const user = createUserMessage({ content: [{ type: 'text', text: 'hello' }], source: { kind: 'user' } });
        const payload = { agent, messages: [user], turn: ++steps, step: 1, signal: new AbortController().signal };
        const decision = await ctx.waterfall(scopeTarget(agent, agent), 'agent/pre-step', payload,
          async () => ({ kind: 'enter', messages: [user] }));
        assert.equal(decision.kind, 'enter', label);
        const catalogs = decision.messages.filter(message => message.source.kind === 'skill-catalog');
        assert.equal(catalogs.length, action.expected === null ? 0 : 1, label);
        if (action.expected !== null) {
          assert.deepEqual(catalogs[0].source.entries, action.expected.entries, label);
          assert.equal(catalogs[0].source.update === true, action.expected.update, label);
          const text = catalogs[0].content[0].text;
          for (const entry of action.expected.entries) {
            assert.ok(text.includes(`- \`${entry.name}\`: ${skill.escapeText(entry.description)}`), label);
          }
        }
        for (const message of decision.messages) {
          agent.session.append('user/message', message, { surfaceOp: 'append' });
        }
        // Every subsequent step reads a real JSON-restored durable event log.
        const events = JSON.parse(JSON.stringify(agent.session.snapshotEvents()));
        agent.session = Session.create(SessionId(test.name), events);
      }
    }
    console.log(`PASS ${test.name}`);
  } finally {
    await ctx.fiber.dispose();
  }
}
console.log(`Actual pinned durable skill catalogs: ${fixture.histories.length} histories, ${steps} pre-step decisions`);
