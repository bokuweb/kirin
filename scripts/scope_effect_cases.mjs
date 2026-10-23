import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

export async function checkScopeEffects(Context, createScope) {
  const cases = JSON.parse(readFileSync(new URL('../crates/kirin-runtime/tests/fixtures/deepseek_scope_effects.json', import.meta.url), 'utf8'));
  for (const test of cases) {
    const ctx = new Context();
    const root = createScope(ctx, {});
    const child = createScope(root.ctx, {});
    const peer = createScope(ctx, {});
    const scopes = [root, child, peer];
    const events = [], effects = new Map(), calls = new Map();
    const gates = new Map(test.gates.map(name => {
      let release;
      const promise = new Promise(resolve => { release = resolve; });
      return [name, { promise, release }];
    }));
    const deadline = setTimeout(() => { throw new Error(`effect history timed out: ${test.name}`); }, 5000);
    const claim = (name, promise) => {
      const call = { finished: false, promise: undefined };
      call.promise = Promise.resolve(promise).then(() => { call.finished = true; });
      calls.set(name, call);
    };
    try {
      for (const command of test.commands) {
        const { op, id, call, scope } = command;
        switch (op) {
          case 'effect': {
            const effect = scopes[scope].ctx.fiber.effect(async function* () {
              for (const [index, label] of command.labels.entries()) {
                if (index === 1 && command.setup_gate) {
                  events.push(`${id}:setup-wait`);
                  await gates.get(command.setup_gate).promise;
                  events.push(`${id}:setup-ready`);
                }
                yield async () => {
                  events.push(`${id}:${label}:start`);
                  if (index + 1 === command.labels.length && command.cleanup_gate) await gates.get(command.cleanup_gate).promise;
                  events.push(`${id}:${label}:end`);
                };
              }
            });
            effects.set(id, effect);
            break;
          }
          case 'ready': await effects.get(id); break;
          case 'claim_effect': claim(call, effects.get(id)()); break;
          case 'claim_scope': claim(call, scopes[scope].dispose()); break;
          case 'pending':
            await new Promise(resolve => setTimeout(resolve, 20));
            assert.equal(calls.get(call).finished, false, `${test.name}: ${call} must still join cleanup`);
            break;
          case 'wait': await calls.get(call).promise; break;
          case 'release': gates.get(command.gate).release(); break;
          case 'settle': await new Promise(resolve => setTimeout(resolve, 20)); break;
          case 'forget': effects.delete(id); break;
          case 'events': assert.deepEqual(events.filter(e => e.startsWith(`${id}:`)), command.expected, test.name); break;
          default: throw new Error(`unknown fixture command ${op}`);
        }
      }
    } finally {
      for (const gate of gates.values()) gate.release();
      await ctx.fiber.dispose();
      clearTimeout(deadline);
    }
  }
  return cases.length;
}
