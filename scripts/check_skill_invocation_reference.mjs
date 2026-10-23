/**
 * Model-origin policy histories through the actual pinned skill tool,
 * ToolRuntime, SkillRegistry and Cordis scopes. Only provider I/O and the
 * working-directory adapter are fixtures; no service method is replaced.
 *
 * node --experimental-vm-modules scripts/check_skill_invocation_reference.mjs \
 *   UPSTREAM_ROOT /absolute/path/to/typescript/lib/typescript.js
 * Fetch the source/data manifest at its recorded commit, preserving paths.
 * This exercises tool execution, not the AgentService/session step lifecycle.
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { loadSkillInvocationRuntime } from './pinned_skill_invocation_runtime.mjs';

assert.equal(process.argv.length, 4, 'pass upstream source root and TypeScript compiler path');
const { default: ts } = await import(pathToFileURL(resolve(process.argv[3])).href);
const { skillTool, namespace } = await loadSkillInvocationRuntime(resolve(process.argv[2]), ts);
const { Context } = namespace('@deepseek-ai/cordis');
const { createScope, bindScopeParent } = namespace('@deepseek-ai/dsh-scope');
const tools = namespace('@deepseek-ai/dsh-tools');
const skills = namespace('@deepseek-ai/dsh-skill');
const cases = JSON.parse(readFileSync(new URL('../crates/kirin-skills/tests/fixtures/deepseek_skill_invocation.json', import.meta.url), 'utf8'));
let loads = 0;
for (const test of cases) {
  const ctx = new Context();
  const keys = Array.from({ length: 4 }, () => ({}));
  const scopes = [], registrations = new Map(), bindings = new Map(), trace = [];
  try {
    await ctx.plugin(namespace('@deepseek-ai/dsh-system-prompt').default);
    await ctx.plugin(tools.default);
    await ctx.plugin(skills.default, { collectCacheMaxEntries: 2 });
    await ctx.plugin({ inject: ['tools', 'skills'], apply(inner) {
      // The host supplies cwd; the actual plugin registers its tool and both
      // pre-step listeners. These histories call the registered tool only.
      inner.provide('workingDirectory', { async ensure(agent, signal) {
        signal.throwIfAborted();
        assert.ok(keys.includes(agent), 'the caller scope reaches cwd lookup');
        return agent.cwd;
      } });
      skillTool.namespace.apply(inner);
      scopes.push({ ctx: inner }, ...keys.slice(1).map(key => createScope(inner, key)));
    } });
    assert.equal(scopes.length, 4, 'the real dependency-injected tool plugin mounted');
    for (const [step, command] of test.commands.entries()) {
      const label = `${test.name}, step ${step}: ${JSON.stringify(command)}`;
      switch (command.op) {
        case 'register': {
          const state = { ...command };
          const definition = (options, loaded = false) => ({
            name: 'research', description: state.id + (state.by_cwd ? `:${options.cwd}` : ''),
            source: 'custom', provider: state.id,
            invocation: { modelInvocable: loaded ? state.loadedModel ?? state.model : state.model,
              userInvocable: loaded ? state.loadedUser ?? state.user : state.user },
            content: state.id + (state.by_cwd ? `:${options.cwd}` : ''),
          });
          let control;
          const dispose = scopes[command.scope].ctx.skills.registerProvider(value => {
            control = value;
            return { name: state.id,
              list: async options => ({ candidates: [{ ...definition(options), rank: 0, locator: options.cwd }], complete: true }),
              get: async (candidate, options) => {
                assert.equal(candidate.locator, options.cwd, label);
                assert.ok(options.signal instanceof AbortSignal, label);
                trace.push([state.id, keys.indexOf(options.scope), options.cwd]);
                return definition(options, true);
              },
            };
          });
          registrations.set(command.id, { state, control, dispose });
          break;
        }
        case 'body_policy': {
          const { state } = registrations.get(command.id);
          state.loadedModel = command.model; state.loadedUser = command.user;
          break;
        }
        case 'update': {
          const { state, control } = registrations.get(command.id);
          state.model = command.model; state.user = command.user;
          delete state.loadedModel; delete state.loadedUser;
          control.invalidate(); break;
        }
        case 'dispose': await registrations.get(command.id).dispose(); break;
        case 'dispose_scope': await scopes[command.scope].dispose(); break;
        case 'bind': bindings.set(command.scope, bindScopeParent(keys[command.scope], keys[command.parent])); break;
        case 'rebind': bindings.get(command.scope).rebind(keys[command.parent]); break;
        case 'load': {
          keys[command.scope].cwd = command.cwd;
          const result = await ctx.tools.execute({ callId: `skill-${loads++}`, name: 'skill',
            arguments: { name: command.name }, agent: keys[command.scope], signal: new AbortController().signal });
          assert.equal(result.isError, command.body === null, `${label}: ${JSON.stringify(result)}`);
          if (command.body !== null) {
            assert.equal(result.value.content, command.body, label);
            assert.equal(result.value.name, command.name, label);
          } else {
            assert.equal(result.value, undefined, `rejected bodies must not escape: ${label}`);
          }
          assert.deepEqual(trace, command.loads, `provider body-access trace: ${label}`);
          break;
        }
        default: assert.fail(`unknown operation: ${command.op}`);
      }
    }
  } finally {
    await ctx.fiber.dispose();
  }
  console.log(`PASS ${test.name}`);
}
console.log(`Actual pinned skill tool: ${cases.length} histories, ${loads} loads`);
