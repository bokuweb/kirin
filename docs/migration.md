# Implementation contract

Kirin is an independent Rust agent, without document, organization, model ID or
hosting assumptions. Domain-specific tools, review artifacts, document snapshots
and UI integrations are extension data or MCP services. Authentication, cloud
infrastructure and browser frontend deployments belong to the integrating host.

## Acceptance ledger

- [x] Typed model/tool loop and bounded execution, retries, finalization and cancellation
- [x] Tool schema validation, explicit policy, scoped approval and mutation read-back
- [x] Crash repair, checkpoint-before-dispatch, immutable revisions and optimistic locking
- [x] Local tool suspension/resume, task plans, structured UI/extension results and events
- [x] Context pruning and pair-preserving compaction with bounded summaries
- [x] MCP stdio and Streamable HTTP, catalog canonicalization and routing
- [x] Agent Skills metadata discovery, explicit activation and bounded references
- [x] Real model HTTP adapter, executable CLI, HTTP runtime and offline end-to-end demo
- [x] Regression/integration tests, stateful properties, CI and usage documentation

## Feature mapping and evidence

The following table connects the harness requirements to their implementations
and regression coverage.

| Behavior / requirement | Rust implementation | Regression evidence |
| --- | --- | --- |
| Model/tool orchestration, retry and budget limits | `kirin-core/src/engine.rs`, `kirin-model` | `core/tests/engine.rs`: transient model/read retries, last allowed turn, tools-free finalization; `model/tests/http.rs`: wire usage and incomplete response rejection |
| Schema checks, cache/read guards and poll exemptions | `kirin-core/src/schema.rs`, `engine.rs` | `core/tests/contracts.rs`: invalid catalog/arguments, canonicalization; `engine.rs`: fresh polls, invalidation on mutation |
| Scoped intent approval, local-tool continuation and mutation verification | Validated `ToolPolicy`, `PendingCall`, `PendingVerification`, `RunInput` and dispatch loop | `core/tests/engine.rs`: wrong intent rejected, original call resumed, local token settles once, failed mutation retains verification |
| Durable save before dispatch, interrupted-call repair, revision replay | `kirin-store` and session lease held by `Engine` | `core/tests/engine.rs`: failed save dispatches nothing, cancellation holds lease; `contracts.rs`: started/unstarted repair; `store/tests/state_machine.rs`: history, corruption, CAS, concurrent writers, live-run exclusion |
| Task state, structured UI and host-neutral event stream | `TaskState`, checkpoint extensions, `EventSink`, built-in control tools | `cli/tests/cli.rs`: full plan/approval/mutation/read-back/UI workflow; `core/tests/engine.rs`: rejected transitions preserve valid original |
| Pair-safe context compaction and reclaim gate | `kirin-core/src/context.rs`, semantic summary fallback | `core/tests/contracts.rs`: compaction property and pruning retention; `engine.rs`: failed summary preserves original request |
| Invocation, host identity and cancellation | `kirin-cli::Runtime`, HTTP routes, MCP `kirin_run` server | `cli/tests/runtime.rs`: authentication, forged scope rejection, disconnected waiter; `cli/tests/cli.rs`: spawned MCP executable |
| Generic MCP tool integration | `kirin-mcp`, official `rmcp` SDK, allowlist and schema/policy validation | `mcp/tests/protocol.rs`: real negotiated stdio-style duplex and Streamable HTTP sessions; executable test uses real stdio; `mcp/tests/reloading.rs`: validated full/differential replacement, independent 96-history HTTP PBT for each mode and controlled lifecycle/recovery interleavings; CLI file observer: independent 48-history file/wire PBT, periodic recovery and nested stdio executable reload |
| MCP resources and instructions | Explicit server routing, fresh bounded pagination, canonical binary plus model projection, literal bounded instructions | `mcp/tests/resources.rs`: resource-only servers, pagination cycles, failed refresh, instructions/atomic attach, server-side cancellation; `model/tests/http.rs` and `core/tests/engine.rs`: model and summary projections |
| Skills | `kirin-skills`, digest-bound progressive activation in core, scoped async providers, managed periodic filesystem observation and explicit optional roots absent at startup | `skills/tests/skills.rs`: metadata, references, symlink/hash checks; `watching.rs`: failure/recovery, root redirection and disposal; `watching_state_machine.rs`: independent filesystem/cache/publication histories; `optional_roots.rs`: independent mixed required/optional publication model and absent-root observation; `cli/tests/cli.rs`: real executable activation after root creation; `core/tests/engine.rs`: lazy activation and changed-package reactivation |
| Validated domain construction | Private domain fields; `try_new`/`TryFrom`; validated `Deserialize`; DTO staging before replacement | `core/tests/invariants.rs`: invalid constructors and JSON, valid round-trip property; two compile-fail doctests reject field access/mutation |

Test paths above abbreviate `crates/kirin-`. The stateful store property uses an
independent list model, 96 generated histories of 1–79 commands, and checks state
after every command against both memory and file implementations. Concurrent writer
interleavings use separate OS threads rather than sequential generated commands.
Mutation batch properties cover 64 generated sequences of 2–12 writes with successful
or failed read-back. Each mutation must be verified before the next call; failed
read-back stops the remainder and preserves the obligation. Regression tests also
cover a later approval pause and provider-safe checkpoint message pairing.

## Integration boundary

Migrate a particular application's tools by publishing them through MCP or implementing
`Toolbox`, with explicit read/mutation policies and domain-specific verification
assertions. Browser local tools use scoped continuation tokens. Structured document
views and review output belong in `extensions`/`present_ui`, not in the core.
Authentication, multi-user routing, AWS/CDK, Cognito, AgentCore, DOCX editing and the
application browser UI remain host integrations. No claim is made that the CLI
can replace those deployments without an adapter. Provider validation uses local HTTP
fixtures; live API credentials and production MCP endpoints were not used.

Configuration and wire DTOs may contain invalid untrusted input; they are not domain
instances. Every public domain struct is created only after validation and has no
mutable field access. Deserialization uses the same constructor. State changes build
a DTO candidate and validate it before replacing a domain value or committing it.

## Design sources

The acceptance ledger above covers the initial implementation contract. It does
not establish full parity with the reference harnesses; [parity.md](parity.md)
tracks the remaining comparison and implementation work.

- [DeepSeek Harness architecture](https://github.com/deepseek-ai/deepseek-harness/blob/master/docs/architecture.md): replaceable model, tool, session and loop components. Rust traits and separate crates provide these boundaries.
- [DeepSeek tool-result pruning](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/compaction/compaction-tool-result-pruner/README.md): prune older successful read results before semantic summarization; keep recent and unresolved calls intact.
- [Hermes micro-compaction](https://github.com/NousResearch/hermes-agent/blob/main/docs/micro-compaction.md): apply a minimum reclaim gate; preserve prompt stability when pruning brings no useful savings.
- [Hermes compression](https://github.com/NousResearch/hermes-agent/blob/main/website/docs/developer-guide/context-compression-and-caching.md): bounded summaries and explicit working state across compaction.
- [Agent Skills](https://agentskills.io/specification): discover metadata first, activate instructions and references on demand.
- [MCP lifecycle](https://modelcontextprotocol.io/specification/2025-06-18/basic/lifecycle): negotiated transports using the official Rust SDK.

No source code from the reference projects is copied. Their architecture informs this implementation.
