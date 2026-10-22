# Harness comparison ledger

This ledger tracks behavioral comparison, not a claim of complete parity. A passing
test for one adapter does not establish parity for the whole harness. Open and
unverified rows remain work toward the active goal; adapter boundaries do not make
missing behavior complete.

Reference snapshots inspected:

- [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness/tree/687f282e8625c6b8d11ff58211a90524be2e4317), commit `687f282e8625c6b8d11ff58211a90524be2e4317`.
- [Hermes Agent](https://github.com/NousResearch/hermes-agent/tree/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734), commit `dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`.

Reference behavior comes from upstream documentation and source inspection. No
reference implementation was executed against a shared conformance suite yet.
The inventory below is incomplete until the remaining subsystem review is done.

| Area | Current evidence | Remaining acceptance work |
| --- | --- | --- |
| MCP tools and transports | Official SDK; negotiated duplex/stdio and HTTP tests; explicit tool allowlist and schema/policy validation | Catalog notifications, reconnect/reload, current-schema dispatch and removed-tool behavior; reconnection must never replay a mutation |
| MCP resource access | Three shared tools, explicit configured server, no eager reads; text/binary canonical results; attributed model projection | Shared cross-implementation scenarios; resource and template pagination boundary coverage; transport disconnect scenarios |
| MCP pagination and freshness | Omitted cursor collects pages; explicit cursor returns one page unchanged; cycle detection, 64-page/2048-item/2 MB limits; raw SDK requests avoid stale fallback; wire regression for failed refresh | Generated pagination histories, server list-change and reconnect coverage |
| MCP instructions | Literal, server-labeled guidance; 32,768-byte per-server limit including label, aggregate limit; atomic attach and engine constructor validation | Reload and multi-scope instruction visibility conformance |
| MCP lifecycle and cancellation | In-flight resource cancellation reaches server; existing execution timeout and cancellation guards | Recovery policy, notifications and interactive protocol outcomes; no blanket claim of support for every MCP extension |
| Skills discovery/loading | Local `SKILL.md`, validated metadata, lazy activation/references, digest staleness checks and symlink/traversal rejection; scoped providers with nearest-layer/rank/registration/local-order precedence; metadata-only discovery; partial observations and last-complete view semantics | Shared conformance, cwd-aware async provider lookups and completed collection caching |
| Skill invocation policy | Four model/user combinations, strict reference boolean grammar, filtered catalogs, origin-checked loading before body access, persisted origins and revocation tests | Shared cross-implementation conformance; human command surfaces; scoped provider ownership has validation and deterministic interleaving coverage |
| Skill reload | Atomic versioned snapshots; invocation/step refresh, explicit reload, addition/edit/removal and last-good failure tests; independent 96-history PBT; references bound to activation digest across reloads; explicit deactivation permits renewed model-only activation; registration-scoped invalidation/disposal, unfiltered revision events, bounded race retries and independent 96-history layered-provider PBT | Filesystem watchers, richer provider diagnostics and cancellation; flat files and default discovery roots; current-body loading semantics differ because active package hashes require reactivation |
| Skill invocation and portability | Paths and references are scoped to the package | Human `/name` invocation, portable path substitutions, arguments and helper script execution through approved adapters |
| Skill distribution | Host supplies local roots; embedded skills and arbitrary provider/source registration APIs | Shipped remote provider adapters, installation/update/removal, provenance and trust controls; Hermes installation mechanisms still need a detailed comparison |
| Models | Chat Completions text/function adapter and local HTTP wire tests | Streaming events, rich content, additional provider protocols, token accounting and cancellation conformance |
| Tool pipeline | Validated schemas/policy, approval binding, checkpoint-before-dispatch, fresh mutation verification, retries and budgets | Dynamic registration/disposal, hooks/middleware, result spill and rich result handling compared end to end |
| Persistence/session lifecycle | Immutable revisions, CAS, run lease, crash repair, independent stateful property tests and concurrent writers | Query/export/branching and reference session lifecycle scenarios not yet audited |
| Context | Pair-preserving pruning/compaction, reclaim gate, bounded summary fallback; canonical binary excluded from summary prompts | Reference context assembly, provider cache behavior and long-running conformance |
| Host interfaces | CLI, authenticated HTTP runtime, MCP server and disconnect-safe ownership tests | Streaming SDK/event APIs, ACP, interactive terminal and connection lifecycle comparison |
| Planning and sustained execution | Durable task state, tool budgets, suspension/resume | Goals, jobs, schedules, workflow and subagent lifecycles still need specification and implementation comparison |
| Extension composition | Model/tool/store/skills/events are Rust adapters in separate crates | Layered profiles, dynamic plugin lifecycle, scoped registries, configuration reload and credentials integration |
| Platform tool adapters | MCP exposes integration boundary | Filesystem, shell, sandbox, terminal, browser/computer, web, SSH and LSP behavior not yet audited; document-specific adapters must stay outside the core |
| Memory and observability | Checkpoint state and event sink | Memory providers, telemetry, observer hooks and debugging/export surfaces not yet audited |

The next implementation focus is MCP dynamic catalogs and recovery, alongside
async/cwd-aware skill lookup and discovery caching. Broader subsystem comparison remains open.

## Behavioral references

- [MCP resources](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-resources/README.md): explicit scoped access, pagination, canonical binary and model projection.
- [MCP client](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-client/README.md): instructions, transport and lifecycle.
- [Skill registry](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/skill/skill/README.md): provider resolution, invocation policy, staleness and invalidation.
- [Filesystem skills](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/skill/skill-filesystem/README.md): invocation boolean grammar, discovery forms, roots and refresh lifecycle.
- [Harness architecture](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/docs/architecture.md): composition and subsystem inventory.
- [Hermes skills](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/website/docs/developer-guide/creating-skills.md): package portability and skill lifecycle.
