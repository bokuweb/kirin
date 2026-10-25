# kirin-tool-sdk

Pure TypeScript SDK projection from checked `kirin_core::ToolSpec` values.
The reference SDK prompt text and fixtures derive from DeepSeek-Harness under
the [MIT license](LICENSE.deepseek).
`TypeScriptSdk::try_new(definitions, ProgramFormat::{FunctionBody, Repl})`
canonicalizes each visible definition, rejects duplicate names, sorts by tool
name and excludes `run_code`. Private immutable fields preserve the captured
contracts. Visible catalogs can omit a mutation's verification tool; this
projection does not change the host's separate execution/verification policy.
`definitions()` exposes captured contracts for checked live dispatch.

The generated `tools` declaration includes input and canonical output types,
`ToolCallError`, usage instructions and a schema-compatible `bash` example.
Object/array/scalar, scalar enum/const, `oneOf` and unconstrained JSON schemas
follow the pinned reference subset. Unsupported or misplaced constraints degrade
the complete type to `unknown`, including nested unsupported schemas. Missing
legacy output schemas also yield `unknown`. These are advisory TypeScript types;
runtime validation remains required, including exact-one `oneOf` validation.

Schema rendering and annotation inspection use explicit work stacks. Comments
collapse ECMAScript whitespace and escape comment closers; exotic property names
are quoted. Properties follow Kirin's canonical JSON key order with ECMAScript
array-index ordering. Reference byte comparisons use that same canonical wire
order; the upstream renderer otherwise preserves property insertion order.
Finite f64 literals use ECMAScript number formatting through
[`ryu-js`](https://github.com/boa-dev/ryu-js). Negative zero anywhere in scalar
constraints or annotations, and serde integer values outside ±(2^53−1), degrade
the projection rather than publish a rounded contract. The latter is a
conservative Rust boundary, beyond the upstream JavaScript value domain.

`ScopedToolbox::try_typescript_sdk` in `kirin-runtime` captures current visibility
from one registry snapshot. Register/dispose/restrict operations change future
captures. Old SDK values remain immutable and never bypass live checks. Hosts
must bind each call through the checked scoped pipeline and honor the generated
instructions' cancellation, scheduling, output and failure semantics.
This crate installs no evaluator, sandbox, Python bindings, model prompt mode or
authorization. Do not inject its instructions without a compatible evaluator.

## Verification

`cargo test -p kirin-tool-sdk` compares 33 raw schema cases and four full SDK
prompts with checked-in outputs from DeepSeek-Harness commit
`687f282e8625c6b8d11ff58211a90524be2e4317`. The fixtures also cover malformed
schemas, nested outputs, comment/identifier handling, numeric formatting and
negative zero. Normal Cargo tests require neither Node nor a reference checkout.

Recheck against the actual hash-verified source graph and TypeScript 6.0.3:

```sh
node --experimental-vm-modules scripts/check_tool_sdk_reference.mjs /path/to/upstream /path/to/typescript/lib/typescript.js
```

This invokes the real renderer, compares exact outputs and strictly type-checks
generated declarations, including `@ts-expect-error` assertions for invalid
arguments and output assignments. `--write` explicitly refreshes expected output;
normal verification never rewrites fixtures. Negative-zero inputs remain JSON
source strings so refreshing cannot normalize them to zero.

The runtime test `tool_sdk` uses an independent in-memory model for 96 histories
of up to 60 register/dispose/restrict/capture/checked-or-unchecked-dispatch
operations. Every step checks visibility, immutable captures, exact errors and
body call counts, including rejection without effects. This is a sequential
scoped-registry test, not a persistence or concurrency proof.
