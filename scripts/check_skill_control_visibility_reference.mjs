/** Actual scoped ToolRuntime restrictions and durable skill catalog pre-step hooks.
 * AgentService admission and backend storage are outside this runner's boundary.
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
const fixture = JSON.parse(readFileSync(new URL('../crates/kirin-core/tests/fixtures/deepseek_skill_control_visibility.json', import.meta.url), 'utf8'));
assert.equal(fixture.reference_commit, manifest.commit);
let steps = 0;
for (const history of fixture.histories) {
  const ctx = new Context();
  const agents = [0, 1].map(i => ({ session: Session.create(SessionId(`${history.name}-${i}`)), cwd: '/fixtures/visibility' }));
  const scopes = [], restrictions = new Map(), enabled = [true, true];
  let description = 'Research', control, lists = 0;
  try {
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-tools').default);
    await ctx.plugin(namespace('@deepseek-ai/dsh-skill').default);
    await ctx.plugin({ inject: ['tools', 'skills'], apply(inner) {
      inner.provide('workingDirectory', { async ensure(agent, signal) {
        assert.ok(agents.includes(agent)); signal.throwIfAborted(); return agent.cwd;
      } });
      inner.skills.registerProvider(value => {
        control = value;
        return { name: 'fixture',
          list: async () => { lists++; return { candidates: [{
            name: 'research', description, source: 'custom', provider: 'fixture', rank: 0,
            locator: 'research', invocation: { modelInvocable: true, userInvocable: true },
          }], complete: true }; },
          get: async () => assert.fail('catalog must never load bodies'),
        };
      });
      skillTool.namespace.apply(inner);
      scopes.push(...agents.map(agent => createScope(inner, agent)));
    } });
    const ownedDefinition = ctx.tools.get('skill', agents[0]);
    assert.ok(ownedDefinition, 'actual skill plugin registered its definition');
    for (const [index, action] of history.actions.entries()) {
      const label = `${history.name} action ${index}`;
      const agent = agents[action.scope];
      if (action.op === 'visibility') {
        if (action.enabled !== enabled[action.scope]) {
          if (action.enabled) { await restrictions.get(action.scope)(); restrictions.delete(action.scope); }
          else restrictions.set(action.scope, scopes[action.scope].ctx.tools.restrict({ deny: ['skill'] }));
          enabled[action.scope] = action.enabled;
        }
        assert.equal(ctx.tools.get('skill', agent), action.enabled ? ownedDefinition : undefined, label);
      } else if (action.op === 'set') {
        description = action.description; control.invalidate();
      } else if (action.op === 'restore') {
        agent.session = Session.create(SessionId(`${history.name}-${action.scope}`), JSON.parse(JSON.stringify(agent.session.snapshotEvents())));
      } else if (action.op === 'prune') {
        const nodes = [...agent.session.surface.nodes];
        assert.ok(nodes.length > 0, label);
        agent.session.append('user/message', createUserMessage({ content: [{ type: 'text', text: 'Summary' }], source: { kind: 'fixture-summary' } }), {
          surfaceOp: { op: 'replace', startSeq: nodes[0], endSeq: nodes.at(-1) }, sourceEventSeqs: nodes,
        });
      } else {
        assert.equal(action.op, 'step', label);
        const user = createUserMessage({ content: [{ type: 'text', text: 'hello' }], source: { kind: 'user' } });
        const before = lists;
        const decision = await ctx.waterfall(scopeTarget(agent, agent), 'agent/pre-step', {
          agent, messages: [user], turn: ++steps, step: 1, signal: new AbortController().signal,
        }, async () => ({ kind: 'enter', messages: [user] }));
        assert.equal(decision.kind, 'enter', label);
        if (!enabled[action.scope]) assert.equal(lists, before, `hidden loader must not query providers: ${label}`);
        const catalogs = decision.messages.filter(message => message.source.kind === 'skill-catalog');
        assert.equal(catalogs.length, action.expected === null ? 0 : 1, label);
        if (action.expected !== null) {
          assert.deepEqual(catalogs[0].source.entries, action.expected.entries, label);
          assert.equal(catalogs[0].source.update === true, action.expected.update, label);
        }
        for (const message of decision.messages) agent.session.append('user/message', message, { surfaceOp: 'append' });
        agent.session = Session.create(SessionId(`${history.name}-${action.scope}`), JSON.parse(JSON.stringify(agent.session.snapshotEvents())));
      }
    }
    // A same-name scoped shadow is not the plugin-owned loader. Catalog identity
    // must fail closed even though name lookup still returns a definition.
    const shadow = { ...ownedDefinition, description: 'A distinct host definition' };
    const disposeShadow = scopes[0].ctx.tools.register(shadow);
    const before = lists, agent = agents[0];
    assert.equal(ctx.tools.get('skill', agent), shadow);
    const decision = await ctx.waterfall(scopeTarget(agent, agent), 'agent/pre-step', {
      agent, messages: [], turn: ++steps, step: 1, signal: new AbortController().signal,
    }, async () => ({ kind: 'enter', messages: [] }));
    assert.equal(decision.kind, 'enter');
    assert.equal(lists, before, 'a foreign same-name shadow must not query providers');
    for (const message of decision.messages.filter(message => message.source.kind === 'skill-catalog')) {
      assert.deepEqual(message.source.entries, [], 'shadow must never publish the real loader catalog');
    }
    await disposeShadow();
    console.log(`PASS ${history.name}`);
  } finally { await ctx.fiber.dispose(); }
}
console.log(`Actual scoped skill visibility: ${fixture.histories.length} histories, ${steps - fixture.histories.length} shared pre-step decisions, ${fixture.histories.length} identity-shadow probes`);
