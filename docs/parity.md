# Harness comparison ledger

This ledger tracks behavioral comparison, not a claim of complete parity. A passing
test for one adapter does not establish parity for the whole harness. Open and
unverified rows remain work toward the active goal; adapter boundaries do not make
missing behavior complete.

Reference snapshots inspected:

- [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness/tree/687f282e8625c6b8d11ff58211a90524be2e4317), commit `687f282e8625c6b8d11ff58211a90524be2e4317`.
- [Hermes Agent](https://github.com/NousResearch/hermes-agent/tree/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734), commit `dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`.

Reference behavior comes from upstream documentation and source inspection. Eight
template fixtures, fourteen command fixtures and sixteen inline parser fixtures have also been executed against
pinned Hermes pure functions and Kirin. This limited comparison does not establish
harness conformance. Eight tool-generation scenarios (fourteen transitions) now
also run against the pinned DeepSeek `syncTools` function and Kirin. The reference
function uses a controlled client and registry; this does not execute the upstream
MCP SDK, transport, schema admission or tool calls. A separate eight-case legacy
stdio comparison executes the actual pinned MCP client SDK 2.2.0 against the same
raw wire server as Kirin, including `syncTools` for tool calls and direct SDK
resource operations. It checks deadline/abort cancellation IDs, request counts and
connection reuse; it does not cover HTTP or the upstream scoped resource service.
Eleven headless bounds fixtures
also run against the pinned DeepSeek
`boundJsonLine` helper and Kirin. This covers JSON value semantics and byte limits,
not executable host/session conformance. Seven Messages history fixtures now also
run against the pinned serializer and replay validator, with the scope described
below. Twenty-five Messages stream fixtures also execute the pinned translator,
replay validator and shared assembler, comparing settled blocks, signatures, usage
buckets and terminal error categories. Shared reference execution evidence is
limited to the cases identified in this ledger.
The inventory below is incomplete until the remaining subsystem review is done.

| Area | Current evidence | Remaining acceptance work |
| --- | --- | --- |
| MCP tools and transports | Official SDK; negotiated duplex/stdio and HTTP tests; explicit allowlist; fresh atomic tool generations, automatic list-change notifications for connected clients and explicit refresh for attached clients; current canonical definition checked atomically with route selection; removed/stale definitions never dispatch; validated stable normalized identities, exact wire names and collision rejection; automatic bounded recovery with no mutation replay; validated per-server recovery overrides in library and CLI; explicit validated whole-configuration replacement with atomic publication, failure preservation and independent 96-history HTTP PBT; per-server differential updates with an additional independent 96-history HTTP PBT; opt-in CLI polling with independent 48-history file/wire PBT and nested stdio executable test; per-server required/optional/background startup with independent 64-history HTTP PBT and initial-crash stdio recovery; 32 shared legacy stdio/Streamable HTTP deadline/cancellation wire scenarios against the pinned SDK; ten shared legacy/modern stdio recovery histories, 24 shared HTTP startup recovery histories, 64 established HTTP failure histories, 192 SSE response resumption/cancellation/concurrent histories, including bounded POST/GET field decoding, GET rejection/exhaustion, server retry timing, backoff cancellation/disposal, session fallback, RPC errors, cursorless resumed streams, ignored-event IDs and shared retry preferences across completed responses, twenty-six standalone notification reconnect/exhaustion/result/error histories and nine shared disposable stdio and thirty shared HTTP negotiation scenarios through the actual pinned DeepSeek supervisor and SDK; admitted per-server protocol selection in library and CLI with watched reload and a native HTTP negotiation matrix | Further resumed-stream control/error, concurrent retry preference updates and additional notification error/disconnect interleavings; further terminal stream/control interleavings |
| MCP resource access | Three shared tools, explicit configured server, no eager reads; text/binary canonical results; attributed model projection; exact resource/template page and aggregate item boundaries; interrupted HTTP pagination fails without replay across sessions; 24 shared legacy stdio/Streamable HTTP resource deadline/cancellation scenarios against the actual pinned SDK; host-bound global/ancestor/child resource providers with sibling isolation, exact-registration disposal, cache epochs and accepted-request retention; independent 64-history scoped registry PBT; ten shared resource mapping/projection fixtures; exclusive host parent-binding capability, atomic cycle rejection and live descendant inheritance with independent 96-history graph PBT and three shared upstream parent/merge histories; seven shared histories through actual hash-pinned Cordis, ToolRuntime, SystemPrompt, McpResourceRuntime and server-context registration, including real scope disposal and an accepted read during reparenting; shared skills/resource topology with three actual runtime histories and independent 64-history joint PBT; canonical resource JSON through the real Python bridge, negotiated duplex pagination and Engine/MemoryStore curated history, independent 24-history registration/Python PBT | Shared pagination timing, remaining read/disconnect interleavings and upstream agent/programmatic-tool runtime comparison |
| MCP pagination and freshness | Resource pagination and raw fresh tool discovery; cycle detection, 64-page/2048-item/2 MB limits, duplicate-name rejection and no SDK cached fallback; independent two-server generation PBT and retained regression seed; independent resource/template pagination graph PBT; independent 96-history tool graph/publication PBT with exact request and execution traces; inclusive page/item/UTF-8 cursor/aggregate byte boundaries; malformed pages and dropped second-page refreshes never publish a partial generation; failed recovery discovery preserves the last complete snapshot; eight shared tool-generation scenarios executed against pinned DeepSeek `syncTools`; 36 shared resource/template pagination scenarios over stdio/JSON HTTP/SSE HTTP against the actual SDK, including first-page metadata and repeated failures; 48 shared tool-pagination histories through actual `syncTools` and SDK over all three transports with legacy/modern negotiation, repeated refresh, cache bypass and last-complete catalog/call retention | Shared pagination timing and notification/disconnect interleavings |
| MCP instructions | Literal, server-labeled guidance; 32,768-byte per-server limit including label, aggregate limit; atomic attach, constructor/step validation and per-step guidance refresh; whole-configuration replacement publishes new guidance and removes retired guidance; 190 byte-exact actual-runtime MCP prompt snapshots across seven histories, per-server body visibility, literal text and UTF-16 server-name/body ordering; 66 shared exact-body cases cover ECMAScript trailing whitespace, attribution and UTF-8 admission boundaries before tool discovery; all 306 shared HTTP histories check scoped instruction publication, withdrawal, descendant inheritance, parent/sibling isolation and registration disposal through actual prompt assembly | Placement among non-MCP prompt sections; concurrent ancestry/recovery interleavings within scoped prompt assembly |
| MCP lifecycle and cancellation | In-flight resource cancellation reaches server; tool-list notifications refresh in a serialized queue; controlled concurrent refresh and closing-with-inflight-refresh tests; bounded retry budget, stability reset, terminal withdrawal and disposal during backoff/handshake/discovery; unconfirmed close stops recovery; reload cancellation/drop cannot publish late, queued replacements serialize, accepted tool/resource requests retain their original hub after replacement/close; 32 shared legacy stdio/Streamable HTTP deadline/cancellation cases check exact requests, cancellation IDs, subsequent results and connection/session reuse; ten actual upstream supervisor/SDK stdio recovery histories, 24 HTTP startup recovery histories, 64 established HTTP failure histories, 192 SSE response histories and twenty-six standalone notification histories check discovery barriers, outage bounds, exact resume cursors, response correlation and disposal; stdio also checks process exclusion | Interactive protocol outcomes and broader shared conformance; no blanket claim of support for every MCP extension |
| Skills discovery/loading | Local `SKILL.md` bundles and direct `.md` files, validated metadata, lazy activation/references, digest staleness checks and symlink/traversal rejection; scoped providers with nearest-layer/rank/registration/local-order precedence; metadata-only discovery; partial observations and last-complete view semantics; bounded structured provider diagnostics with exact registration identity and failure categories, host sink and CLI stderr reporting; optional bounded LRU cache of complete layer/cwd/revision catalogs; validated cwd-aware async providers; mixed sync/async adapter support and engine integration; exclusive parent rebinding with independent 96-history graph PBT and seven shared histories against actual hash-pinned Cordis/SkillRegistry; common MCP/skills ancestry and publication epochs, three joint actual runtime histories and controlled in-flight reparenting | Broader shared discovery/loading conformance |
| Skill distribution | Checked local packages and explicit digest approval; GitHub immutable acquisition, refs, update checks, retry policy, multi-tap search, bundled taps and optional SQLite discovery cache; well-known HTTP and direct Markdown URL acquisition with checked paths, public-address pinning, bounded redirects/deadlines and shared reference fixtures; checked raw URL drafts and offline naming with independent persisted history PBT; checked LobeHub search/inspect/conversion with shared reference fixtures and persisted history PBT; checked browse.sh catalog/detail acquisition with exact single-file content, shared reference fixtures and persisted origin-change histories; bounded unified discovery across four CLI adapters with pinned routing/merge fixtures | Central-index network/cache adapter, further registries, authenticated publishers, automatic installation/update policy, interactive naming prompts and broader installation conformance |
| Skill invocation policy | Four model/user combinations, strict reference boolean grammar, filtered catalogs, origin-checked loading before body access, persisted origins and revocation tests; four shared actual skill-tool histories with 31 model-origin loads, exact body-access traces, scoped winners, cwd isolation and loaded-policy revocation; explicit user commands through CLI, HTTP and MCP with rejection atomicity and independent 48-history filesystem-backed PBT; durable catalog publication with seven actual Session histories and independent 64-history filesystem PBT; host control visibility with three shared scoped histories, actual Rust Runtime admission and independent persisted history PBT; incomplete metadata publication with three actual Session histories, 18 pre-step decisions and independent 64-case FileStore PBT; validated partial-candidate loading with a shared 20-action actual registry/tool history, Engine/FileStore integration and independent 64-case persisted history PBT | Interactive terminal conformance; broader agent/session integration |
| Skill reload | Atomic versioned snapshots; invocation/step refresh, explicit reload, addition/edit/removal and last-good failure tests; independent 96-history PBT; references bound to activation digest across reloads; explicit deactivation permits renewed model-only activation; registration-scoped invalidation/disposal, unfiltered revision events, bounded race retries and independent 96-history layered-provider PBT; async cancellation and registration disposal interrupt pending lookups; engine skill waits honor work/finalization deadlines; independent 128-history async cwd/cache/publication PBT and controlled interleavings; managed periodic filesystem observation with last-good failure/recovery and exact-registration disposal; independent 96-history filesystem/watch/cache PBT; initially absent optional roots in library/CLI, with independent 96-history mixed-root PBT and real executable activation tests; opt-in native notifications with bounded bindings, periodic reconciliation, directory rebinding and independent 24-history real-filesystem PBT; CLI `--watch-skills` with uncached invocation/step validation and managed disposal; flat Markdown discovery with shared root references, locator rebinding and independent 96-history mixed-format PBT; ranked default discovery in library/CLI, independent 96-history six-source PBT and real executable precedence/isolation tests; automatic cwd-aware local filesystem provider with bounded project LRU, registration-owned observation, independent 96-history remount PBT and controlled cancellation/concurrency tests | Shared upstream watcher fixtures and non-macOS execution; current-body loading semantics differ because active package hashes require reactivation |
| Skill invocation and portability | Paths and references are scoped to the package; opt-in direct prompt gestures with seventeen actual pre-step shared cases and independent 64-history filesystem PBT; validated stacked commands (five slots), Unicode display-name/case/underscore aliases, persisted user origins, independent filesystem history PBT, fourteen shared command fixtures and eighteen shared display-name fixtures; executable CLI/MCP tests; single-pass directory/session substitutions with Hermes aliases, token-stream PBT and eight shared reference fixtures; session/resume, model activation and budget finalization coverage; opt-in Unix inline-shell adapter with trusted roots, bounded I/O and process-group cleanup, shared parser fixtures and independent two-session history PBT | Plugin command namespaces and broader Unicode-version conformance; installation provenance gate, Windows helpers and broader preprocessing conformance |
| Skill distribution | Ranked discovery; embedded/provider APIs; offline directory packaging, commit-pinned GitHub acquisition and immediate-directory catalog/search, configured or bundled 24-tap discovery with additional taps, per-search immutable tree reuse and optional checked SQLite discovery caching with shared pinned TTL fixtures and independent persisted-history PBT, provider routing, identifier deduplication and pinned sidecar/bucket labels with nine shared actual Hermes search cases and independent 64-history HTTP PBT; explicit branch/tag/default resolution, blob checks, bounded retries and shared rate-limit cooldowns, digest-approved install/update/removal, recorded origin/revision, immutable versions and process-locked revision CAS; bounded static scanner with 134 Hermes rules, 182 shared scans and 24 shared policy combinations; CLI scan/admission; read-only provenance-bound GitHub update checks with 12 shared Hermes decision cases and independent persisted history PBT | Central-index network/cache adapter, further registry protocols, publisher authentication, scheduled update checks/installation, version garbage collection and shared upstream installation conformance |
| Models | Chat Completions and Messages text/tool adapters; bounded SSE and attempt lifecycle events; ordered signed/opaque native replay with projection validation; cross-model/protocol semantic projection without consuming durable metadata; real HTTP/FileStore restart, model-switch and executable authentication tests; seven shared Messages history fixtures checked against the pinned serializer/replay validator; twenty-five shared stream fixtures against the pinned translator/replay/assembler plus real HTTP adapter; explicit max-token partial output without tool dispatch; reasoning-only completion with empty answer text; independent 96-history route-switch/reopen PBT, 64-history retry/cancel/resume PBT and 128-case framing PBT per protocol | Broader Chat/Messages streaming conformance, other provider replay formats, rich content, system/tool-history updates, durable timed records and broader token accounting |
| Tool pipeline | Validated schemas/policy, approval binding, checkpoint-before-dispatch, fresh mutation verification, retries and budgets; current catalog/guidance on each step, read-cache invalidation on change and stale-definition dispatch guard; regression covers a change after the started checkpoint without a phantom verification obligation; owned scoped native tool registration, inherited restriction intersections and exact disposal, three shared actual ToolRuntime histories with 18 ordered catalogs and 54 dispatch probes, independent 64-case stateful PBT, retained in-flight routing and real Engine/FileStore integration; owned monotonic guards and scoped around-dispatch middleware, actual ToolRuntime guard/wrapper histories, generated guard/route/filter/wrapper histories and durable denial/cache/verification coverage; owned asynchronous pre-execute decisions and scoped per-call approval, five shared actual-runtime histories with 25 probes, mixed pre-policy stateful PBT and durable pre-dispatch cancellation coverage; checked native JSON value/schema/render contracts, per-dispatch canonical identity and authored-result normalization, 15 shared actual-runtime cases/16 probes, 64 registration/replay histories and durable output-failure verification; scoped checked post decisions, 14 actual-runtime cases, 64 stateful visibility histories and durable post-failure verification; producer-authored contexts, 11 actual-runtime composition cases, checked FIFO persistence and 32 on-disk histories; body-owned deferred contexts, 18 actual-runtime cases, checked bounded appends, 64 command histories and 32 settlement races; dispatch-owned turn conclusion with 14 actual-runtime cases, eight actual-scheduler batches and 32 persisted command histories; opt-in text spill SDK adapter, full-text private Unix storage, Engine/FileStore reopen, 48 storage histories and 24 actual pinned retention-helper cases; scope-bound paged retrieval, checked CLI configuration, restart/foreign-session executable coverage and 48 mixed retrieval histories; bounded authorized literal artifact search with 48 mixed search histories; owned best-effort startup age retention, independent 48-history filesystem PBT and real CLI lock/disposal coverage; opt-in fixed-density text token budgets, 32 pinned retention/estimate cases, 256 pure retention properties and native/CLI restart coverage; immutable execution identity with captured calling scope/definition, 12 actual-runtime histories across 24 executions, 64 mixed registration/admission histories, concurrent route replacement and durable cache-guard checks; native nested dispatch with root/immediate-parent identity, selected-view admission, fused cancellation, 8 shared reference histories across 16 outer executions, 96 mixed nested histories and durable composite verification | Services, rich context rendering, PTC, image spill, quotas, prior-default-root discovery and rich result handling compared end to end |
| Persistence/session lifecycle | Immutable revisions, CAS, run lease, crash repair, strict task create/adopt with persisted cwd/system-profile identity, seven shared upstream admission fixtures; bounded read-only exact checkpoint queries/JSON export and paged immutable checkpoint history with a pinned upper cut; checked durable scope binding, scoped catalog with immutable creation times, newest/ID ordering, inclusive date filters and composite cursors; 15 shared upstream filter cases, literal-phrase FTS5 search with ranked checkpoint-message hits and corpus-bound cursors, 14 session and 17 within-session shared actual upstream SQL/excerpt cases, independent stateful property tests and concurrent readers/writers; retained exact-generation live observations and a live-preferred metadata corpus with availability filters, immutable overlap checks, bounded scans and MCP wire/PBT coverage | Live search projections, additional immutable headers/parent filters, complete event-log/attachment export, branching and broader reference session lifecycle conformance |
| Context | Pair-preserving pruning/compaction, reclaim gate, bounded summary fallback; canonical binary excluded from summary prompts; older-result pruning retains explicit model projections, presentation metadata and annotated text, with Engine/FileStore reopen regression coverage; independent 32-history Engine/FileStore PBT mixes repeated pruning/compaction, failed summaries, verified mutations and disk reopen; explicit Chat/Messages context-overflow recovery requires durable model-facing byte reduction and retains the latest skill catalog; eight shared pairing histories execute the pinned current-surface cut oracle with 662 cut observations across append/rewrite operations | Reference context assembly, provider cache behavior, shared overflow-recovery fixtures and long-running shared conformance |
| Host interfaces | CLI with flushed JSON Lines, authenticated JSON/SSE HTTP runtime, bounded Rust streaming/event APIs, MCP server; real HTTP authentication/admission/cancel/error tests, SDK history and queue-state PBT, disconnect-safe mutation/read-back ownership; request-scoped MCP progress with real duplex/stdio tests and independent 32-history request PBT; executable CLI live/broken-pipe/SIGINT tests; committed headless projection with bounded records, lossless final and nonzero unfinished exits; independent 32-history PBT for each JSON delivery mode; eleven shared upstream bounds fixtures; strict one-shot task admission with seven shared upstream fixtures, executable process-restart/stdin/rejection tests and independent 48-history FileStore admission PBT | Broader shared adoption and exceptional-error/exit conformance; composed presets and fork/subagent admission; complete MCP fragment delivery, ACP, interactive terminal and shared connection lifecycle comparison |
| Planning and sustained execution | Durable task state, tool budgets, suspension/resume | Goals, jobs, schedules, workflow and subagent lifecycles still need specification and implementation comparison |
| Extension composition | Model/tool/store/skills/events are Rust adapters in separate crates; shared skills/resource topology; bounded host registration owners with exact disposal, drop cleanup and concurrent joins; checked lifetime-owned child scopes with recursive closure, descendant joins and independent 64-history tree PBT; owned async effect setup and reverse sequential cleanup, ancestor joins, rollback, failure aggregation, two shared actual Cordis histories and independent 64-history effect PBT; automatic configured-command cleanup and shared permanent run shutdown, with independent 64-history durable invocation PBT and 64 controlled admission races; typed named and anonymous registries with common topology/epochs and ownership, ordered shadows/accumulation, retained snapshots, exact-layer live cursors, eight actual upstream shared histories and independent 96-history PBT for each registry, plus 64 cursor/drain races; atomic bounded per-session adapter publication and invocation admission, real scoped MCP/skills Engine integration, independent 64-history registration PBT and 64 publication races; bounded unpublished async session preparation with checked final commit, adapter revalidation, isolated scope ownership, rollback and joined disposal, direct scope closure joined with setup/commit/accepted runs, independent 64-history preparation PBT, 64 commit/publication/shutdown races and 64 scope/publication races; durable create/adopt before unpublished setup with lifetime backing leases, committed interrupted-tool repair before adopted setup, FileStore reopen and controlled ownership/I/O cancellation tests, independent 64-history two-host persistence/recovery PBT; caller-selected parent ownership for ordinary/durable preparation, joined physical lease release, sticky cleanup failure and parent replacement histories; serial rollback-paired session/agent lifecycle announcements with joined disposal, invocation barriers, real FileStore ordering and per-instance PBT observations; read-only live agent references and exact parent ownership queries with publication ordering and independent 64-history PBT; checked scope-filtered lifecycle adapter with live routing, ordered snapshots, contained disposal failures and independent 64-history PBT; validated automatic global/exact-session lifecycle composition with unique preparation subjects, cleanup and cross-host/replacement isolation | Complete event-log recovery, a general plugin framework, layered profiles, configuration reload and credentials integration |
| Platform tool adapters | MCP exposes integration boundary | Filesystem, shell, sandbox, terminal, browser/computer, web, SSH and LSP behavior not yet audited; document-specific adapters must stay outside the core |
| Memory and observability | Checkpoint state and event sink | Memory providers, telemetry, observer hooks and debugging/export surfaces not yet audited |

The streaming comparison inspected the pinned DeepSeek
[`llm-streaming` contract](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/docs/subsystems/llm-streaming.md)
and [`llm-deepseek` translator](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/llm/llm-deepseek/src/translate.ts).
Kirin follows their separation between tentative fragments and settled responses,
including retryable empty output and terminal cancellation. Both Chat Completions
and Messages have local JSON/SSE wire tests. Twenty-five shared Messages event streams
now additionally execute the pinned translator as described below; broader streaming
conformance remains unverified. Chat Completions `reasoning_content` settles into validated
`ModelReasoning`, following DeepSeek's
[thinking/tool replay specification](https://api-docs.deepseek.com/guides/thinking_mode/).
Messages additionally retains ordered text/thinking/tool-use blocks, signatures
and opaque redacted thinking in `AssistantReplay`. Its checked construction and
request/checkpoint validation require the replay's semantic projection to match
assistant text, reasoning and ordered calls. On cross-model or foreign-format
projection, the adapter preserves semantic blocks and omits signatures and opaque
redacted thinking. Chat Completions projects the validated semantic fields and
does not transmit private replay. Neither projection mutates durable metadata;
returning to the original Messages model restores its native blocks. This follows
the reference's portable semantic content policy. Kirin still rejects malformed
or semantically inconsistent durable replay at checked construction, while the
reference can degrade malformed metadata at read time. Redacted thinking is a
Kirin extension and is not covered by the shared upstream fixtures.

Seven [shared history fixtures](../crates/kirin-model/tests/fixtures/messages_projection.json)
cover Unicode text, empty-block omission, adjacent-role merging, multiple tool
results, ordered signed replay, cross-model signature omission, foreign metadata
and reasoning without native metadata. The [reference executor](../scripts/check_messages_projection_reference.mjs)
runs the pinned upstream `serialize.ts` and `replay.ts`, verifies their SHA-256
hashes and compares the same expected wire messages as Rust. This establishes
text/history projection within those cases, excluding images, in-history system
updates, HTTP/SSE and malformed durable metadata.

Twenty-five [shared stream fixtures](../crates/kirin-model/tests/fixtures/messages_stream.json)
cover Unicode fragments, signed reasoning, sparse/reversed safe-integer wire
indices, interleaved tool calls, initial object input and replacement JSON deltas,
stop reason before final deltas/closure, optional extension events, empty output,
EOF, malformed transitions, usage overwrites and max-token tool pruning. The
[stream reference executor](../scripts/check_messages_stream_reference.mjs)
verifies SHA-256 hashes and executes the actual pinned `translate.ts`, `replay.ts`
and [shared `BlockAssembler`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/llm/llm/src/assembler.ts). The runner supplies error/brand helpers and a fail-closed stub for message
construction, which this comparison never calls.
It compares settled blocks/signatures, four reported usage buckets and terminal
error categories, excluding tentative chunk timing, total-token inference,
HTTP/SDK decoding and message-object construction. The same fixtures run through
Kirin's SSE parser with byte widths 1/7/64, check concatenated observed tool arguments, and
cross the real HTTP adapter with a byte-split response body. Initial tool input is
emitted to observers at block closure if no nonempty partial JSON replaces it;
this avoids concatenating two objects. No response is committed until every block
is closed and `message_stop` arrives.

The 128-case Messages framing property additionally generates safe-integer wire
identities, initial object replacement, optional events and early stop reasons,
with 1–23 partition sizes and 11–12 protocol events per case. Its expected settled
content is independent of the parser; this exercises the streaming boundary, not
persistence. Local bounds tests separately enforce 1024 blocks while accepting
sparse indices through the JavaScript safe-integer maximum. Usage reports replace
only present buckets, including decreases and zero; omitted buckets remain unchanged.
A separate 128-case history property generates up to 32 reports/optional notices,
with omitted fields, zero and safe-integer boundary values, before or after the
stop reason. After every operation it compares all four observed buckets with an
independent last-report model and verifies that usage alone cannot settle output.
This property exercises the parser/observer boundary, not persistence.

For Messages JSON and SSE, `max_tokens` retains ordered text, signed reasoning
and redacted reasoning while dropping every tool call, including syntactically
valid calls. Partial tool JSON is checked only after the terminal reason is known;
normal completion still requires valid object arguments. A validated
`ModelResponse.finish: max_tokens` cannot carry executable calls. The engine saves
that safe assistant once, returns `model_output_limit` and performs no dispatch,
retry or finalizer request. The HTTP/engine test checks empty and signed partial
output through both transports, FileStore reopen and continuation replay; the
executable JSON test checks one final record, explicit turn-end reason, no tool
records and a nonzero exit. Empty output does not create empty replay metadata.

Chat Completions `length` now uses the same checked `max_tokens` finish and engine
stop path for JSON and SSE. The pinned
[`llm-pi-ai` terminal mapping](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/llm/llm-pi-ai/src/stream.ts)
maps `length` to `max-tokens`, and the shared assembler prunes every tool block.
This mapping was inspected; the pi-ai adapter, its overflow classification and
underlying Chat wire framing were not executed against Kirin. Full Chat wire
conformance remains open. Local decoder and byte-split HTTP tests retain safe
text/reasoning, prune complete and partial calls (including missing identities),
require `[DONE]`, and reject filtering, unsupported content and late choice data.
Six HTTP/engine cases cover empty, text+reasoning and reasoning-only truncation
through both transports, FileStore reopen and continuation without discarded calls.
Both protocols' executable JSON tests require one final record, an explicit
unfinished reason, zero tool records and a nonzero exit.

A 128-case Chat limit history property interleaves up to 32 text, reasoning,
argument-fragment and comment operations with 1–23 byte transport partitions.
After every operation it checks independent accumulated previews and the absence
of a settled response; after `length` plus `[DONE]` it checks safe content and zero
executable calls. This is a parser/observer property, not a persistence property.
Its retained regression seed shrank to one empty argument fragment at index zero,
split into single bytes. Empty tool fragments now preserve their wire slot without
emitting an invalid empty delta; ordinary complete-call behavior has a regression
test too. Rich content, SDK framing and wider shared cross-protocol lifecycle
comparisons remain acceptance work.

Ordinary reasoning-only completion now retains the assistant and ends the turn
without another model request, provided no task or verification obligation remains.
The pinned [agent completion branch](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent-loop/src/agent.ts)
was inspected: it appends the settled assistant before completing a no-tool turn.
The full upstream agent was not executed. Two added shared streams execute the
pinned translator/replay validator/assembler for signed reasoning-only and
empty-thinking signed blocks. Redacted-only reasoning remains a locally tested
extension. Eight JSON/SSE HTTP/engine cases exercise Chat reasoning and Messages
signed, signature-only and redacted reasoning through FileStore reopen and exact
next-turn replay, including immutable historical revisions. The result contains
empty answer text; it never substitutes reasoning or an unfinished-work fallback.
Executable JSON tests require one empty final record, a successful turn-end reason
and exit status, no tool records and one model request for both protocols.

A 64-case stateful property generates 1–16 answer, reasoning-only, redacted-only
and blank-then-answer operations, including repeated completions. After every run
it compares saved semantic/native content and output with an independent model,
checks request/dispatch/retry counts, checked serialization and unchanged historical
revisions through CAS-backed MemoryStore. FileStore reopening is covered separately
by the HTTP tests above. The initial failing history shrank to one reasoning-only
operation; deterministic integration coverage retains that regression. A pending-task
regression still saves each reasoning-only assistant and continuation instruction,
then stops at the no-progress bound and requests a partial result. A genuinely
empty response remains retryable in the adapters or no-progress in the core.

Real HTTP tests for both protocols cover JSON and byte-split SSE across local-tool
suspension, FileStore reopen and a new user turn. Messages tests also switch models
at the suspended tool handoff, then return to the original model: each request
contains exactly the signatures portable to that route, while immutable revisions
and current history retain both models' native metadata. Executable CLI tests cover
Messages configuration and both API-key/Bearer authentication. The independent
64-history PBT checks exact reasoning/signature/opaque replay, retry/cancel
behavior, immutable MemoryStore revisions and validated checkpoint JSON round
trips after every operation (up to sixteen operations per history). Separate
128-case framing properties per protocol cover arbitrary byte partitions. A
separate 96-history model runs up to 24 operations mixing append from three model
identities, native/foreign/absent replay, Messages/Chat route switches, checked JSON
reopen and rejected orphan results. After every step it checks exact wire messages
against independent semantic turns and verifies non-mutating projections/rejections.
Its persistence boundary is checked ModelRequest JSON, not a database; the HTTP
tests cover real FileStore reopen and engine resume separately.
Summary prompts exclude reasoning and private replay; retained messages preserve
native blocks. Finalization preserves complete signed text in history while
bounding its user-facing output. Thinking/effort options are forwarded only when
configured. Refusal, audio, rich content and other native formats remain unsupported.

Executable calls settle only after a successful stop reason and `[DONE]`
(Chat Completions) or `message_stop` (Messages). Incomplete streams are transient;
explicit max-token output in either protocol settles safe partial content with an
unfinished termination and no tool dispatch. Unsupported stop reasons remain errors.
Usage can arrive before completion and preserves explicit cache read/write counters when
present. Wire input is bounded to 4000000 bytes, with at most 128 tool calls and
validated call names, IDs and object arguments. Messages additionally bounds its
ordered content to 1024 blocks and rejects invalid block indexes, delta types and
premature termination.
Failed attempts never dispatch
tools or persist partial assistant messages. A saved PBT regression covers
cancellation raised synchronously by a final observer; both the adapter and engine
check cancellation after the model's final poll. Historical checkpoint revisions
remain immutable across mixed successful, failed, cancelled and resumed runs.
Idle timeouts apply while awaiting headers/body chunks, not while the synchronous
observer is processing a fragment. Explicit cancellation wins a ready response.
The Rust runtime and authenticated HTTP SSE host expose ordered engine events and
one terminal result/error, with validation/admission before HTTP headers. The
observer queue is bounded at 64 events and 1,048,576 serialized bytes. Slow-reader
overflow terminates delivery explicitly; overflow and disconnect retain the run's
mutation/read-back owner. SDK and real HTTP tests cover early previews, rejection,
cancellation, redacted errors and detachment. An independent 32-history model
checks starts, conflicts, cancellation, read cancellation, disconnect and immutable
checkpoint revisions; a separate 64-history queue model checks exact byte/count
accounting, closure and absorbing overflow. Boundary tests include both exact
limits and one over. This is a local host contract, without shared upstream host
conformance or reconnect replay. Full block lifecycle events, durable stream record
timing, other provider replay formats and complete MCP fragment
delivery remain open.

CLI `run --stream` and Rust `Runtime::invoke_json_lines` now flush the same ordered
event/result/error representation as JSON Lines. Validation/admission precedes
output. This is a local machine-readable delivery contract, not shared CLI
conformance or an interactive terminal implementation. It reuses the bounded
observer queue rather than making stdout a synchronous engine observer. On lag or
I/O failure, observation closes and the caller waits for the detached run owner to
settle before returning failure. A lag error is terminal for delivery; the durable
run can still finish successfully. Already joined terminal results/errors are not
polled again when their write fails. Ctrl-C keeps the existing explicit cancellation
path, and valid cancellation settlements return a cancelled result. Without the flag,
the single pretty-printed result is preserved.

The pinned DeepSeek [headless contract](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/bundle/headless/README.md)
and [projection source](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/bundle/headless/src/json-stream.ts)
separate committed message projection from live attempt fragments. Kirin now exposes
that distinction through `run --json` / `Runtime::invoke_headless_json`, alongside
`--stream`. Immutable exact-revision snapshots provide only new append suffixes;
prior resumed history and pruning/compaction rewrites are ignored. Session metadata
precedes committed reasoning/text/calls/results, and one lossless `final` ends a
normal settlement. A final-response settlement exits zero; cancellation, suspension,
limits and other unfinished outcomes exit nonzero. Argument, configuration, input
and runtime failures have a redacted terminal JSON error and no final. Delivery
errors retain the owner until durable settlement; I/O failure cannot append an
error to a partially written record. Attempt fragments are filtered before observer
queue accounting so a burst of discarded previews cannot exhaust this projection.

Nonterminal strings/keys use the upstream 8 KiB cap, containers a depth limit of 64,
and records the 32 KiB cap including newline. Structured-field removal and scalar
fallback match eleven shared fixtures executed against the actual pinned
`boundJsonLine` function, including inclusive and over-limit boundaries, split
Unicode, control escaping, literal `__proto__` data and deep arguments. Run the
comparison with Node >= 22.13:

```sh
node --experimental-vm-modules scripts/check_headless_bounds_reference.mjs /path/to/json-stream.ts
```

The script verifies the source SHA-256 and stubs unrelated projection dependencies
with fail-closed functions; it does not run the upstream harness. JSON object order
is not compared. Kirin intentionally retains a legitimate U+FFFD at a valid UTF-8
boundary; the upstream truncation helper removes that trailing character as though
it came from a split code point. Truncated-key collisions follow sorted Rust map
order rather than JavaScript insertion order. Raw invalid tool arguments are
unrepresentable after Kirin's validated JSON call boundary. These differences are
not covered by the shared fixtures. Shared executable exceptional-error/exit
scenarios remain open. The existing live stream and default pretty result keep
their previous exit behavior.

The pinned upstream [headless admission source](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/bundle/headless/src/index.ts)
uses a fresh UUID by default and requires an exact known session when adopting.
It checks cwd and session eligibility, rejects live ownership, and rechecks the
attached log under its write lease. Kirin's `task` command and Rust
`invoke_task`/`invoke_task_json` APIs now create fresh `session-UUID` identities
or strictly adopt bound checkpoints. Persisted validated `SessionBinding` holds
the host-resolved cwd and a versioned system-instruction fingerprint. The profile
is SHA-256 of the JSON tuple `["kirin-task-v1", host.system]`; it excludes model
routes, credentials and dynamic MCP/skill catalogs. Core callers provide their
own validated binding; the portable core does not resolve filesystem paths.
Checks occur after acquiring the full-run lease and loading current state,
before skill refresh/rendering, crash repair, turn increments or model/tool dispatch.
Create refuses any saved checkpoint; adopt refuses unknown, unbound legacy,
cwd/profile mismatch and live sessions. Identity is never trimmed or relabelled.
Ordinary legacy API calls cannot bypass a bound session's admission requirements.
Old unbound checkpoints remain readable without adding a serialized null binding.

The CLI reads literal positional text or verbatim bounded UTF-8 stdin and rejects
blank/oversized input. In JSON mode the opening session record follows the first
durable commit; a rejected task produces only one redacted error and nonzero exit.
Without JSON it prints the settled answer. It uses the existing configured MCP,
skills and optional watchers. Local regressions cover process restart and prior
history replay, changed cwd/system instructions, exact IDs, stdin newlines and
invalid UTF-8/size/grammar. A controlled two-runtime/two-FileStore interleaving
checks live-lease conflicts without extra model calls or writes. Core tests prove
rejection happens before any skill preprocessing, including a legacy API bypass.
An independent 48-history property mixes up to 16 create/adopt/unknown/legacy/invalid
commands, reopening FileStore every step and checking exact errors, turn/revision,
message roles/text, binding serialization and immutable previous revisions.
Seven shared fixtures also execute the actual pinned `resolveAgent` function:
matching/missing/exact identities, mismatched/lexically distinct cwd, missing cwd
and a live owner. The comparison script verifies the entire source SHA-256 before
extracting its admission functions. Query, registry, persistence-service presence
and disposal are controlled fixtures; it does not run upstream persistence, MCP,
skills or the full CLI. The Rust side invokes the public task API against FileStore
and checks rejected state/history and model call counts. Run the reference side
with Node supporting native `using` (verified with 26.12):

```sh
node --experimental-vm-modules scripts/check_headless_admission_reference.mjs /path/to/headless/src/index.ts
```

Cross-process query/lease races and upstream composed-preset, fork/subagent and
live text/reasoning presentation rules still need corresponding domain support
and conformance comparison.

The pinned [Session query package](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query/README.md)
provides detached, consistent observations, exact validated reads and read-only
cold-log preparation, alongside a broader live-preferred corpus, filters, traces
and backend search. Kirin now provides the smaller portable `SessionReader` seam
for committed checkpoint reads. `SessionQuery` validates scope and a positive
optional revision; `SessionSnapshot` rejects uncommitted revision zero. Both use
private validated construction and checked deserialization. `FileStoreReader`
canonicalizes an existing root without creating it or changing permissions. It
reads one atomically published head, verifies the current revision's envelope,
digest, scope and domain invariants, and returns either that detached checkpoint
or a requested immutable prior revision. Historical reads also validate the
observed head; an unknown scope or a revision beyond that head returns `None`.
Missing committed files, corrupt envelopes and invalid checkpoint state fail
explicitly. Unpublished revision files are never discovered by directory scans.

Reads never acquire a run lease, write lock files, balance/repair pending calls,
advance turns or start model/MCP/skill adapters. A running writer can publish a
successor while a reader retains its earlier complete cut. Bounded physical reads
default to 64,000,000 bytes per revision envelope, with a validated host override
up to 1,000,000,000 bytes; head metadata is bounded to 4096 bytes. The standalone
`session show` CLI writes validated scope/checkpoint JSON, optionally at
`--revision`, and completes lookup/validation/serialization before stdout. It
requires explicit local state directory and principal/tenant/session identity,
without runtime configuration or credentials. It is trusted local infrastructure
with filesystem access control, not a remote authorization API.

Local tests cover exact byte limits, missing roots and identities, detached
results, directory modes and modification times, copies without lock files,
unrepaired pending calls under a live lease, uncommitted revisions, missing files,
checksum failures and self-consistent envelopes with invalid scope/revision/domain
state. Three executable CLI tests cover offline current/historical reads and
empty stdout on rejected/corrupt queries. An independent 48-history property mixes
up to 24 save/stale-CAS/latest/exact/missing/corrupt-head operations across two
sessions, reopening the reader and checking all committed snapshots after every
operation. Separate thread interleavings race 16 actual atomic publications against
reads and check that each result is a complete old or new revision. These are local
contract tests; no shared reference query fixtures have been run. Kirin exposes
retained checkpoints, not the upstream event log. Live-preferred observations,
live-preferred corpus projections, tracing, complete event-log search, and the upstream
[tree/attachment ZIP export](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-log-export/README.md)
remain open. The CLI's JSON checkpoint export does not establish parity for those
surfaces or for the query subsystem as a whole.

The durable catalog now adds a portable `SessionCatalog` adapter and offline
`session list` CLI. New engine checkpoints bind a checked logical `session_scope`;
both stores reject identity/key mismatch and changing or removing an established
identity. Legacy checkpoints remain exact-readable and acquire identity on their
next committed invocation. Discovery validates each atomically observed head,
envelope and checked payload, verifies the identity against its physical hashed
directory and ignores unpublished revisions and identity-less legacy heads.
It never claims that a hash identifies a recoverable principal/tenant/session.
Missing heads (including lease-only directories) are absent observations.

Queries require a principal and tenant; exact session-ID and nullable cwd lists
are OR clauses, different fields are ANDed and empty lists match nothing. Turn
ranges are inclusive; reversed ranges and invalid filter members fail checked
construction/deserialization. Results support ascending UTF-8 session IDs or
newest known creation time with UTF-8 ID ties, followed by unknown legacy times.
The CLI defaults to newest; omitted Rust query order retains ID ordering. Pages
are bounded to 1..=1000. Newest pagination carries both the exclusive ID and its
nullable timestamp; ID ordering uses only the ID. The implementation retains
at most one extra matching summary while scanning at most 10,000 root entries;
per-file bounds match exact reads. Corrupt encountered heads, oversized files,
hashed directory symlinks or exceeding the traversal bound fail the whole query
before CLI output. Filtering is trusted local projection, not an authorization
barrier against filesystem access. Each session is observed at its own head cut;
the catalog and page sequence are not a global transaction and do not prefer live
state. New sessions capture Unix millisecond creation time once, including durable
preparation before the first turn. Both stores preserve it across updates and reject
adding it to committed legacy checkpoints. Inclusive creation ranges exclude unknown
times, without inferring them from file metadata. The committed-only catalog stays separate from the live-preferred corpus described
below. Parent filters, complete event-log search, traces and archives remain open. UTF-8
ID ties intentionally differ from the reference corpus's locale-dependent comparison;
Rust timestamps/range bounds are nonnegative integer milliseconds, while upstream
accepts finite numeric bounds. Rust also rejects blank/oversized filter strings.

Durable checkpoint search adds `SessionSearch` and offline `session search`.
Requests/results/cursors validate through `try_new` and deserialization. The
in-memory SQLite FTS5 `unicode61` index receives only semantic message text,
assistant calls, canonical text tool results, context and rendered skill catalogs;
reasoning, replay metadata, binary/opaque payloads and model-only projections are
excluded. Queries collapse ECMAScript whitespace, reject NUL and escape the whole
query as a literal phrase. Reserved highlight markers are sanitized before indexing.
The strongest message per session wins by highlighted match count descending,
Unicode document length ascending, then latest message index. Sessions use match
count, document length and ascending UTF-8 IDs. Unicode scalar excerpts are bounded
to 1..=2000 characters. Metadata/kind filters apply before selecting the winner.

Continuation binds normalized query, canonicalized filters, page size and excerpt
limit to a content digest of checked heads in the principal/tenant. It works across
reader/process reopening; query mismatch is invalid input and changed heads are a
conflict. Per-session observations are not a global transaction. Searches share the
catalog's checked head traversal and physical file bounds, stop at 250,000 indexed
documents or 64,000,000 text bytes, and never publish partial results. By default,
each query builds a fresh disposable in-memory index without writing files. The
optional prepared-cache adapter described below reuses committed FTS documents;
authoritative checkpoint reads and cursor validation remain mandatory.

The shared `session_search.json` corpus exercises 14 cross-session and 17 within-session
phrase/operator/quote,
accent/combining-mark/Japanese, overlapping-match, whitespace/reserved-marker,
Unicode excerpt and ordering cases. `check_session_search_reference.mjs` verifies
SHA-256-pinned sources at the cited DeepSeek commit and executes its actual schema,
`_querySessions` and `_queryEvents` SQL methods, selected-document SQL, query normalization and excerpt
helpers. Empty metadata materializers are fixture scaffolding; filter semantics
remain covered by the separate 15-case filter suite. All reference document times
are zero: this establishes phrase/rank/excerpt agreement for the checkpoint
projection, not per-event timestamp parity. An independent 64-history PBT generates
1..=24 replace/append/prune/stale-CAS/reopen operations, reloads real FileStore data
after every step, compares ranked paginated session and message results with a raw-string model and
checks that rejected CAS writes preserve payloads and searches leave the complete
file tree unchanged. Focused tests cover constructors/deserialization, semantic
field exclusions, scopes/filters, stale cursors, corrupt/oversized snapshots and
real offline CLI continuation with empty stdout on failure. No generated failure
required a new regression seed.

`SessionMessageSearch` and offline `session search-messages` add exact-scope
enumeration of all retained matching checkpoint messages with the same ranked
phrase/excerpt semantics. Queries and pages validate through construction and
deserialization; pages reject duplicate indices, mixed summaries and invalid order.
The target's checked head digest binds continuation, while unrelated sessions are
never read. Stateful history tests check target-update conflicts and continuation
through unrelated writes, rejected CAS and reader reopening. Missing targets are
`None` in the adapter and errors with empty stdout in the CLI; existing sessions
with no matches return their summary and an empty page. Legacy scope-less snapshots
support exact reads without becoming discoverable through catalog traversal.
This covers the within-session checkpoint projection, not complete event history.

`SessionHistoryReader` and offline `session history` expose bounded, ascending
committed checkpoint revisions. Validated query/cut/cursor/page wrappers reject
invalid ranges, limits, scope changes, request changes, gaps and inconsistent
continuations at construction and deserialization. The initial upper revision is
captured from the checked head (optionally capped by a requested upper bound);
continuations retain that cut across later commits and reader restarts. The boundary
is pinned by its physical envelope digest. Interior revision integrity uses existing
scope/revision/domain/envelope checks, not a cryptographic history chain. Missing or
corrupt committed revisions fail the entire page; a missing or regressed current
head invalidates continuation. Unrelated sessions are never traversed.

Pages contain at most 100 snapshots. Returned physical envelopes together are
bounded by the smaller of the reader's per-file limit and 64,000,000 bytes; current
head and boundary validation add separately bounded reads. The CLI serializes a
complete validated page before stdout and needs neither host configuration nor
provider credentials. Reads do not repair pending calls or acquire a writer lease.
The independent stateful property test runs 64 generated histories of up to 20
save/rejected-CAS/reopen operations against real persistence, checking all freshly
paged revisions, retained cuts after later writes and an unchanged file tree after
reads. Focused tests cover invalid serde input, counter extremes, aggregate limits,
head regression, corrupt/missing files, changed boundary bytes and executable CLI
continuation under a live lease. These tests exercise the checkpoint adapter; they
do not establish upstream complete-event-log conformance. An initial rejected-CAS
property case exposed a fixture assumption about first writer-lock creation; the
fixture now admits the writer before checking that rejection preserves the tree.

Remaining gaps include live-preferred source selection, the complete event log,
true event timestamps and separate tool-call events,
parent/availability filters, tracing, broader derived-index lifecycle conformance, upstream
query-service cancellation conformance and attachment/archive surfaces. Current-message search does not recover compacted
or historical revision content; callers can now retrieve saved revisions separately
through history paging. The reference is
[DeepSeek's SQLite query implementation](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query-sqlite/src/index.ts)
and [query/excerpt helpers](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query-sqlite/src/query.ts).

Catalog coverage includes offline executable success/failure with empty stdout,
AND/OR/null/empty-list/range/cursor semantics, detached results, immutable scope
binding and legacy upgrade, unpublished revisions, lock-free reads, byte limits,
checked projection construction/deserialization, traversal bounds, directory symlinks,
corrupt and self-consistent misbound payloads, and 16 controlled publication/read
interleavings. An independent 64-history model generates up to 32 mixed saves,
legacy upgrades/removal rejections, stale CAS, filter/page queries and reopen
operations across eight principal/tenant/session slots. It reopens and compares
the real FileStore catalog and every persisted slot after each operation. This is
local persistence evidence. A second independent 64-history model generates up to
32 saves (new, stale, unchanged and altered timestamps), date/order/page queries
and reopen operations, comparing every durable slot after each step and collecting
all pages against a logical model. Eight controlled two-writer interleavings assert
one CAS winner, immutable timestamp, error precedence and unchanged rejected state.

The pinned upstream `session-query/src/filters.ts` module now executes 15 shared
ID/cwd/created-at fixtures through `scripts/check_session_filters_reference.mjs`;
the same JSON cases run against checked Rust queries. This covers AND/OR/null/empty
lists, inclusive/open/equal date bounds, no matches and reversed-range rejection.
The script SHA-256 pins the complete source and stubs only its error-class import.
It does not execute upstream corpus ordering, storage, live projections or event
filters and does not establish query-subsystem parity. Reproduce with Node 26:

```sh
node --experimental-vm-modules scripts/check_session_filters_reference.mjs /path/to/filters.ts
```

Core events now carry validated `turn_start`, `step_start`, `step_end` and
`turn_end` records. The lease-protected checkpoint turn counter survives resume;
steps reset per invocation and normally end after committed tool results. Retries
contribute the last usage report of each attempt; an explicit successful response
report wins its streamed sample. Missing required usage or `u64` overflow omits
the whole step total; optional buckets require complete, representable sums. Missing and
explicit zero are distinct. OpenAI-compatible JSON/SSE decoders retain standard
cached/reasoning token details, and SSE reports usage on arrival even if a later
stream failure prevents response commitment. Text/tool authority still requires
`[DONE]`. Finalization is a separate observed step. Returned adapter/store errors
also close any open step and turn, preserving the original error and the last
successfully saved revision. Cancellation observed at that boundary selects the
cancelled end reason. An end notification is not a commit acknowledgement: failed answer/result writes produce no successful result,
no `run_finished` event and no headless final or uncommitted text. Rejections before
turn admission emit no lifecycle records. Panics, dropped futures and process
termination do not guarantee end delivery. Summary/compaction model requests are
outside step usage; auxiliary-call accounting still needs reference comparison.

An independent 32-history property exercises public headless invocations with
resumes, rejected prompts, failed retries, unknown/zero/maximal reports and optional
buckets. A `u128` history oracle checks complete totals, while each operation checks
saved turn/message counts, validated checkpoint round trips and immutable prior
revisions. Controlled tests check repeated streamed samples, tool-result-before-
step-end ordering, and exhausted turn rejection without model execution or writes.
These are Kirin regression scenarios; shared executable upstream lifecycle/usage
fixtures still remain work.

The inspected upstream agent loop closes its step and turn scopes in `finally`
blocks. Kirin applies that boundary to returned errors through observer events;
those events are not a durable session event log.

A separate independent 32-history property runs up to eight public commands per
history: complete, reject, fail admission save, fail pre-step catalog refresh and
fail answer save. After every operation it compares exact lifecycle/reason,
model calls, durable turn/revision/messages, validated serialization and immutable
prior revisions. Controlled failures cover the planned-call, dispatch-intent and
tool-result writes, an error after a committed tool result, a finalization save,
and cancellation concurrent with a failed save. A headless integration test checks
balanced statuses followed by one redacted error, without tentative reasoning,
text or a final result. These are Kirin regressions, not shared executable upstream
conformance.

Headless tests independently generate 32 histories of up to eight commands across
two sessions (normal/cancelled runs, open/broken writers, invalid admission). Each
operation checks current-only output, exact saved messages, validated checkpoint
round trips, immutable historical revisions and model calls. Controlled tests cover
opening-record flush, blocked-model ownership, partial output failure, committed
reasoning/tool ordering and canonical tool text. Eighteen resumed turns force real
compaction and verify summaries and old content never become new projection output.
A separate 128-case Unicode property checks valid single-line JSON, prefix-preserving
string truncation and total byte bounds; final text has a lossless over-limit test.
Real CLI tests cover committed output before/after settlement, invalid input/config/
arguments, incompatible flags, broken pipes and Unix SIGINT with persisted state.

Real executable tests use a gated SSE model to observe Unicode/newline previews
before settlement, verify exactly one terminal result, reject invalid input before
output, check broken-pipe completion and reopen FileStore, and exercise real SIGINT
on Unix without persisting tentative text. SDK writer tests cover buffered flush,
early write/flush/terminal-write failure, overflow while the model is blocked and
redacted runtime errors. An independent 32-history PBT generates up to eight
commands across two sessions: successful/cancelled delivery with open or broken
writers, and invalid admission. After each operation it compares saved user/assistant
messages, validated checkpoint round trips, immutable historical MemoryStore
revisions and model call counts. Sequential histories complement the controlled
blocked-model/reader tests; they do not prove shared upstream host behavior.

The `kirin_run` server supports optional request-scoped
[MCP progress](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/progress).
It preserves string/integer tokens and publishes strictly increasing, coalesced
status observations at most once per 100 ms per request. One pending snapshot
replaces older observations. Namespaced metadata includes the validated engine
event up to 65,536 serialized bytes; larger events carry an explicit omission
marker. Notifications are best effort and do not reconstruct a complete response.
No-token requests remain silent, and completion/error stops new notifications.
An already queued notification is awaited before returning the final response to
avoid reordering across the SDK's outgoing channels; the detached run and durable
commits continue while a reader is blocked. Real duplex tests cover concurrent
request isolation, cancellation, invalid admission, oversized bodies and blocked
readers. A real executable stdio test observes progress before a gated model
finishes. The independent 32-history property generates up to twelve successful,
cancelled and rejected wire requests with absent/string/integer tokens, comparing
messages, validated checkpoint round trips and immutable MemoryStore revisions
after every operation. Byte-boundary tests include UTF-8 and JSON escaping;
controlled concurrent emission and the exact-f64 counter boundary are separate.
The pinned DeepSeek [MCP subsystem](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/docs/subsystems/mcp.md)
describes its client integration, not a matching agent-server progress contract.
These tests establish Kirin's local MCP behavior, not shared host conformance.

The configured MCP server also bridges the portable committed-session readers:
`kirin_session_get`, `kirin_session_list`, `kirin_session_search`,
`kirin_session_search_messages` and `kirin_session_history`. Host configuration
fixes principal, tenant and storage; closed argument objects reject identity/path
overrides and construct validated core queries before adapter access. Tools carry
read-only/non-destructive/idempotent/closed-world annotations and return structured
results. Invalid input uses JSON-RPC invalid-params; execution failures use
`isError` with stable, redacted codes, following the
[MCP tool error contract](https://modelcontextprotocol.io/specification/2025-11-25/server/tools#error-handling).
Two actual executable stdio tests cover all five tools, cross-principal/tenant
isolation, argument/cursor rejection, message continuation and stale-cursor
conflict, catalog/search filter continuation, foreign-update isolation, pinned
history across append, corrupt-boundary failure, continued connection usability
and orderly shutdown. File-byte comparisons under a live
writer lease verify that queries leave storage unchanged. A separate duplex test
checks that embedded run-only hosts do not expose the reader capability. The
reader adapters retain their existing independent history PBT coverage. This is
a Kirin host integration; the pinned upstream query package does not specify these
MCP tool names.

Request-scoped query cancellation now drops the adapter future on an MCP
`notifications/cancelled` notification and on SDK connection cancellation; it does
not cancel another query or an agent run. Cancelled IDs produce no late response.
EOF follows the SDK's existing response-drain period (up to five seconds), then
releases remaining readers. Two real duplex wire tests cover all five query
methods, cancellation, unknown/stale IDs, concurrent request isolation, later
completion and disconnect cleanup. An independent 32-history PBT generates up to
24 starts/cancellations/completions/pings and compares request settlement, dropped
readers and unchanged MemoryStore state after every operation.

All five FileStoreReader operations now share four blocking-worker slots across
clones. Dropping a caller cancels queued work and signals active work; file chunks,
directory entries and indexed documents check cancellation, and SQLite's progress
handler interrupts active statements. Worker slots remain held until actual exit,
including an OS operation or JSON decode that has not yet yielded. Five controlled
tests cover a single-thread executor, cancelled queued and active workers, retained
permits, interrupted/chunked I/O, missing-runtime errors, panic/error recovery and
active SQLite interruption. This closes the local query-cancellation gap against
the [MCP cancellation recommendation](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/cancellation);
it is not shared upstream query-service conformance. Broader live-preferred observations
and complete semantic event logs remain separate gaps.

Live-preferred point observations now follow the inspected pinned DeepSeek
[`SessionObservationReader.read`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query/src/observation.ts)
in preferring a known live source without touching persistence and rechecking live
attachment after a cold read, including cold absence or failure. The portable
`SessionObservation` validates source, scope and checkpoint on construction and
serde input. A live initial cut may have revision zero; durable observations retain
the existing positive-revision `SessionSnapshot` contract.

`Engine::try_new_observed` publishes the validated initial cut, successful recovery
commits and successful regular commits. Runtime retains one cut per admitted run
and initialized registered generation and provides `observe_session` without taking
a writer lease. Shared-adapter runs release their cut on completion; registered
generations retain it until exact detachment. Reads admitted before initialization
wait for publication or completion unless an attached cut already exists;
dropping a read does not cancel the run. `kirin_session_observe` exposes the same
host-scoped operation through MCP, with structured and matching text output. The
five committed query tools preserve their existing contracts.

Eight runtime tests cover failed-storage bypass, detached cuts, attachment during
cold success/absence/failure, cancellation and failure during initialization, revision-zero reads
before the first save, invalid construction/serde and foreign adapter results.
A real FileStore test reads a live cut under its writer lease despite a corrupt
durable head, verifies no repair, restores the fixture and completes the run.
An independent 32-history PBT interleaves starts, completion, storage availability,
invalid requests and reads, checking turn/message counts, source selection
and storage call counts after every command. A retained minimized regression starts
one run and immediately observes it. Real MCP wire tests exclude tentative model
fragments, preserve running invocation completion and cancel the added query;
executable tests also cover cold fallback and rejected scope/revision arguments.

This narrows the live-preferred point-read gap; it does not provide upstream's full
live corpus. Arbitrary uncommitted event cuts, live search projections,
lazy event-log materialization, cold preparation caches and conflict checks for
headers absent from the portable catalog remain open. The current
checkpoint API does not claim semantic event-log or upstream service conformance.

The same pinned observation reader selects an attached session independently of
whether an invocation is running. Kirin now preserves initialized cuts for idle
registered sessions as well. Durable create/adopt publishes a validated, bound
checkpoint with its saved revision atomically with the exact session generation,
before creation announcements. Adopted legacy history remains unchanged: scope
binding applies to its detached live view, after any existing recovery commit. Cuts
survive accepted runs and joined scope cleanup
and detach before disposal announcements. Ordinary adapter registration is lazy:
it uses cold storage until its first run initializes session state. Detached
accepted runs keep their original owner; they cannot publish into or serve as a
newly registered generation with the same session name. Checkpoint bodies are
cloned and released outside the host admission lock.

Five focused regressions exercise idle storage-failure bypass, running generation
replacement, initial durable create/adopt under corrupt real FileStore heads,
lifecycle announcement/cleanup boundaries and legacy adoption without history
rewrites. Existing recovery regressions also require byte-equivalent checkpoint
content apart from the intended interrupted-call repair. A second independent 32-history PBT
checks generation ownership, attached/live/cold source selection, turn/message
counts and exact adapter calls after register, dispose, start, finish, storage
failure and invalid requests. Its retained minimum `[register, start, finish]`
exposes the former idle fallback. A real MCP wire test reads after invocation
completion without entering storage, then detaches and cancels a cold read while
keeping the connection usable. These are local checkpoint contracts; full semantic
event-log cuts and cold preparation caches remain gaps.

Live-preferred catalog resolution now follows the inspected pinned DeepSeek
[`SessionCorpus.listSessions`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query/src/corpus.ts)
and [`assertSessionHeadersCompatible`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query/src/sources.ts):
list persistence first, capture the current live set afterward, reject incompatible
overlaps, then prefer live records before filtering and paging. The checked
`SessionRecord` distinguishes `live` and `persisted` evidence, permits revision zero
only for live cuts, and compares immutable scope, cwd and creation time exactly.
It does not invent parent, seeded or delegation-depth metadata absent from the
portable catalog. `Runtime::list_session_corpus` accepts an optional catalog;
without one it lists only current initialized live sources, with no persistence
evidence. `kirin_session_list_live` exposes the configured catalog through MCP.
The existing committed list and search tools retain their semantics.

The durable scan uses unfiltered ID pages of 1,000 with a 10,000-record bound;
overflow, adapter failure, foreign rows, incorrect order and repeated continuation
rows fail the whole query. Even overlaps excluded by requested filters are checked.
Current attached generations and active runs share point observation's exact-owner
selection under one admission lock; an uninitialized replacement cannot inherit
its predecessor's cut. Bodies are retained by Arc only during capture. Listing
neither waits for initialization nor acquires a writer lease. It is not a global
transaction over paged storage or changing registrations.

Regressions exercise merge-before-filter, known/unknown timestamp pagination,
availability combinations, excluded conflicts, post-listing generation replacement,
whole-query failure, dropped reads, malformed adapters, scan boundaries and a real
FileStore catalog under a held writer lease. Constructor and serde tests reject
invalid availability, cold revision zero, invalid cwd, duplicate/mixed-scope pages
and malformed continuation. An independent 32-history PBT generates registration,
exact disposal, invocation, durable presence/progress and metadata conflict commands,
then checks source preference, turn counts, flags, ordering, filters and continuation
after every transition. MCP wire coverage checks active/idle/detached generations,
read-only discovery, strict arguments, cold records and cancellation. Remaining gaps
include parent/seeded/delegation headers and filters, complete semantic
event logs and cold preparation caches; this is not whole-service conformance.

Live-preferred phrase search now follows the same logical-corpus source selection
as the inspected pinned DeepSeek
[`SessionQuery` search contract](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query/src/index.ts)
and [`SQLite query service`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query-sqlite/src/index.ts):
corpus search chooses the strongest matching document per session, and exact-target
search returns every ranked matching message from one cut. Kirin shares extraction,
FTS5 Unicode tokenization, literal phrase matching, rank and snippet logic between
the committed adapter and the new `kirin-search` crate. Checked live query/hit/page
types allow revision zero only with live evidence and bind cursors to their own
endpoint and normalized options. `kirin_session_search_live` and
`kirin_session_search_messages_live` expose both operations through MCP.

Corpus search scans durable metadata before capturing live cuts, validates every
overlap, loads exact listed cold revisions, and rechecks attachment after suspended
cold reads. It hashes each selected checkpoint and availability record, including
excluded sessions, before validating continuation. Exact message search reuses the
point-observation path: initialized live cuts bypass the adapter, cold reads recheck
attachment, and unrelated sessions do not invalidate continuation. Exact live results
report persisted=false because persistence was not consulted; durable fallbacks
report persisted=true. Scope-less legacy durable snapshots remain accessible by
exact key, without being added to discovery. Metadata disagreement or a missing
listed revision fails the corpus query. No operation takes a writer lease.

The shared index limits extracted text to 64,000,000 bytes and 250,000 messages.
Live indexing runs on a separate four-permit blocking pool; cancellation signals
SQLite progress handling and retains each running job's permit until it exits.
The query observes detached cuts, not an atomic transaction across all sources.
Kirin retains content/source digests for continuation rather than DeepSeek's
generation counters. It searches checkpoint messages rather than the full semantic
event log. Parent/seeded/delegation headers, the full prepared-session lifecycle and
shared execution of the entire upstream query service remain open.

The optional `PreparedSearchCache` now follows the pinned
[SQLite adapter's](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query-sqlite/src/index.ts)
serialized incremental update boundary: unchanged committed fingerprints reuse FTS
rows, changed sources replace them, and absent sources are removed in one
`BEGIN IMMEDIATE` transaction. Live documents use temporary FTS tables with
`temp_store=MEMORY`. Successful match traversal commits; cancellation, failed source
validation, or dropping an unfinished index rolls back. It is a cache of the last
selected corpus/kinds, not the upstream complete prepared-session LRU or generation
protocol. Runtime configuration can share one checked cache handle between the
committed reader and live MCP search. Default adapters remain disposable.

The cache path is checked before construction, must be outside the checkpoint
root, and is created privately on Unix. A format application ID/version rejects
unrelated SQLite files before mutation. Bounded manifests, document mappings, FTS
integrity checks and exact comparison with authoritative projections reject
modified cached content. Independent handles fail on an active writer; clones
queue before consuming a bounded blocking-worker slot. Connection lifetime retains
the gate after cancellation. Limits are 10,000 sessions, 250,000 documents,
64,000,000 text bytes and a 512,000,000-byte physical file. SQLite page limits also
cap growth; a forced small-capacity test verifies full-disk rollback and subsequent
authoritative reuse. Corrupt caches fail closed
and require explicit removal while all users are closed; automatic repair and the
broader upstream cache lifecycle remain open.

Prepared-index tests cover reuse/replacement/removal statistics, reopening,
unrelated databases, symlinks, coherent FTS tampering, mapping tampering, live text
remaining off disk, cancellation before commit and competing handles. A 32-case
stateful property runs up to 24 operations (put/remove/reopen/cancel/empty) against
an independent map and checks hits plus the real SQLite manifest after every step.
The existing 32-case live/durable property now runs each history through both
adapters, up to 19 operations of attach/dispose/invoke/external replacement/reopen,
checking real FileStore state, source selection, exact-message results and corpus
pagination after every step. All 14 corpus and 17 within-session pinned SQL/excerpt
fixtures run through both adapters. MCP coverage includes first-use cache creation,
process reopening and unchanged checkpoint storage. These checks establish this
adapter boundary, not full execution of the upstream query service.

Borrowed bulk projections now follow the inspected pinned DeepSeek
[`SessionCorpus.projectMany`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/session-query/session-query/src/corpus.ts)
source ordering and settlement boundary. `Runtime::project_sessions` deduplicates
IDs in first-occurrence order and synchronously folds initialized live cuts before
persistence. Remaining IDs share one validated catalog scan and bounded current-head
reads. Catalog failure affects unresolved IDs only; read, integrity and projector
failures settle per target. Successful reads recheck live attachment, while failed
inspections settle before rechecking, matching the pinned batch implementation.
Absent catalog IDs also recheck attachment. Current-head turn/revision advances are
allowed; immutable scope, cwd and creation time remain checked against the listing.
The fold borrows each checkpoint and retains only owned output. Dropping the future
drops pending reads; no writer lease or detached read task is introduced.

Checked construction and serde enforce at most 1,000 raw IDs, valid host/ID fields
and concurrency 1–32 (default 4). Empty batches are allowed. Results preserve errors
without exposing adapter details through MCP. `kirin_session_observe_many` exposes
checked detached observations and sanitized per-ID errors in the same order.
These are checkpoint projections, not full semantic event-log folds. The existing
point observation intentionally retains its separate error/attachment behavior.

Controlled regressions cover live-first ordering, deduplication, live-only backend
bypass, catalog and projector failure isolation, bounded simultaneous cold reads,
future cancellation releasing pending reads, and attachment during successful and
failed cold reads. A 32-case stateful property generates up to 20 attach, duplicate
attach, dispose, invoke, reader reopen, catalog/read/projector failure and batch
selection commands. After every command it checks ordered per-ID outcomes, sources,
turn/message counts and adapter calls against a simple independent model, then
loads actual FileStore checkpoints and verifies turns and message contents. MCP
wire tests cover strict arguments, discovery, deduplication, empty batches and
cancellation without closing the connection. This does not establish complete
upstream query-service conformance.

Live search regressions cover accent-insensitive phrase ranking shared with the
committed adapter, detached results, target-only and endpoint-bound continuation,
legacy exact reads under a held writer lease, whole-corpus failure, excluded
unreadable revisions and live admission during a failing cold read. A real MCP
wire test searches active and idle cuts, rejects a cursor from the
other endpoint, and observes disposal. Cancellation tests cover queued futures,
permits retained by aborted blocking jobs, SQLite progress interruption and
transactional rollback of documents, metadata and byte budgets. An independent
32-case PBT uses up to 19 register, dispose, invoke, durable replacement and reader
reopen commands. After each command it compares real FileStore messages, exact
ranked matches, source flags, availability filters and one-result corpus paging
against a small text-only model. A regression also checks that searching without
a Tokio runtime returns a validation error before spawning a blocking worker.

Resource scoping follows the inspected pinned DeepSeek
[`mcp-resources` service](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-resources/src/index.ts)
and [`ScopedLayers`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/scope/src/store.ts):
global providers merge with caller ancestors, nearer names shadow earlier ones,
and registration ownership removes only its exact entry. `ScopedMcpResources`
binds the caller's validated identity in a toolbox view. Model arguments
cannot select another caller; views inherit only their current ancestor chain.
Duplicate registration and capacity rejection are atomic. Removal restores an ancestor;
provider failure does not. The final visible removal withdraws all shared resource
tools and guidance. Cache epochs change even for shadowed registrations. Disposal,
replacement and close do not reroute accepted requests. Real negotiated duplex
tests exercise this race and cancellation propagation to the selected server.
An independent in-memory model checks 64 histories of up to 48 registration,
explicit disposal, handle-drop, read/cancel and close commands. Each transition
compares all four caller views, selected-provider traces, failure/no-fallback,
visible guidance, catalogs and epochs. This models ephemeral registration state,
not persistence; no counterexample was found in the current run.

Ten [shared fixtures](../crates/kirin-mcp/tests/fixtures/deepseek_resource_projection.json)
additionally compare all three operations, omitted/empty/opaque Unicode cursors,
URI preservation, attribution and binary redaction, including nested metadata and
JavaScript UTF-16 string lengths. The
[reference executor](../scripts/check_mcp_resources_reference.mjs) verifies SHA-256
of the pinned `tools.ts` and `render.ts`, executes those actual functions with
controlled registration/request callbacks, and checks the same canonical values
and parsed model projection as Rust. Rust runs these through a scoped provider
and negotiated MCP duplex connection. Reference callbacks do not execute Cordis,
the upstream scoped registry, SDK or transport. List fixtures without an explicit
cursor have one page; Kirin's bounded automatic pagination remains a documented
extension. The shared cases exposed a previously unredacted nested `blob` object
and a Unicode metadata length mismatch; both are retained as regression fixtures.
The full-service histories below add real Cordis execution for scoped routing and
registration ownership. Integration with upstream agent/programmatic-tool contexts
and broader transport conformance remain open.

Parent rebinding follows the same pinned scope package's
[`bindScopeParent` contract](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/scope/src/index.ts).
`bind_parent` admits one non-global identity's explicit parent, overriding its
implicit prefix ancestry. Only its returned `McpResourceParentBinding` can
rebind it. Duplicate binds, self-links, cycles through explicit or implicit
parents and binding-capacity overflow leave all state intact. Rebinding updates
existing views and descendants atomically; unchanged parents preserve the cache
epoch. Dropping authority leaves the link intact and does not let another host
claim it. Close rejects all later binding operations. The registry retains at
most 256 links independently of provider capacity; a boundary test exercises a
256-link chain with an implicit descendant. An accepted negotiated duplex read
keeps its selected provider while subsequent checked reads follow the new parent.
As upstream requires, the privileged host must uphold the blank-session contract
before reparenting a session; the resource registry cannot inspect its history.

An independent transitive-closure model checks 96 histories of up to 72 mixed
register/dispose, initial bind, rebind, authority drop, read/cancel and close
commands. Every step compares six caller views and two server names (an emoji and
a private-use BMP character), exact guidance name order and the selected
registration's literal instruction body, catalogs, epochs, selected-provider traces and errors without ancestor fallback.
This is ephemeral registry state, not a persistence boundary. No counterexample
was found. Three [shared histories](../crates/kirin-mcp/tests/fixtures/deepseek_resource_parents.json)
also run against the actual pinned parent-link functions, `NamedEntries` and
`ScopedLayers.merge`, using the
[reference executor](../scripts/check_mcp_resource_parents_reference.mjs) with
SHA-256-verified `scope/src/index.ts` and `scope/src/store.ts`. Run it with Node
24 and `--experimental-vm-modules`; parameter-property transformation is needed.
It uses controlled Cordis context/effect adapters, so it does not execute the
Cordis runtime, full resource service, SDK, transport or asynchronous teardown.
The shared cases cover descendant migration, shadow removal, ancestor
restoration, cyclic/duplicate rejection and authority-drop persistence. The new
full-runtime executor below also runs these same three histories without the
controlled context/effect adapters.

Seven shared histories now execute the actual pinned Cordis runtime, native-mode
`ToolRuntime`, `SystemPrompt`, `McpResourceRuntime` and client's
`registerServerContext` together. The
[full-runtime executor](../scripts/check_mcp_resource_runtime_reference.mjs)
runs the three parent histories above plus four
[resource lifecycle histories](../crates/kirin-mcp/tests/fixtures/deepseek_resource_runtime.json)
shared with Rust. Each new lifecycle history checks all five callers' tool names,
visible server names in guidance, canonical read values and exact selected-provider
request traces. Upstream checks additionally cover the original caller's
`ToolExecution.agent` identity and tool schemas in the actual model-facing prompt
assembly. Catalog assembly and registry changes must not issue resource requests.
The Unicode history carries explicit expected server-name arrays for all five
callers through shadowing, ancestor restoration, reparenting and disposal. It
also checks names containing quotes, a backslash and template-like text. This
exposed Rust's UTF-8 ordering of supplementary characters differing from the
reference's JavaScript UTF-16 ordering; shared guidance rendering now uses the
latter for both scoped resource providers and connected MCP servers. A real
in-process SDK connection test covers the connected-server path without issuing
resource requests. The same histories now compare each visible server's exact
literal instruction body through shadowing, disposal and reparenting. The
reference uses the actual client registration function and real prompt assembly;
rejected duplicate admission is probed directly at the actual resource registry
boundary because Cordis injection callbacks report failures asynchronously.
The actual `SystemPrompt.renderPrompt` now records 190 byte-exact MCP contributions
for these seven histories, including every caller at each check and after disposal.
The deduplicated [snapshot fixture](../crates/kirin-mcp/tests/fixtures/deepseek_mcp_prompt_snapshots.json)
is consumed by both native history tests and the actual-runtime executor. Ordinary
reference runs verify every snapshot and reject unused or changed snapshots;
`KIRIN_UPDATE_MCP_PROMPT_SNAPSHOTS=1` explicitly regenerates it from the verified
actual sources. The MCP resource heading, escaped JSON names, blank-line separators,
UTF-16 ordering of server body sections, literal template syntax and empty-section
omission now match. This exposed and fixed Rust's former one-line heading,
single-newline joins and UTF-8 body ordering. The mutable-ancestry PBT also compares
the whole MCP contribution after each command against its independent graph model
(96 histories, up to 72 commands, two names with different UTF-8/UTF-16 order).
These snapshots select MCP sections from a real assembly; other first-party
sections, middleware and their positions in a complete agent prompt remain outside
this comparison.
Explicit calls cover all three methods, omitted/empty/opaque Unicode cursors,
literal resource URIs, missing providers,
provider failure without ancestor fallback, duplicate registration and stale
registration disposers. Real Cordis scope disposal is compared with disposal of
that scope's exact Rust registration handles. A controlled pending read retains
its selected provider after reparenting and owner-scope disposal, while new reads
use the new branch. New lifecycle histories end with empty catalogs and guidance
on both sides. These tests
exercise registry mechanics; the host still owns the blank-session precondition
for actual session recomposition.

Scoped Rust providers can contribute `McpServerInstructions::try_new` values,
which enforce the 32,768 UTF-8 byte bound before construction. A resource-only
provider defaults to empty instructions. A view snapshots only its visible
providers, releases topology and registry locks, then reads each server's current
body and enforces the aggregate bound. An empty child body still shadows its
ancestor, and a provider error propagates without fallback. Connected and
reloadable adapters select the exact registered server from the hub rather than
exposing other servers' instructions. SDK tests cover this isolation, live
configuration replacement and namespace removal; separate tests cover literal
text, empty-body shadowing, errors, byte limits and reentrant callbacks. These
changes refresh body snapshots during prompt construction; they do not add
resource I/O to prompt assembly.

A configured server without a published generation contributes an empty body,
including pending optional/background startup and exhausted recovery. Its scoped
resource registration remains visible. A namespace absent from the configuration,
including one removed by reload, still returns an error; this distinction does
not silently admit unknown servers. The startup HTTP model now also checks scoped
bodies after every availability, whole/differential apply, remove and observe
operation: 64 generated histories of up to 24 operations, with an independent
configured/visible-state oracle. This covers live in-memory adapters and actual
local HTTP transport, without a durable persistence boundary. No new PBT
counterexample was found. Explicit startup tests cover both optional and background
modes reaching their first successful publication.

The ten shared legacy/modern stdio recovery histories also check scoped bodies at
initial publication, every held replacement discovery, success, disabled recovery,
exhaustion and registry close. The reference runner now connects the actual
supervisor/SDK handle through the actual `registerServerContext`, scoped resource
service and `SystemPrompt` assembly. It checks that the current body is consumed,
an empty body does not remove resource registration, and child instructions stay
out of the global prompt. Source loading reuses the same strict resource/prompt
graph verifier.

All 140 shared HTTP histories now check the same scoped publication contract
through the actual supervisor/SDK and real prompt assembly. The Rust runner
registers its live `McpTools` adapter in a child scope and observes both that scope
and a descendant; parent and sibling scopes see neither names, bodies nor resource
tools. Initial and replacement discovery are held behind file barriers: the
resource registration remains visible with an empty body until the generation
publishes. RPC/HTTP errors, resumed requests, retry exhaustion on a standalone
notification stream, cancellation and disposal check the expected retained or
withdrawn body. A snapshot is also taken with a resumed request pending before
cancellation/disposal. Removing the scope's provider clears resource names, bodies
and tools. The reference assembles child and descendant prompts asynchronously;
these are controlled connection-state observations, not an arbitrary concurrent
ancestry mutation model. The Rust shutdown path releases scope ownership before
consuming the hub, whereas the reference first disposes its shared connection
handle and then its registration. The reference now renders the entire selected MCP
contribution and compares its exact heading, separators and current literal body;
the native runner compares that same text without trimming. Concurrent
ancestry/recovery behavior and positioning among other prompt contributors remain
open comparisons.

The executor checks SHA-256 of all 60 actual TypeScript modules and the LLM
package's `package.json` against the
[source manifest](../scripts/fixtures/deepseek_mcp_resource_runtime_sources.json)
before evaluation, rejects unknown imports and requires the executed dependency
graph to match the manifest. The three Node builtin namespaces
are actual native exports. Cordis, scope, schema, tools, prompt and resource service
code are not replaced. External resource providers supply controlled requests and
results; these histories do not execute the MCP SDK or network transport. The
compiler is externally supplied TypeScript 6.0.3, matching the pinned upstream's
compiler family, because its decorators require transformation. To reproduce,
download each manifest source/data path from its recorded upstream commit while
preserving directories, install `typescript@6.0.3` outside the repository, then run:

```sh
node --experimental-vm-modules scripts/check_mcp_resource_runtime_reference.mjs \
  /path/to/upstream /path/to/typescript/lib/typescript.js
cargo test -p kirin-mcp --test resource_parents --test resource_runtime
```

Joint skills/resource ancestry now has a shared Rust host boundary:
`ScopeTopology::try_new` validates the link budget before construction, and both
registries accept it through `try_with_topology`. Parent changes through either
adapter or a host capability use one topology transaction. Existing views follow
the same ancestry, while registrations remain owned and disposed independently.
Duplicate binding authority, cycles and foreign-topology capabilities fail without
publication; dropping a capability retains the link. Closing an MCP registry
retains links used by its skills peer. Every adapter mutation advances the common
epoch, so stale collections and in-progress skill loads cannot publish or return
old-parent data. Already accepted resource requests retain their selected provider.
The common epoch deliberately invalidates caches conservatively for unrelated
adapter changes; upstream cache hit counts are not an equivalence claim.

Three [joint histories](../crates/kirin-skills/tests/fixtures/deepseek_joint_scopes.json)
run in Rust and through the [joint reference executor](../scripts/check_joint_scopes_reference.mjs).
They cover global/ancestor/local shadowing, changes through each adapter and the
host, cyclic and duplicate parent rejection, dropped binding authority, and
independent skills/resource disposal after reparenting. The executor runs actual
`SkillRegistry`, `McpResourceRuntime`, `ToolRuntime`, `SystemPrompt`, scope and
Cordis together, checks skill catalogs and bodies plus real resource execution,
and verifies provider cancellation on real owner-scope disposal. Its
[manifest](../scripts/fixtures/deepseek_joint_scope_sources.json) pins all 60
executed TypeScript modules, the LLM package JSON, and the three real Node builtin
namespaces. The source validation and compiler requirements are the same as the
full-runtime executor above. External providers are controlled fixtures; no MCP
transport or SDK runs in these histories. A negative experiment that made the
actual skill registry ignore caller ancestry failed the first joint visibility
check; only a temporary source tree and its temporary manifest were changed.

The [Rust joint tests](../crates/kirin-skills/tests/shared_scopes.rs) also compare
64 independently modeled histories of 1–80 commands against both adapters after
every command. Commands mix host/skills/MCP binding, reparenting, duplicate
registration, independent disposal, dropped capabilities and observations. Each
step checks rejection types, common epochs, skill bodies, resource visibility and
actual selected-provider execution through in-memory public adapters. A separate
controlled async interleaving proves stale skills loading fails while an accepted
resource request survives reparenting and registration disposal.

The [`kirin-runtime` host boundary](../crates/kirin-runtime/src/lib.rs) now provides
checked `ScopedRuntime::try_new` and `try_scope` construction, shared routing and
bounded registration ownership. A context owns its registrations even after its
returned disposer capabilities are forgotten. Reparenting changes lookup ancestry
without transferring lifetime ownership. Scope clones share ownership; explicit
close or final drop removes exact registrations without closing shared registries.
Old disposer/invalidation capabilities cannot remove a same-name replacement,
including replacements in the same owner. Closing rejects new admissions and joins
previously accepted registration/removal, rolling back a publication that loses
the close race. Adapter calls, destructors and completion wakeups run outside the
owner mutex. Explicit close awaits the same terminal result for every caller;
cancelling a waiting caller cannot strand synchronous adapter cleanup.

Two additional [shared ownership histories](../crates/kirin-runtime/tests/fixtures/deepseek_owned_scopes.json)
run against both the Rust owner and actual pinned Cordis scopes through the joint
executor. They check both adapters' visibility and execution after forgotten
disposers, reparenting, repeated owner disposal and rejected late registration.
An additional actual Cordis probe claims a raw disposer first, then confirms that
two `Scope.dispose()` calls join its suspended teardown. Cordis invokes effect
disposers in reverse order and joins their asynchronous work. Native Rust
registrations have synchronous cleanup; asynchronous host effects are covered
separately below. The [controlled tests](../crates/kirin-runtime/tests/ownership.rs)
verify reverse registration removal, reentrant provider destructors, concurrent
close joins, a previously claimed individual removal, cancelled waiters, and
separate skill-read versus accepted-resource-request lifetime behavior. The Rust
skill read rejects stale results even if its provider ignores cancellation; the
reference history checks the upstream provider lifecycle signal, not equivalence
of uncooperative provider completion. Sixty-four barrier races exercise registration
against close across both adapters.

An [independent owner model](../crates/kirin-runtime/tests/support/ownership_state_machine.rs)
checks 64 histories of 1–80 commands after every step through the public in-memory
adapters. Commands mix registration, invalid names, duplicate and capacity
rejection, exact disposal, invalidation, forgotten capabilities, close and owner
replacement. The oracle tracks registration identities independently of production
IDs and checks error variants, common epochs, skill catalogs/bodies, resource
visibility and selected-provider execution. Its initial failure exposed an oracle
error that conflated same-owner replacement registrations; the corrected model
retains the shrunk seed, and a focused test covers that contract.

`RuntimeScope::try_child` now adds lifetime-owned child scopes independently of
routing ancestry. Each child consumes one parent budget slot until child closure
finishes; the parent retains children whose external handles were dropped. Parent
closure or final drop closes descendants, including externally retained children.
Explicit close joins already-claimed descendant removals, even if child and parent
waiters are cancelled. Checked construction limits nesting to 64 edges, rejects
closed-parent admission and releases failed admissions without consuming a slot.
Completion removes the exact ownership entry, leaving later same-identity children
unaffected. The ownership tree cannot be reparented; routing remains independently
rebindable.

Two [nested ownership histories](../crates/kirin-runtime/tests/fixtures/deepseek_nested_scopes.json)
bring the joint executor to seven shared histories against actual pinned Cordis,
skills and resource services. They cover recursive closure after routing
reparenting, retained descendants, explicit child closure, replacement identities
and rejected closed-parent child creation. A second actual Cordis probe claims a
suspended leaf disposer and then its child disposer before closing the ancestor;
both ancestor waiters must join the already-claimed work. Rust's
[nested tests](../crates/kirin-runtime/tests/support/nested.rs) check that join
contract for synchronous registration cleanup, reverse teardown, reentrant
destructors, cancelled waiters, budget/depth boundaries and 64 additional barrier
races between descendant admission and ancestor close.

A separate [independent tree model](../crates/kirin-runtime/tests/support/nested_state_machine.rs)
checks 64 histories of 1–80 commands over a fixed four-owner tree. Mixed commands
register both adapter kinds, reject invalid/duplicate/over-budget input, dispose,
invalidate or forget capabilities, close or drop owners, and replace the tree.
Every step checks exact error variants, lifetime cascade, epochs, skill catalogs
and bodies, resource visibility and selected-provider execution. This uses public
in-memory adapters; transport teardown is outside this model.

`RuntimeScope::try_effect` now admits async host setup before executing user code
and owns up to 256 collected cleanup callbacks through its private-field
`EffectSetup` capability. Each admitted effect consumes one owner slot through
cleanup. It requires a current Tokio executor before invoking setup; late and
over-budget cleanup registration is rejected. Setup and ready cleanup start
outside owner/effect locks, allowing reentrant owner closure. Pending setup is
joined before collected callbacks run sequentially in reverse order. Different
effects may finish concurrently; ready cleanup begins in reverse registration
order. An effect remains structurally owned through an individually claimed
cleanup, so subsequent owner/ancestor closure joins that same work. Dropping its
handle does not dispose it, and cancelling disposal waiters cannot cancel its
worker. Final owner drop uses the executor captured at admission even outside an
entered Tokio context. Effects do not change routing epochs.

Two [shared async effect histories](../crates/kirin-runtime/tests/fixtures/deepseek_scope_effects.json)
run in Rust and against actual pinned Cordis via
[the joint executor](../scripts/scope_effect_cases.mjs). They compare late cleanup
collection after close begins, suspended setup and cleanup, two ancestor waiters
joining individually claimed work, forgotten effect handles, exact reverse cleanup
and independent peer lifetime. Together with the seven shared routing/ownership
histories and two raw disposal-join probes, the command below executes real
hash-pinned source rather than a copied lifecycle implementation.

[Controlled Rust tests](../crates/kirin-runtime/tests/support/effects.rs) also
cover rollback after failed setup, setup/cleanup factory and future panics,
continued older cleanup after an error, exact budget release, retained setup
capability rejection, reentrant closure, cancelled waiters across ancestors, and
64 additional admission/ancestor-close races. Detached workers carry completion
guards before they are spawned: executor shutdown releases waiters with
`Error::Integrity`, including tasks that never receive a poll. Hosts must keep
that executor alive until explicit disposal completes to execute all callbacks.
Rust deliberately aggregates callback errors/panics, continues older callbacks
and preserves failure for subsequent effect/owner waiters. Cordis can log or
swallow structural teardown errors and stop a failed intra-effect chain, so error
handling is stronger here rather than claimed equivalent. Rust collects explicit
callbacks; it does not interpret Cordis's full heterogeneous JavaScript setup
return types or provide its plugin framework.

An [independent effect model](../crates/kirin-runtime/tests/support/effects_state_machine.rs)
checks 64 shrinkable histories of 1–80 commands over a root, child and independent
peer. Mixed public commands admit ready or suspended cleanup, dispose or forget
effect handles, close owners, release gates and replace the ownership tree while
stale capabilities remain. Every step checks exact admission errors, retained
budgets, per-effect reverse start/end events, descendant cascade and unchanged
routing epochs. Pending public waiters are deliberately dropped; the model still
requires accepted work to finish after gate release. Setup failure/panic and true
concurrency use the separate controlled tests above.

The CLI now attaches each configured `task`, `run`, `serve` and `mcp` command's
shared runtime to one checked asynchronous effect owner. Cleanup callbacks run in
reverse dependency order: stop and join the MCP configuration observer, cancel
and join active runs, then join MCP connection and filesystem skills shutdown.
Normal completion, command errors and MCP stdio EOF await this cleanup. Dropping
a command future requests the same owned cleanup; errors cannot skip later
callbacks. HTTP Ctrl-C closes invocation admission and joins active runs before
its graceful server shutdown completes.

`Runtime::shutdown().await` permanently closes invocation admission across clones.
It cancels outside the registration mutex and joins accepted detached workers,
including mutation read-back and persistence. Cancelling a waiter leaves the work
owned, and concurrent/repeated calls join the same completion. Worker panic or
executor shutdown, even before first poll, records stable `Error::Integrity`.
Ordinary invocation failures still belong to their invocation; they do not turn a
completed shutdown into an integrity failure. Library hosts explicitly call this
API; merely dropping their last external runtime handle retains detached behavior.

[Lifecycle tests](../crates/kirin-cli/tests/shutdown.rs) exercise 64 shrinkable
histories of 1–60 commands over three aliasable runtime handles: invoke, invalid
invoke, shutdown, clone and replacement. An independent model predicts exact
admission errors and compares every generation's persisted user history after
each step, including orphaned/replaced generations. Separate controlled tests
cover 64 simultaneous admission/shutdown races, forgotten streams, multiple
sessions, panicked workers and an executor stopped before first poll. The existing
[mutation regression](../crates/kirin-cli/tests/runtime.rs) now cancels a shutdown
waiter during a blocked write and requires its read-back and checkpoint to finish
before a second shutdown returns. Binary-module tests exercise command success,
error, worker panic and dropped-future cleanup with real skill files and both
observers enabled. A real HTTP CLI subprocess verifies that Ctrl-C returns a
cancelled result, persists its checkpoint and releases the listening socket before
exit; a held real HTTP discovery test verifies explicit monitor stop joins its task
without late publication. These are Rust host integration tests, not additional
shared upstream comparator histories. The retained PBT seed minimizes to one
invocation: it exposed the test adapter echoing injected harness context instead
of its task prompt; that adapter was corrected before replaying the seed and all
64 histories.

Per-session adapter composition now reaches actual invocation through
`kirin_cli::Runtime::try_new_scoped` and `register_session`. The host prepares a
model, toolbox and optional skill source, then publishes the checked set under
one admission lock. Host identity and persistence are fixed, missing bindings
fail closed before store access, duplicate registrations conflict, and capacity
is checked at publication. Exact weak registration handles cannot retain a
runtime or adapters, remove replacements, or delete durable history. Accepted
runs retain their selected set while subsequent admissions observe replacement;
the existing same-session run exclusion and cancellation-safe shutdown apply.
Shutdown removes all bindings and releases adapters outside the admission lock.
Concurrent shutdown callers join that release, including a blocked final
destructor; a release panic persistently fails shutdown with `Error::Integrity`.

The [integration suite](../crates/kirin-cli/tests/session_composition.rs) uses
actual `RuntimeScope` skill/resource views in Engine calls, checking same-named
providers remain isolated between sessions and that closing one scope leaves its
sibling usable. It also checks shared-store host isolation, validation rollback,
replacement during an accepted run, destructor/callback reentry, joining a
blocked final adapter release before shutdown completes during normal completion
and panic unwinding, concurrent shutdown joins and persistent release failures,
and 64 controlled same-session publication races. Worker completion includes
release of its retained adapter reference before the shutdown join completes;
host-held adapter references keep their own lifetime.
The independent
[history model](../crates/kirin-cli/tests/support/session_composition_model.rs)
generates 64 histories of up to 64 register, dispose, drop and invalid operations,
observing invocation outputs and committed checkpoints after every operation.
These are Rust host integration tests, not shared upstream session histories.

The pinned upstream
[agent factory contract](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent/src/index.ts)
awaits unpublished setup and its optional final publication commit, with rollback
and paired creation/disposal announcements. Kirin additionally provides
`Runtime::try_prepare_session`: a checked bounded reservation, unpublished awaited
setup, complete adapter validation and atomic publication. Each preparation owns
an isolated `RuntimeScope`. Failure rolls back before `ready` reports failure;
disposal/final handle drop closes admission and cancels/joins accepted runs before
scope cleanup. Host shutdown cancels preparations and joins setup plus rollback;
cleanup failure is sticky. Setup must finish cooperatively. The preparation keeps
its exact slot through cleanup, so stale handles cannot affect a replacement.
Direct setup-scope closure synchronously revokes exact host admission and requests
cancellation, then joins setup, commit and accepted runs before provider cleanup.
An internal first closure barrier protects subsequent user barriers. Setup and
commit can request closure with `request_close` and return; they must not await
the disposal that joins them. The scope has 255 user ownership slots plus its
internal barrier. `preparation.dispose` joins release of the reserved host slot.

`try_prepare_session_in(&parent, ...)` and
`try_prepare_durable_session_in(&parent, ...)` additionally let a caller-owned
`RuntimeScope` own the entire preparation. One parent effect slot is admitted
before any setup or backing-store acquisition. Parent closure/final drop revokes
exact host admission, requests cancellation, and joins setup, accepted runs,
scope cleanup, backing lease release and host-slot removal. Preparation disposal
joins release of the parent slot as well. The parent effect retains completion
without retaining the public preparation lease, so final preparation-handle drop
still requests cleanup. Closed/full parent rejection releases host admission;
cleanup failure remains sticky in parent and host shutdown. Ownership leaves the
session's independent Skills/MCP registries and routing unchanged. This follows
the pinned upstream factory's `ownerCtx` lifetime, separate from its optional
`parentAgent` registry ownership, implemented separately below. The upstream
`parentAgent` option does not establish Skills/MCP provider ancestry.

The [parent ownership tests](../crates/kirin-cli/tests/support/parent_preparation.rs)
cover blocked setup rollback, sibling isolation, exact bounded admission, stale
receipts, final parent/preparation drop and repeated failed cleanup. The
[durable parent tests](../crates/kirin-cli/tests/support/durable_parent.rs) block
accepted loads/saves and physically pause a real FileStore lease's destructor
after the session scope has closed. Parent disposal stays pending, another
FileStore remains excluded, and lease-release panic propagates after ownership
is released. The independent preparation model also generates parent closure
and replacement alongside publication/disposal commands, checking actual
invocation visibility and durable answers after every command. These Rust
tests do not establish shared upstream factory conformance.

`PreparedSessionAdapters::try_with_lifecycle` installs one optional
`SessionLifecycle` host adapter, rejecting duplicate attachment. The host binds
each event to its exact admitted `SessionRef`; `scope()` derives from this private
reference instead of duplicating identity fields. Retained events distinguish
same-name replacements, foreign hosts and durable adoption even after registry
detachment, without retaining host/adapters/lease/preparation ownership. Checked
scope metadata and the `Prepared`, `Created` or `Resumed` source accompany ordered
`SessionCreated`, `AgentCreated`, `AgentDisposed`, `SessionDisposed` callbacks.
Initial durable creation is saved before the first notification. Entries are
inserted before creation callbacks, but invocations return Conflict until all
creation callbacks finish and `ready` succeeds. Every creation callback begun,
including an error/panic or a cancellation during its accepted await, receives
its paired disposal after accepted runs, scope cleanup and backing lease release.
Failure before any notification invents no disposal event. Partial session-only
announcement receives only session disposal. The exact host slot remains held
through all callbacks, so a stale handle cannot dispose a replacement.

This follows the pinned registry's announced-before-dispatch and paired rollback
contract. Kirin additionally awaits disposal callbacks and reports their failures
to preparation/parent/host shutdown, while the pinned upstream `emitDisposed`
contains/logs asynchronous listener failures. A failed disposal callback cannot
skip the next notification; cancellation of a waiter cannot abandon delivery.
Callbacks must finish cooperatively and request closure then return instead of
awaiting their own teardown. The callback adapter remains alive until delivery
completes, including after session scope cleanup. The optional scoped adapter
below adds listener selection; neither adapter persists or replays announcements.
Synchronous `register_session` does not dispatch these notifications.

The [lifecycle tests](../crates/kirin-cli/tests/session_lifecycle.rs) exercise
announcement admission barriers, reentrant host calls, callback factory/future
panics, observer destructor and scope cleanup failures, parent disposal during
creation, abandoned disposal waiters, final handle drop, duplicate adapters,
pre-announcement commit failure, accepted invocation I/O before scope cleanup,
and actual FileStore create/adopt persistence/lease ordering. The independent
preparation model checks per-instance event sequences after every generated operation,
including partial creation failures/panics, parent replacement, stale receipts
and shutdown alongside invocation outputs and stored checkpoints. These tests
do not establish shared upstream factory conformance.

The checked `PreparedSessionAdapters::try_with_commit` builder accepts one
synchronous `FnOnce() -> Result<()>` callback; duplicate attachment is rejected.
After awaited setup, the host rejects foreign preparation results, revalidates
adapters and checks cancellation before calling commit while still unpublished,
outside host locks. It revalidates the resulting adapters, then checks closure
and cancellation again under the publication/admission lock. Error or panic
joins scope rollback before reporting failure; cancellation during commit joins
the callback and cleanup without late publication. Compensation for external
mutations belongs in scope cleanups registered before those mutations. This is
a local publication boundary, not an atomic external storage transaction.

`Runtime::try_prepare_durable_session` additionally obtains backing store write
ownership and loads/validates create/adopt admission before unpublished setup.
A detached checked checkpoint is available to setup; creation stages revision
zero with its binding. Only successful setup, final commit and adapter validation
allow the initial creation save. Adoption repairs interrupted started/unstarted
tool calls, then supplies missing step/turn boundaries in the checked latest-turn
journal, commits only when changed, and exposes the committed revision before setup. It preserves approval
and local-result waits, bindings, turn count and other state, without dispatching
models or tools. Admission mismatches never repair. Repeated repair is a no-op;
a later setup/commit failure retains an already committed repair. Cancellation
observed after loading skips repair; an accepted repair save is joined even when
publication is subsequently cancelled. This follows the pinned upstream
[resume ownership/repair/setup ordering](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent-loop/src/index.ts#L852-L930);
Kirin recovers checkpoint tool state and a bounded latest-turn journal rather
than reconstructing an arbitrary upstream event log. Ordinary invocations inherit the checked admission.
Disposal joins accepted runs and scope cleanup before releasing backing ownership,
including idle sessions and separate FileStore instances, and retains history.
An accepted save is joined on cancellation; durable data can survive a cancelled
publication. This follows the pinned upstream factory's persistence-before-publish
boundary without claiming an atomic disk/external-effects transaction.

The [preparation integration suite](../crates/kirin-cli/tests/session_preparation.rs)
checks reservation/conflict/capacity, unpublished setup, reverse rollback, checked
result identity, revalidation before publication, setup factory/future panics,
cleanup panic aggregation, cancelled disposal waiters, final handle drop, stale
handles, executor shutdown and failed-run teardown. One test blocks an actual
checkpoint load: disposal keeps the scope alive until that accepted operation
finishes, both through the preparation handle and direct scope closure. The
[scope closure tests](../crates/kirin-cli/tests/support/scope_closure.rs) block
awaited setup and synchronous commit to verify providers remain registered until
they finish. Sixty-four controlled scope/publication races check exactly one
cleanup, at most one commit, revoked admission and unaffected replacements.
The [runtime barrier tests](../crates/kirin-runtime/tests/closing.rs) check FIFO
order, factory/future panic and error aggregation, completed-future destructor
panics on both immediate and suspended paths, checked capacity/executor
requirements, final owner drop, ancestor joins, cancelled waiters and executor
interruption. The [provider integration](../crates/kirin-cli/tests/support/prepared_providers.rs)
registers actual scoped Skills and MCP resource providers in the publication
commit and exercises them through Engine, with sibling isolation and automatic
scope disposal. The [commit tests](../crates/kirin-cli/tests/support/preparation_commit.rs)
check unpublished visibility, exactly-once execution, reentry outside locks,
failure/panic rollback, duplicate attachment, cancellation before/during commit
and post-commit adapter revalidation. Foreign results never execute their commit.
Sixty-four controlled commit/publication/shutdown races each join exactly one
cleanup and execute commit at most once. These are local Rust histories, not
replayed upstream factory histories.

An independent [preparation history model](../crates/kirin-cli/tests/support/session_preparation_model.rs)
generates 64 histories of up to 64 start, complete/reject, dispose, direct scope
closure, stale handle/scope disposal, invalid and shutdown commands, including
setup rejection, commit rejection/panic and successful commits. It predicts
logical visibility and capacity, then observes actual invocation outputs and MemoryStore checkpoints after every command,
including absence of writes for unpublished sessions. It models sequential host
composition; it does not prove external transport rollback or crash durability.

The [durable preparation suite](../crates/kirin-cli/tests/durable_preparation.rs)
creates and reopens actual FileStore history through separate store instances,
checks admission failure before setup, staged creation, setup/commit/save failure,
lease retention through rollback, cleanup failure, backing-lease destructor
panic on rejected admission, and competing host creation. The
[recovery tests](../crates/kirin-cli/tests/support/durable_repair.rs) check actual
FileStore repair before setup, preservation through setup/commit failure,
approval/local waits, immutable old revisions, repeated adoption and competing
adoptions that commit one repair. Controlled load cancellation skips repair,
accepted repair-save cancellation joins persistence, and failed repair saves
leave the original history without dispatching setup.
Controlled blocked loads and saves verify cancelled disposal waiters and direct
scope closure join accepted I/O without late publication. Successful accepted
saves survive cancellation without an invoked turn. The existing provider suite
also executes actual scoped Skills and MCP resource calls through bound durable
invocations, including sibling isolation and automatic cleanup.

An independent [durable history model](../crates/kirin-cli/tests/support/durable_model.rs)
generates 64 histories of up to 48 create/adopt, failed setup/commit, invoke,
dispose, stale-handle disposal, host restart and offline interrupted-checkpoint
fixture commands across two hosts and three identities. The fixture writes valid
started/unstarted tool batches through the public store only while unowned.
After every command it checks setup dispatch, actual stored
turns/bindings/messages/pending calls, unchanged heads on admission rejection or
no-op, committed recovery even when later setup fails, immutable earlier revisions
and exclusive backing leases. This MemoryStore model and separate FileStore race
tests do not establish process-crash or shared upstream factory conformance.

This is a Rust host composition transaction, not full upstream factory parity.
The optional upstream `parentAgent` relation is represented by the checked
`PreparedSessionAdapters::try_with_parent(&SessionRef)` builder. Host-local
`get_session`, `sessions`, `root_sessions` and `is_session_owned_by` queries use
exact publication identities and preserve publication order. Detached parents
continue to identify live children; neither parent replacement nor durable
session identity retargets ownership. Foreign-host references and duplicate parent
attachments are rejected. References retain neither the host nor adapters or
preparation ownership. Registry visibility begins before creation callbacks and
ends after joined cleanup/physical lease release, before disposal callbacks.
Synchronous registrations are roots and detach with their registration or shutdown;
shared-adapter hosts have no published agents. This follows the pinned
[AgentRegistry](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent/src/index.ts)
`get`/`list`/`roots`/`isOwnedBy` identity semantics rather than implying provider
inheritance. The [registry tests](../crates/kirin-cli/tests/session_registry.rs)
cover exact generation/host identity, detached owners, durable resume without
inherited ownership, publication/cleanup visibility, real FileStore lease-release
ordering and independent 64-history models of up to 64 public commands. The model
also checks each generation's lifecycle event identity, order and exact count after
every command, including duplicate starts, stale closes, replacement and shutdown.
It reloads each checkpoint after every command to check that these process-local
operations never create durable history. Focused tests retain events across two
generations in each of two hosts and prove host/store/model release; lifecycle
tests also cover partial rollback, callback panics and real FileStore adoption.
These
Rust tests do not establish shared upstream factory/registry conformance.
`ScopedSessionLifecycle::try_new` now adapts a common-runtime anonymous listener
registry to these notifications. It validates the subject's runtime identity,
uses live topology to select global/ancestor/exact listeners, and captures them
in overall registration order for each event. The selected callbacks remain
accepted across concurrent removal; subsequent events see registry/topology
changes. Creation is serial and stops on failure. Disposal catches each callback
factory/future panic or error independently, awaits the remaining observers and
reports sticky failure. Views retain routing identity, not scope ownership.
Listener registration and exact removal use existing `append_value` and
`ScopeRegistration` capabilities, with shared owner/registry bounds.

This follows the upward filtering contract in the pinned
[scope carrier](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/scope/src/index.ts).
Manual `ScopedSessionLifecycle` composition lets the host explicitly select a
routing subject. Automatic composition instead uses a checked
`SessionLifecycleRegistry` with `Runtime::try_new_scoped_with_lifecycle`:
`setup.try_adapters` installs dispatch on the preparation's actual owned scope,
and `setup.try_listen_lifecycle` registers at that same exact subject. Global
listeners use `registry.try_listen`. Unique root subjects are allocated for each
preparation across hosts, replacements and durable create/adopt, without consuming
permanent explicit topology bindings. Configured hosts retain global listeners;
local listeners are removed with preparation scope cleanup before disposal
announcements, while already accepted snapshots finish. An automatic dispatcher
cannot be replaced with `try_with_lifecycle`. Listener/owner bounds remain checked.
Lifetime parents and registry ownership metadata do not select routing ancestry.

This follows the pinned
[agent constructor](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent-loop/src/agent.ts#L113-L122),
which constructs dispatch and a fresh scope from the agent instance, and the
[dispatcher](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent/src/dispatch.ts),
which binds the event carrier to that instance. Kirin also binds event metadata to
an exact host-issued `SessionRef`. This covers automatic lifecycle routing;
general Cordis event middleware and shared executable lifecycle conformance remain
outside this adapter.

The [scoped lifecycle tests](../crates/kirin-cli/tests/scoped_lifecycle.rs) cover
routing/rebinding, registration order across layers, foreign subject rejection,
exact stale removal, owner release during an accepted dispatch, and callback
errors/factory panics/future panics without disposal starvation. An independent
64-history PBT generates up to 32 append/remove/close/replace/rebind commands,
checks all four routing subjects after each command and reloads the actual
MemoryStore to ensure process-local notifications create no durable history.
The [automatic lifecycle tests](../crates/kirin-cli/tests/automatic_lifecycle.rs)
cover cross-host/sibling/replacement isolation, capacity validation and reclamation,
stale receipts, setup and creation rollback, 260 same-name replacements, accepted
dispatch across scope closure, parent-owned lifetime and real FileStore create/adopt.
The registry history PBT runs each of 64 generated histories through both manual and automatic dispatch,
checking local generation isolation alongside exact global event counts and actual
checkpoint reloads after every command. Generic session event-log recovery remains open.

Durable adoption commits interrupted-tool and latest-turn boundary repair before
setup. The checked `RunJournal` accepts only one positive turn and consecutive
paired steps, rejecting mismatched turns, gaps, duplicate starts/ends, events
after turn end and more than 10,001 steps / 20,004 boundaries. It is optional for
old checkpoints and must match the checkpoint turn when present. Engine admission
saves turn/start; each step/start must commit before the model can dispatch,
including finalization. Ordinary finish commits the step/end and turn/end with
its resulting checkpoint. Tentative observer closures after a failed store write
do not close the durable journal.

Under exclusive session ownership, recovery repairs uncertain tools first,
then closes an open step with unknown usage and its turn with `interrupted`.
Already closed steps keep their reported usage; balanced journals are unchanged.
Direct engine invocation commits a recovered previous turn in its own immutable
revision before admitting a replacement. Live cancellation/budget repair uses
`repair_interrupted_tools` and leaves its owned lifecycle open until normal finish.
This follows the pinned upstream [missing-boundary recovery scenarios](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/session/src/repair.ts#L38-L88).

The [journal contract tests](../crates/kirin-core/tests/run_journal.rs) cover
turn-only, open-step, known-usage, already-closed, invalid-prefix, maximum-capacity
and legacy scenarios. Their 64-case command PBT mixes up to 64 append/recovery/reload
operations, checking an independent model and actual MemoryStore reload after
each command. The existing failure/resume PBT tracks recovery revisions and
immutable history; controlled dropped-model and failed-step-write tests check
that a model observes its committed step/start and cannot dispatch after a
failed start write. A failed replacement admission preserves the recovered prior
turn as its own revision. Real FileStore durable preparation tests cover both
journal-only prefixes and interrupted tools with open steps, requiring repair
to commit before setup, survive setup/commit failure, and remain a no-op on
repeated adoption. A bounded latest-turn journal does not establish generic
session event-log persistence, attachment/branch export, or full upstream log
reconstruction conformance.
Configured CLI commands still use shared adapters. A general plugin framework, broader agent/session recomposition, programmatic-tool
modes and transport/disconnect interleavings remain acceptance work. Generic provider adapters and custom host effects still
own any work they start outside the joined filesystem and MCP adapters.

Typed named host values now use `ScopedRuntime::try_registry::<T>` and
`RuntimeScope::register_value`, sharing the existing skills/resource ancestry,
publication epoch, owner admission budget and recursive cleanup. Construction
checks registry capacity; registration rejects invalid names, same-layer duplicates
and foreign runtime ownership before publication. Stable snapshots preserve global
then ancestor insertion order, with nearest shadows retaining the first name's
position. Exact disposal does not remove replacements, and views do not keep an
owner alive. Returned `Arc` values and snapshots remain usable after removal;
cleanup joins a destructor released by removal, not externally retained values.
Destructors run outside locks, and destructor panic records stable owner failure
while older registrations still close.

Two [shared named-registry histories](../crates/kirin-runtime/tests/fixtures/deepseek_scoped_values.json)
run in [Rust](../crates/kirin-runtime/tests/values.rs) and through the
[actual reference executor](../scripts/scoped_value_cases.mjs), reusing the
60-module hash-pinned dependency graph above. The reference executes real
`NamedEntries`, `ScopedLayers`, parent bindings and Cordis ownership. It checks
ordered shadowing, sibling isolation, duplicate rejection, stale exact disposers,
forgotten handles, snapshot retention, independent routing versus lifetime parents,
recursive owner closure and reclamation of empty exact layers. The fixtures do
not compare Rust publication counters to Cordis notification counts.

An [independent flat-contribution model](../crates/kirin-runtime/tests/support/values_state_machine.rs)
checks 96 histories of 1–80 public operations over four owners. Commands mix valid
and invalid registration, duplicate/registry/owner capacity rejection, exact
disposal, forgotten capabilities, close, owner replacement, parent rebinding and
retained snapshots. Each step compares all four ordered views, name lookups,
retained values and common epochs. Separate controlled tests cover an individually
claimed suspended destructor with cancelled/concurrent close waiters, reentrant
and panicking destructors, and 64 barrier races between admission and close. A
controlled admission-before-close test also verifies rollback when closure wins
publication. A mixed-adapter test checks MCP/skills/value budget and epoch sharing.

Anonymous host contributions use `ScopedRuntime::try_anonymous_registry::<T>` and
`RuntimeScope::append_value`, sharing the named table's bounded storage, exact
publication identity, owner admission and cleanup path. Equal values (including
the same `Arc`) remain independently disposable. Snapshots concatenate global,
farthest-to-nearest ancestor and exact-layer insertion order; values never shadow
one another. Constructors reject capacities outside 1–256, and views and appends
reject foreign runtimes before publication. Removing the last contribution
reclaims its layer, while a stale disposer cannot affect a later append.

Two [shared anonymous histories](../crates/kirin-runtime/tests/fixtures/deepseek_anonymous_values.json)
execute through the real `AnonymousEntries`, `ScopedLayers`, parent bindings and
Cordis context effects in the same hash-pinned reference executor. The
[Rust integration suite](../crates/kirin-runtime/tests/anonymous_values.rs) runs
those histories, identical-Arc registration, capacity and common-budget rejection,
trait objects, retained snapshots, reentrant/panicking cleanup and stable owner
failure. Sixty-four barrier races check concurrent identical-Arc append capacity
and independent exact receipts. An [independent flat-contribution model](../crates/kirin-runtime/tests/support/anonymous_state_machine.rs)
checks 96 histories of 1–80 public operations over four owners, comparing ordered
values, lengths, retained observations and shared epochs after every append,
disposal, forgotten handle, close, owner replacement or parent rebind. Both
registry comparisons exercise the in-memory host boundary.

Named `local_entries()` and anonymous `local_values()` expose fallible live
cursors for a current nonempty exact layer. The cursor follows insertions and
skips removals before its next read; a removed/reinserted name moves to the end.
Draining that layer detaches existing cursors from its replacement generation,
including when they have not yet read any entry. Reading the end also exhausts
the cursor permanently. Shared owners preserve one generation until its last
entry disappears. Each read releases locks before returning; neither the owner
nor individual unvisited values are retained by the cursor. Reparenting does not
change the selected exact layer. Missing layers return `None` without allocation
or publication; this API deliberately offers no iterator over an empty table.

Two [shared cursor histories](../crates/kirin-runtime/tests/fixtures/deepseek_live_values.json)
run in named and anonymous modes (four comparisons) against the actual pinned
`NamedEntries.entries()` and `AnonymousEntries.values()` native iterators. The
[Rust cursor suite](../crates/kirin-runtime/tests/live_values.rs) also checks
exact-layer reads, owner drop, retained-value release, shared-owner generations,
and 64 barrier races between a read and draining/replacing the layer. Each race
permits the old value or exhaustion, never a replacement-generation value.
Both 96-history registry models now mix cursor creation and next reads with
registration, rejection, stale disposal, close, owner replacement, snapshots and
parent rebinding, using independent seen-entry sets and drain/exhaustion flags.
Histories remain 1–80 public operations over four owners, checked at the in-memory
host boundary; they do not prove general plugin or session recomposition parity.

Filesystem skills now expose borrowed, repeatable shutdown on both their provider
and registration guard. Closing admission retains completion receipts for queued
and running discovery, mount preparation, body/reference reads, current and evicted
project observations and invalidation forwarding. A retired mount owns its watches
until each scan and native watcher destructor settles, including partial mount
construction. Dropped waiters do not detach that ownership. Worker panic or stopped
executor records stable `Error::Integrity`; an ordinary failed read does not poison
teardown. `SkillWatch::shutdown` also borrows its guard and joins its exact observer,
blocking scans and watcher destruction. Drop requests cleanup without aborting the
observer. Hosts must keep the original executor alive until completion.

The retained regression first failed because shutdown succeeded with a scan still
queued behind a held blocking-pool worker. Extending that schedule to dispose the
registration also exposed delayed rescan cancellation; caller admission and status
closure now observe disposal promptly while the owner still joins the held scan.
The filesystem cancellation test now
requires shutdown to remain pending after its caller has cancelled, rejects new
lookups, drops the first shutdown waiter and joins completion from two later callers.
A controlled registry-lock test holds a real scan across public project eviction
for both polling and native observation, then requires shutdown to join that retired
mount after a cancelled waiter. Observer status closes before potentially slow
native destruction; joined shutdown still waits for that destruction.
The independent 96-history real-filesystem project model additionally ends every
1–47-operation history with repeated joined disposal, empty mounts and withdrawn
catalogs. Separate completion tests cover accepted cleanup children after close,
cancelled waiters, joining siblings despite failure, normal read errors, panics and
an executor stopped before first poll. These are Rust host/adapter tests, without
new shared upstream teardown comparator histories or non-macOS watcher evidence.

`ReloadableMcpTools::shutdown().await` closes admission, cancels pending preparation
and joins supervisors and SDK transport close operations across current, retired
and partially initialized connections. The completion set spans configuration
generations; accepted tool/resource operations retain their exact provider until
completion. Cancelling a shutdown waiter does not cancel the owned cleanup.
Concurrent and repeated callers can join it again. A failed close, panic or stopped
executor records stable `Error::Integrity`, after other registered cleanup finishes.
The original executor must remain alive until shutdown completes. The synchronous
`close()` remains an admission-only operation.

Transport cleanup owns the first SDK close future, including any join handle
moved out on its first poll. A dropped waiter therefore cannot retry a different
close future and mistake detached work for successful cleanup. Controlled tests
cover cancelled waiters, delayed and failed close, execution outside an entered
runtime and executor interruption before or during cleanup. A retained focused
regression reproduces an interrupted close followed by two joins: the second join
previously polled a completed channel and panicked; it now returns the same failure.
Real HTTP tests hold an accepted retired-generation request and separately cancel
an initializing reload during shutdown. A real stdio executable switches between
two children that ignore EOF and requires both listening sockets to be released
before shutdown returns. Both independent replacement models run 96 shrinkable
histories of 1–31 operations, now including close, shutdown and repeated shutdown,
with revision, discovery, execution and admission observations after every step.
These are Rust host/SDK tests, not new shared upstream lifecycle conformance
histories or a claim that remote HTTP servers acknowledge every session deletion.

```sh
node --experimental-vm-modules scripts/check_joint_scopes_reference.mjs \
  /path/to/upstream /path/to/typescript/lib/typescript.js
cargo test -p kirin-skills --test shared_scopes
cargo test -p kirin-runtime
```

MCP transport configuration is admitted as a complete set before I/O. Validated
private connection specifications hold names, policies, process bindings and HTTP
settings, including a captured bearer value. A real HTTP request observer proves
that invalid later entries, duplicate namespaces and the server-count bound start
no earlier connection; a positive control proves the observer sees valid startup.
The reusable transport factory now drives a generation-owning supervisor. Defaults
match the inspected reference: 500 ms initial delay, 30 s ceiling/stability window,
10 attempts, enabled. Short successes share the outage budget; exhaustion removes
tools and guidance and never restarts itself. A disabled policy retains failing
tools. Each recovered generation publishes tools, endpoint and guidance in one
swap after full discovery; requests are never replayed. Cleanup must confirm closure
within 5 s before another transport starts. HTTP requests and SSE response bodies
share the transport cancellation lifetime, including the SDK bootstrap path.
Server-specific request deadlines now follow the pinned DeepSeek
[client configuration](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-client/src/index.ts)
(`toolCallTimeoutMs`, 60-second default). Kirin admits positive integer milliseconds
through 2,147,483,647 using `McpRequestTimeout::try_new` and checked deserialization.
The CLI exposes `mcp_request_timeout_ms`. Unknown namespace overrides reject the
whole configuration before transport I/O. For resource lists, the existing
whole-operation deadline includes pagination; this bound is Kirin's explicit
policy, not a claim about upstream SDK page timing. Real HTTP tests cover tools
and all three resource operations timing out, remote cancellation, no automatic
replay, successful reuse without reconnect, namespace isolation and accepted
requests retaining old deadlines after reload. Paused-clock duplex tests check
99/100 ms boundaries and two 60 ms pages sharing one 100 ms deadline. CLI watcher
tests check deadline-only changes, explicit-default no-ops and last-good retention
on invalid input. Both independent 96-history replacement models include per-server
deadline changes and exact discovery/revision observations.

Thirty-two shared scenarios execute Kirin and the actual pinned MCP client
SDK 2.2.0 against the same raw JSON-RPC server: eight cases each over stdio and
three Streamable HTTP variants (pending response headers, a pending JSON body,
and a pending SSE body). No MCP server SDK participates. Body cases record that
streaming has begun before explicit cancellation and assert exactly one such
observation, including deadline cases. Each tool call/resource operation times
out or is explicitly cancelled, then returns the exact expected canonical result
on the same connection/session. HTTP POSTs after initialization must carry the
assigned session ID; the optional standalone GET stream returns 405. Both
executions assert two requests, one cancellation
notification targeting the first request ID, distinct subsequent IDs and exactly
one initialize handshake. Tool calls use the pinned DeepSeek `syncTools` bridge;
the 24 resource scenarios invoke the SDK directly. The reference executor checks
the source hash and SDK version; no SDK or transport methods are replaced. The
bridge's unused attachment/schema dependencies throw if reached. SDK 2.2.0 reports
explicit abort as `REQUEST_TIMEOUT`, whereas Kirin returns `Error::Cancelled`;
these tests compare wire effects and preserve that deliberate error distinction.

An additional 36 shared resource/template pagination scenarios execute the actual
SDK 2.2.0 and Kirin over stdio, JSON HTTP and SSE HTTP. Both executions use the same
raw server and JSON fixture, compare full canonical values, exact cursor order,
distinct request IDs and one initialization. Each case runs twice (72 fresh
invocations per implementation), including repeated second-page JSON-RPC failures
that must never publish or reuse a partial result. Empty pages, empty/Unicode opaque
cursors and explicit single-page reads retain their wire semantics. Automatic
aggregation retains first-page `_meta`, including its absence, instead of promoting
later-page metadata. The independent 96-case resource/template graph property now
also generates optional per-page metadata and checks the initial requested page's
metadata on every successful traversal. Its existing 1–70-node graph generator
covers cycles, missing/broken pages and bounded traversal.

Another 48 shared tool-pagination histories run the actual hash-pinned DeepSeek
`syncTools` bridge and SDK 2.2.0 against Kirin's raw wire fixture. Eight histories
run over stdio, JSON HTTP and SSE HTTP, each with legacy and modern negotiation.
Each implementation performs 96 refreshes after 48 initial discoveries. Both
check exact cursor traces, unique list request IDs, initialization counts,
catalog names/descriptions and subsequent raw tool calls. Cases cover replacement,
an empty generation, empty pages, empty/Unicode opaque cursors, first/second-page
JSON-RPC failures and cross-page duplicates, including a duplicate after an empty
page. Rejected refreshes retain every previous tool and its executable binding;
successful refreshes publish the complete new catalog. Modern pages advertise a
60-second private cache TTL: exact repeated request traces demonstrate fresh
discovery rather than an SDK cache hit. The reference runs the real bridge's
duplicate detection and executors with an in-memory registry; unused attachment
and schema dependencies fail closed. This comparison does not replace the
independent bounded-graph PBT or establish notification/disconnect timing parity.
Reproduce with `cargo test --locked -p kirin-mcp --test shared_tool_pages` and
`node --experimental-vm-modules scripts/check_mcp_tool_pages_reference.mjs /path/to/tools.ts /path/to/sdk-project /path/to/shared_tool_pages-binary`.
The script verifies the same pinned bridge source hash as the tool-generation
comparison and requires SDK 2.2.0.

An additional exact-byte boundary test uses retained first-page metadata and
an empty initial page: the completed template model projection, including server
attribution, is exactly 2 MB; both canonical aggregates fit within 2 MB. Both succeed
after removing the consumed cursor before the aggregate byte check; later-page
metadata still cannot replace the first page's metadata or bypass its size accounting.

Ten shared histories (five legacy and five modern) execute the actual hash-pinned DeepSeek
[`startConnection` supervisor](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-client/src/connection.ts)
and `syncTools`, plus actual SDK 2.2.0 stdio transports, against the same raw
server as Kirin. An accepted mutation exits before replying; both sides fail
the call and never replay it. The cases cover successful replacement, a failed
replacement catalog followed by success, a two-attempt outage exhausting and
withdrawing tools/guidance, disabled recovery retaining the failing snapshot,
and disposal while replacement discovery is blocked. File barriers hold every
replacement catalog: the old complete snapshot remains observable before each
release, including after an earlier failed discovery. Success publishes the new
tool descriptions/guidance and a subsequent explicit read returns that generation.
Both runners assert per-generation initialize/discovery/call order, unique request
IDs per transport process, exact call names/arguments and generations, handshake counts, no further
traffic after disposal and released process leases. The disabled/exhausted cases
also stay quiet beyond their next possible retry delay before disposal. A socket
held throughout every child lifetime detects overlapping old/new processes,
including the SDK's automatic legacy and modern negotiation probes. Kirin's three resource
bridge tools are checked separately from the two server-qualified tools; existing
public tool naming, resource-result attribution, canonical wrapping and SDK `_meta` differences are not
asserted byte-equivalent.

The separate shared instruction matrix executes 33 literal fixtures under both
protocols (66 cases) through real connections, the actual supervisor and scoped
prompt assembly. Per-server bodies now match byte-for-byte: Markdown attribution,
ECMAScript `trimEnd` semantics (including BOM removal and NEL preservation),
literal template syntax, missing/empty text, leading/internal whitespace and
32,768/32,769-byte ASCII/multibyte boundaries. Admission follows trimming and
attribution; oversized bodies fail before tool discovery and publish no tools.
Both runners verify process lease release, and the reference also checks body
withdrawal after connection disposal. Both runners now compare the complete MCP
contribution including its heading and blank-line separator, without trimming the
rendered text. The 66 literal cases cover empty bodies and leading/internal whitespace.
This does not establish ordering among non-MCP sections in a complete agent prompt.

Reproduce with `cargo test --locked -p kirin-mcp --test shared_recovery`, then
`scripts/check_mcp_recovery_reference.mjs` using the executable printed by Cargo,
the pinned source root, TypeScript 6.0.3 and an SDK 2.2.0 project as documented in
the README. Supply the five supervisor source paths plus all source/data paths in
`scripts/fixtures/deepseek_mcp_resource_runtime_sources.json`. The executor verifies
the five supervisor hashes, the 60-module resource/prompt graph and both tool versions.
The registry/logger and transport-factory seam are fixtures; that factory constructs
real SDK transports without replacing SDK methods. These histories exercise the
actual supervisor's automatic negotiation with legacy and modern-only servers.
For modern histories, Kirin selects `auto`, both clients perform modern discovery,
never send `initialize`, and send protocol/client metadata with each request.
Tool results retain their established adapter representations; the reference bridge
projects canonical content and structured-content fields without the modern envelope. SDK auto uses a
separate disposable probe process, so its request IDs are checked per process
rather than assuming they are unique across a logical recovery generation.
The stdio histories additionally assemble real scoped prompts as described above.
They do not run the client plugin/configuration admission layer, credential
scrubbing or image admission. The HTTP histories below now also observe scoped
prompt assembly, as detailed in the instruction comparison above.

An additional 24 shared HTTP startup recovery histories run the same supervisor,
`syncTools` and SDK against a raw HTTP fixture also used by Kirin. Six cases are
crossed with legacy/modern negotiation and JSON/SSE responses: an initial HTTP
503, RPC error or malformed catalog followed by recovery; retry exhaustion;
disabled recovery; and disposal while replacement discovery is blocked. File
barriers assert empty tools/guidance throughout incomplete startup generations.
Success publishes a complete catalog and guidance and an explicit read returns
the final generation. Both runners assert handshake counts, exact per-generation
request order, unique request IDs, no mutation calls and no further traffic after
disposal. Modern requests carry self-contained metadata and never initialize.
The reference also checks that `ready` reports the initial failure; Kirin selects
background startup so the recovering hub remains available for observation.

Another 16 shared established HTTP request histories cover an accepted mutation
followed by HTTP 503, invalid JSON or an RPC error, and HTTP 503 with recovery
disabled. Each runs with legacy/modern negotiation and JSON/SSE replies. Both
runners retain the complete catalog/guidance, make exactly one mutation attempt,
and explicitly read the same generation afterward without a new handshake. Exact
call arguments, per-generation request order and unique IDs, and disposal
quiescence are checked against the same raw fixture and actual pinned supervisor.

The pinned supervisor observes generation `onclose`; SDK HTTP POST errors report
`onerror` without closing the transport. Kirin retains its endpoint on typed HTTP
status errors and invalid response errors, while expired-session (404), closed
channel and unknown transport failures still trigger recovery. HTTP 404 recovery
without replaying an uncertain call is an intentional difference from the pinned
supervisor, covered by native session-loss regressions rather than asserted as
shared parity. SSE resumption and notification/disconnect interleavings remain
open comparisons.

The admitted `McpProtocol` enum exposes `legacy`, `auto` and `modern` per namespace
through `McpConfiguration::try_with_protocols` and CLI `mcp_protocols`. Unknown
namespace overrides reject before I/O and invalid mode values fail deserialization.
Effective connection equality includes the mode, so a watched change reconnects
that entry while explicit and omitted auto defaults compare equal. A CLI HTTP
regression checks transitions through legacy and modern and back to omitted auto, unchanged-file
no-ops, and last-good publication after invalid namespace/mode overrides. A native
HTTP matrix exercises omitted auto and all three explicit modes against a modern-only server and a legacy
fixture rejecting discovery, including automatic legacy fallback and explicit-mode
incompatibility. It also verifies tool execution and guidance after negotiation.

Stdio auto/modern negotiation now uses a disposable sibling with suppressed
stderr, tracked owned cleanup and a confirmed exit barrier before starting the
session. Modern sessions adopt the validated discovery through the SDK's direct
peer setup, retaining server guidance/capabilities and self-contained metadata
without another discovery request. Auto permits legacy fallback for a closed or
timed-out stdio probe, a legacy RPC error, malformed discovery or a discovery
result without modern overlap. Explicit unsupported-version errors advertising
incompatible modern revisions fail; a mutually supported revision permits only
one corrective request. Explicit modern never falls back. Cancellation and
unconfirmed cleanup stop the attempt, retaining cleanup ownership.

Nine additional shared stdio cases execute the actual pinned supervisor/SDK and
Kirin with omitted protocol selection against one raw fixture: modern discovery, legacy RPC error, legacy exit,
malformed result, result without modern overlap, legacy-only and incompatible
modern unsupported-version errors, and successful/repeated corrective discovery.
Both runners assert exact probe/session process counts and request sequences,
per-process unique IDs, modern metadata, retained guidance, subsequent tool
results, and no session after failed negotiation. A socket lease detects process
overlap and proves cleanup after disposal. Controlled native tests cover probe
timeout, cancellation joined with cleanup, and unconfirmed cleanup stopping
negotiation while retaining ownership. These fixtures use the same executable
and reference command documented above.

Kirin defaults to auto like the supervisor; the bare reference SDK itself defaults
to legacy. Paused-clock native regressions assert a full 60-second stdio probe
and legacy/modern initialization deadline, matching the SDK default request bound.
A delayed corrective-discovery regression verifies that the second probe receives
a fresh 60-second deadline rather than sharing the first request’s remaining time.
HTTP discovery now uses the same request-bounded exchange over the existing SDK
transport. Every discovery attempt, corrective request and legacy initialization
gets a fresh 60-second deadline. An HTTP discovery timeout fails without legacy
fallback; stdio retains its disposable-probe fallback. Thirty shared raw HTTP cases
exercise both JSON and SSE responses against the pinned supervisor/SDK: modern and
legacy results, malformed discovery results, version/capability/header errors,
HTTP 400/401/403/503 and invalid JSON. Both clients assert exact request sequences,
unique probe/session IDs, guidance, subsequent tool results and quiet disposal.
Paused-clock native tests independently verify delayed modern replies, separate
corrective/initialization deadlines, cancellation during correction and timeout
without fallback. Kirin retains its stricter confirmed-cleanup requirement. Shared
HTTP session-expiry recovery, pagination timing and broader disconnect interleavings
remain open. The full
scoped-resource runtime histories described above exercise provider routing and Cordis teardown
independently of transport.

Server-specific recovery overrides are admitted against the complete configured
namespace set before I/O. Unknown or case-mismatched names, including overrides
without any configured servers, start no transport. A two-server HTTP test checks
that disabling recovery for one server preserves its failed catalog while the
other recovers under the default policy. CLI parsing rejects invalid bounds and
unknown policy fields; omitted recovery configuration retains the existing recovery defaults.

Hosts can explicitly reload an immutable `McpConfiguration` through a shared
`ReloadableMcpTools`. Full preparation succeeds before the publication swap;
failure, cancellation and dropped futures preserve the old set and revision.
Controlled HTTP tests check queued and preparing cancellation, closure preventing
late publication, serialized successful reloads, and accepted tool/resource calls
finishing on retired connections. Independent PBT runs 96 histories of 1–31
operations, checking desired namespaces, endpoint labels, policies, deadlines, guidance,
revisions, stale definitions, cache epochs and exact discovery/execution counts after
every step. Engine read caches are scoped by the published revision even for
identical definitions; regressions check changes during model and tool execution.
The model covers replacement, failed discovery, cancelled/invalid preparation,
closure, joined shutdown and observation; concurrent behavior is tested separately.

`reload_changed` prepares only added or changed entries, retaining unchanged
connections and recovery supervisors. Equality includes admitted transports,
captured credentials, tool allowlists, recovery/startup policies, request deadlines and protocol modes. Identical sets,
reordering and explicit defaults preserve revision/cache epochs. `reload` retains
its full-replacement semantics. Both serialize publication and preserve the old
set on preparation failure, cancellation or dropped futures. An additional
independent PBT runs 96 histories of 1–31 operations for differential updates,
checking exact discovery counts after every operation. Controlled HTTP tests
cover retained connections during failed/cancelled/dropped preparation, in-flight
removal, aggregate instruction limits, resource routing, isolated terminal
withdrawal and recovery of retained supervisors. Cross-server mutation verification
is checked against the complete composition; missing references reject new
configurations, and invalid list-change notifications retain the last valid view.
A wire-level notification barrier checks that preservation and subsequent removal
of the dependent mutation. Ambiguous public tool identities
are rejected across allowlists before transport I/O.

CLI commands can opt into 500 ms configuration polling with `--watch-mcp`, using
per-entry differential updates. Only MCP settings participate in
change detection; malformed/missing files and failed preparation preserve the last
good set and retry unchanged bytes. Input is bounded to 1 MB. Independent PBT runs
48 histories of 1–23 file operations and scans against real HTTP servers, checking
last-good identities, policies, guidance, revisions, cache epochs and exact discovery
counts after every step. Separate tests cover periodic recovery, disposal during
discovery and a spawned executable adding/removing nested stdio tools without
restarting its outer MCP session. Diagnostics omit configuration content and stay
on stderr. `close()` stops new
admission while accepted requests retain their hubs; `shutdown().await` additionally
joins supervisor/SDK transport cleanup, as described above. Shared upstream
lifecycle conformance remains open.

MCP startup modes are explicitly admitted per namespace in the library and CLI.
The inspected DeepSeek client awaits its first handshake/discovery; with
`failOnStartupError: false` it tolerates an initial failure and enters recovery.
Kirin's `optional` follows that behavior. Its default remains `required` for
compatibility; opt-in `background` additionally avoids waiting for that first
attempt. No incomplete initial allowlist or guidance is published. Initial
handshake/discovery failures use the same bounded recovery/closure rules as
established outages. Startup mode is part of differential entry identity and CLI
observation. An unchanged pending/failed entry retains its supervisor; removal,
close and cancelled preparation stop pending work without a later publication.
Atomic configuration acceptance and asynchronous availability are distinct:
optional/background entries can be unavailable in a successfully accepted set.
Cross-server verification dependencies still require a valid complete composed
view; invalid asynchronous compositions preserve the last valid view.

Independent PBT runs 64 histories of 1–24 availability changes, full/differential
updates, implicit/explicit defaults, removal and observations over real HTTP.
After every operation it checks admission outcome, visible tools/guidance, revision,
cache epoch, exact discovery count and actual read dispatch when available.
Controlled tests cover slow/background versus healthy/required startup, initial
missing allowlists, optional first-attempt waiting, disabled/exhausted initial
recovery, cancellation/removal/close during discovery, initial HTTP handshake
failure and CLI file updates. A real stdio child fails its first handshake and
recovers on its second process, with no overlapping socket ownership or mutation.
Shared upstream execution remains unverified.

Remaining implementation areas include shipped remote skill providers. Broader
subsystem comparison remains open.

Provider observations expose bounded, read-only `SkillProviderDiagnostic` values.
Checked construction uses the registration's validated name, layer and nonzero
registry-local ID; same-name replacement receives a different identity. Diagnostics
distinguish partial discovery from all nine core failure categories. Adapter error
strings are discarded rather than retained in snapshots. At most one diagnostic
per visible registration is emitted (1,024 total), in registration order. Complete
cache hits have no provider issues; incomplete snapshots never enter the cache.
Retained observations keep their original issues after recovery or replacement.
Revision churn can produce an incomplete observation without provider issues;
async operation cancellation remains a terminal error with no published snapshot.
Hosts can install `SkillDiagnosticSink` through checked
`SkillLayers::try_with_diagnostics` or `try_with_topology_and_diagnostics` constructors.
The synchronous callback receives each partial/failed discovery attempt, including
engine-driven refreshes, without registry/view/topology locks. Retries can report
issues absent from the eventual snapshot; already reported issues remain observable
if the operation is subsequently cancelled. Successful provider polls and complete
cache hits emit nothing. Concurrent observations can report concurrently. Trusted
sinks must return promptly and not panic; reentrant registry mutation is permitted,
while recursive observation can recurse without bound. Default library constructors
use a no-op sink. The CLI installs a stderr reporter for all its skill providers;
it writes only validated registration metadata and fixed categories, preserves
JSON/MCP stdout, and ignores stderr write failures. This extends upstream warnings
with partial-discovery reports and typed categories; adapter error-message
compatibility is not claimed.

The existing independent cache model verifies diagnostic names/categories and host
report delivery after every operation in 128 histories of 1–95 changes, registrations,
disposals, drops, invalidations, retired-handle invalidations and observations. Cache capacities range
from 0–4 across four caller scopes; the model includes complete cache hits hiding
unannounced provider changes. Focused tests cover sync/async failure categories,
partial candidates, same-name registrations in distinct scopes, replacement IDs,
last-good publication, retained snapshots and the 1,024-registration boundary.
No generated counterexample was found. Callback tests cover reentrant disposal,
shared-topology epochs, cancellation after an earlier report and last-good refresh
retention. An actual CLI child corrupts a skill after startup and verifies safe
stderr reporting while stdout remains JSON lines. The shared actual-runtime
histories below compare failure/partial/recovery behavior using the same commands
and expected views; the Rust runner also checks per-observation host reports.

Async skill lookups use an explicit validated lexical cwd; no process-global cwd is
read or changed. Cache identity includes cwd, scope and registry revision. Async
provider futures are dropped on caller cancellation, operation drop or registration
disposal, and their operation token is cancelled for adapter-owned background work.
Sync adapters in a `SkillView` run on blocking workers whose already-started work
cannot be forcibly stopped; late results never publish. Legacy direct `SkillSource`
implementations use inline sync defaults unless they override the new async methods.
The engine uses the async trait boundary for discovery, activation, resume checks
and references, with cancellation and bounded work/finalization waits. The 128-history
model checks exact provider I/O, complete-cache behavior and last-good publication
after every operation across three cwd contexts; concurrent schedules remain
separate controlled tests. These tests establish local contracts, not shared
cross-implementation conformance.

Skill layers now support host-owned parent bindings as well as default path-prefix
ancestry. `SkillLayers::bind_parent` returns the exclusive non-cloneable
`SkillParentBinding`; dropping it retains the link and never reopens authority.
Bindings retain weak registry references. At most 256 links are retained, independently
of provider and cache capacity. Duplicate initial binding, global-child binding and
cycles through explicit or implicit parents reject atomically. Same-parent rebinding
preserves the revision and notifications; effective changes invalidate complete
caches and strict selections. Existing views and descendants follow the current
chain, while registration ownership remains unchanged. Hosts must uphold the
reference's blank-session recompose contract; the registry cannot inspect retained
session context. This is a library capability, without model or CLI parent selection.

An independent stateful model runs 96 histories of 1–72 public operations across
six views, two providers per layer and cache capacities 0–8. It computes transitive
closure rather than reproducing the production ancestry traversal or depth
comparator. After every registration, disposal, initial binding, rebinding,
capability drop or observation, it checks rejection/no-op semantics, revision,
notifications, visible winner, digest and loaded body. It covers prefix ancestry,
cycles, dropped authority and replacement ownership. Deterministic tests additionally
cover the 256-link boundary and weak lifetime, plus parent changes during asynchronous
discovery and body loading. Old discovery is retried against current ancestry;
old body results fail the default strict revision guard. No generated counterexample
was found. These are in-memory registry tests, without persistence or session migration.

Seven [shared histories](../crates/kirin-skills/tests/fixtures/deepseek_skill_parents.json)
also execute against the actual pinned DeepSeek `SkillRegistry`, scope implementation,
Cordis context/service/fiber runtime, schema and utility dependencies through
[`check_skill_parents_reference.mjs`](../scripts/check_skill_parents_reference.mjs).
All 22 executed source modules are SHA-256 pinned in the
[source manifest](../scripts/fixtures/deepseek_skill_registry_sources.json), and
unlisted imports or changed bytes fail closed. Run with Node 24 and
`--experimental-vm-modules`, supplying a source root containing those paths from
commit `687f282e8625c6b8d11ff58211a90524be2e4317`. No Cordis or service stub is used.
The histories compare cached descendant inheritance, nearest-layer/rank/order
selection, cycle rejection, scope disposal, exact stale disposer/invalidation
ownership, incomplete catalogs and scoped provider failure/recovery. A real Cordis
logger exporter with warnings enabled verifies the failing provider names and counts;
partial observations emit no failure warning. Actual Cordis fiber teardown must abort every
provider lifecycle signal. Kirin adapts scope disposal to disposal of that scope's
registration handles; this does not establish general Cordis plugin parity.
Full agent/session recomposition and changed-body loading without invalidation
remain outside these shared histories. MCP/skills views now reach per-session
Engine invocation in separate Rust host integration tests described above;
upstream session creation/resume transactions are not covered. Kirin's active
package digest/reactivation policy remains distinct.
Upstream cache identity contains the ancestry chain. Kirin instead advances its
global revision on effective parent changes, also invalidating strict selections
and notifying subscribers. The shared histories compare resulting catalogs and
bodies, rather than event counts or intermediate race behavior.

Four [shared invocation histories](../crates/kirin-skills/tests/fixtures/deepseek_skill_invocation.json)
now compare 31 model-origin loads through the actual pinned skill tool,
`ToolRuntime`, `SkillRegistry` and Cordis scopes against Kirin's public async
registry/view API. The histories cover all four model/user policy combinations,
invalid and absent names, a denied local winner with an allowed ancestor,
parent rebinding, sibling isolation, scope disposal, policy invalidation,
loaded-policy revocation, caller cwd isolation and repeated uncached body reads.
Both runners compare the returned body or rejection and the complete provider
body-access trace after every load. A denied discovery policy must prevent body
I/O; revocation in the loaded definition must prevent returning that body.
The Rust runner is
[`invocation_conformance.rs`](../crates/kirin-skills/tests/invocation_conformance.rs);
the actual-runtime runner is
[`check_skill_invocation_reference.mjs`](../scripts/check_skill_invocation_reference.mjs).
All 68 actual source modules and the LLM attribution package data are hash-pinned
in the [source manifest](../scripts/fixtures/deepseek_skill_invocation_sources.json)
at the same commit above. Node built-ins are real namespaces, with no Cordis,
registry or tool-service stubs. Only provider I/O and the host cwd adapter are
fixtures. Run with Node 24 and TypeScript 6.0.3:

```sh
node --experimental-vm-modules scripts/check_skill_invocation_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

These comparisons normalize success/rejection, not error messages: Kirin also
requires loaded metadata and digests to match the selected candidate, whereas
the reference tool checks the loaded model policy. The actual plugin registers
its pre-step listeners, but these histories execute only its model tool; they do
not establish user-gesture, catalog publication, AgentService/session step or
concurrent invocation conformance. Scope disposal maps to disposal of the owned
Rust registration handles. Separate layered-provider PBT runs 96 in-memory
histories of 1–63 registration, disposal, drop, invalidation and observation
commands across four scopes. After every command, its independent model checks
precedence, revisions, both invocation policies and exact body I/O: denied,
missing and stale selections read no bodies, and permitted activations read one.
No generated counterexample was found; this model does not cover persistence.

Direct user prompt gestures have a separate opt-in `invoke_skill_gestures` input
across SDK, CLI JSON, HTTP and MCP. Only the current prompt is scanned; exact
lowercase canonical `/name` tokens must be bounded by ECMAScript whitespace.
Aliases, punctuation, file paths, NEL and information separators remain literal.
BOM and ECMAScript Unicode spaces are recognized. Unknown/user-disabled names
stay prose, permitted selections are deduplicated and merged with explicit
`skills`, and there is no Hermes five-command limit on this path. The validated
`RunInput::try_new`/serde boundary requires a direct prompt for the opt-in;
selection/deactivation conflicts are revalidated before durable mutation.

Seventeen [shared cases](../crates/kirin-core/tests/fixtures/deepseek_user_skill_gestures.json)
exercise the actual registered user-gesture and catalog pre-step listeners via
Cordis waterfall, the real registry and a real empty `Session`, with the same
68-module/data hash manifest above. The host provides only agent data, cwd and
provider I/O. No listener, parser or service method is replaced:

```sh
node --experimental-vm-modules scripts/check_user_skill_gestures_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

The runner verifies first-seen order/deduplication, all four invocation policies,
literal direct input, rejection without body reads, exclusion of external source
kinds and of messages added by a later listener, model-only catalog entries and
instruction placement after catalog/background messages. The Rust engine runs
the same cases through the public validated input and checkpoint boundary,
comparing selected names, user origins, literal input and loaded bodies. Selection
comparison sorts names because Kirin renders active skills in canonical order.
Separate Rust regressions exclude stored user/context messages, retain literal
default prompts and exercise the executable, authenticated HTTP and stdio MCP.

Deliberate differences remain: Kirin defaults to literal prompts and requires the
opt-in; metadata-denied bodies are never read, and loaded policy/digest changes
reject admission rather than silently skipping. Kirin persists active skills and
renders them in system context until deactivation. The reference listener appends
user-role instruction messages to its returned batch. This runner does not execute
AgentService admission, commit the batch into Session, prove catalog replay/update
semantics, or establish whole-session prompt ordering equivalence.

An independent 64-case property generates 1–23 mixed opt-in/literal prompts,
explicit selections, resumes, deactivations, policy/body rewrites and conflicts.
After every operation it reopens the real filesystem checkpoint, checks active
names/origins, turn/message counts and model-visible instructions, and requires
rejections to preserve the complete checkpoint and avoid model calls. It uses an
independent boolean/version model rather than production parsing or digest logic.
A temporary negative control removed BOM from gesture whitespace; the property
failed and shrank to one `Invoke { kind: 2, opt_in: true }` operation. The production
parser was restored, and its regression seed is retained for replay. This is an
intentional mutation check, not a newly discovered production failure.

Durable model-facing catalogs now use validated `Message::SkillCatalog` entries,
not transient system metadata. Before a normal model step the engine commits an
initial nonempty list, replacement after a projected entry change, or empty
replacement when availability disappears. Body-only changes and unchanged
normalized descriptions do not republish. A checkpoint publication fact survives
history pruning; when no catalog remains visible, the next normal step emits a
replacement. A failed catalog commit prevents model dispatch. Active bodies stay
in system context and are never loaded to publish summaries.

Seven [shared histories](../crates/kirin-core/tests/fixtures/deepseek_skill_catalog.json)
with 21 pre-step decisions execute the actual pinned catalog listener, Cordis,
SkillRegistry and Session append/JSON restore/surface replacement:

```sh
node --experimental-vm-modules scripts/check_skill_catalog_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

The runner validates complete raw entries, update flags, no-op publication,
empty replacement, model policy changes, restored history, pruned surface,
ECMAScript whitespace, XML escaping and 500 UTF-16-unit boundaries without body
reads. The Rust interpreter runs the same decisions through Engine and reopens
FileStore after every action. Its pruning fixture removes catalog messages via
validated checkpoint/CAS writes; it does not claim equivalent summarizer text or
Session event-log storage. The reference runner executes actual Session event
append, restore and surface replacement, but not AgentService admission or its
backend persistence.

An independent 64-case property generates 1–23 metadata/policy/body rewrites,
connected/disconnected runs, resumes, catalog pruning and stale revision writes.
Every command reopens the real filesystem store and compares publication facts,
retained entries, turn/user/assistant counts and model requests. Empty-session
resumes and stale writes must preserve the checkpoint. The oracle uses explicit
entry strings and booleans, never the production normalizer or transition code.
Separate tests reject malformed, noncanonical, duplicate, oversized and unknown
serialized entries and verify both model protocols' escaped user-role projection.
The property keeps automatic summarization outside its state model with a larger
history budget; a retained seed exposed that initial oracle-boundary mistake,
not a production catalog defect. A focused regression uses the real
`compact_messages` transform and verifies replacement publication afterward.

Intentional differences: Kirin uses `activate_skill` and retained active system
instructions; its fixed 500-unit limit preserves Unicode scalars rather than
splitting a surrogate pair as a JS slice can. Catalogs contain at most 1,024
unique validated entries and malformed persisted catalogs fail validation rather
than being ignored. Complete reference prompt wording, general inherited tool
restriction composition and whole-agent/session behavior remain outside this
catalog comparison. Partial body loading is compared separately below. The
broader parity goal remains open.

Host control visibility now uses the typed `Toolbox::control_visible` callback.
The model tool list and durable catalog use the same observation of the exact
harness loader, with a fresh visibility check before control dispatch. Hiding a
previously published loader produces an empty replacement; without active skills
or requested user selection/gesture resolution, hidden loaders avoid metadata
and body reads. Admitted calls may finish after a later visibility change.
Explicit user selection remains independent,
and active instruction refresh/policy checks remain enforced. Session adapters
own this decision; request data cannot override it.

Three [shared scoped histories](../crates/kirin-core/tests/fixtures/deepseek_skill_control_visibility.json)
contain 20 pre-step decisions covering sibling restrictions, restoration,
metadata changes while hidden, checkpoint restore and pruning:

```sh
node --experimental-vm-modules scripts/check_skill_control_visibility_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

The runner executes actual Cordis scopes, `ToolRuntime.restrict`, SkillRegistry,
the registered skill catalog listener and Session append/JSON restore/surface
replacement. It also runs three upstream-only same-name shadow probes, verifying
exact definition identity and no provider observation behind a hidden loader.
The Rust interpreter executes the shared decisions through scoped Runtime
admission with two session adapters, reopens FileStore to check both siblings
after every action, and uses the actual `compact_messages` transform for pruning.
Its restore checks validated checkpoint JSON and subsequent durable reload,
not upstream event-log/backend storage or AgentService admission.

An independent 64-case property generates 1–23 metadata/policy changes,
all 16 combinations of four control visibility bits, prompt/resume operations,
catalog pruning and stale revision writes. Every action reopens FileStore and
checks publication state, retained catalogs, turn/user/assistant counts and zero
body reads. Model requests must contain exactly the independently computed
control names; inactive hidden loaders must make no metadata observations.
Task-tool guidance must match the offered controls, including tool-free budget
finalization. A focused red test also exposed unconditional task-tool guidance;
the fix derives it from the actual request tool list.
Initial red execution shrank the missing visibility behavior to two operations:
`Visibility(0), Run { resume: false }`. Its retained regression seed replays with
the fix. Focused tests cover forced hidden calls, revocation between model and
dispatch, independent explicit user selection, retained active-policy revocation
and reserved-name rejection.

Intentional boundary: reference scopes can shadow an inherited skill tool with
a distinct same-name definition; Kirin rejects reserved names in foreign adapter
catalogs. The three shadow probes establish upstream behavior only. The callback
does not implement the reference's general dynamic tool registry, inherited
restriction intersection or disposal semantics. Those gaps and the broader
parity goal remain open.

Inactive skill catalog refresh now distinguishes complete observations from
incomplete discovery. The latter lets the model step proceed without publishing
either partial entries or last-good entries as fresh metadata. The view retains
its last complete catalog separately from current loading candidates, while
durable history retains any previously published catalog. Recovery publishes a
changed complete catalog; pruning cannot
cause incomplete metadata to be republished. A hidden loader withdraws the catalog
without observing providers, even during an outage. Cancellation and deadlines
remain errors, and existing `SkillSource` adapters retain their strict default.

Three [shared completeness histories](../crates/kirin-core/tests/fixtures/deepseek_skill_catalog_completeness.json)
cover 18 pre-step decisions against the actual hash-pinned registry, tool-skill
listener, Cordis restrictions and Session append/JSON restoration/surface replacement:

```sh
node --experimental-vm-modules scripts/check_skill_catalog_completeness_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

The Rust interpreter uses the real async SkillView and Engine and reopens FileStore
after every action. An independent 64-case property generates 1–23 operations:
complete/partial/failed metadata and policy changes, loader visibility, prompt/resume,
catalog pruning and stale revision writes. Every action checks durable turn,
publication and catalog state; every dispatched request checks the exact catalog
history and loader visibility, with no body reads. Initial red execution shrank
the failure to `Set { mode: 1, description: 0, model: false }, Run { resume: false }`;
the saved regression seed replays this partial-discovery failure. Separate tests
cover cancellation, repeated revision churn, complete recovery and unchanged
storage/model access on rejected explicit or retained-skill validation.
An additional red regression exposed the inline-shell wrapper falling back to
strict refresh; it now forwards both catalog and selection status, preserving
unchanged durable history during discovery failure and complete recovery.
Executable JSON task and MCP stdio tests also check that malformed filesystem
metadata permits inactive runs with sanitized stderr diagnostics, while explicit
and retained selections still reject it, both with and without periodic watching.

This establishes metadata publication behavior, not AgentService or backend
event-log conformance.

Partial skill discovery can now supply current loading candidates independently
of the last complete published catalog. Explicit user selection, commands,
gestures and model activation use those candidates; unchanged retained packages
can resume. Failed providers supply no candidate and never fall back to stale
catalog entries. Origin policy is checked before body access, loaded metadata
must match exactly, references remain bound to the selected digest, and changed
active package digests require explicit reactivation. Strict `refresh` and
`refresh_async` retain their complete-only contract. Selection rejects unstable
collection revisions; opt-in read revalidation accepts a stable partial snapshot
only when registration, candidate, locator, rank and precedence are identical.
This is stricter than the reference's name-only loaded-definition check.

The [shared partial-loading fixture](../crates/kirin-skills/tests/fixtures/deepseek_partial_skill_loading.json)
executes 20 actions, eight model loads and six body reads against the actual
hash-checked reference registry, model skill tool, ToolRuntime and Cordis:

```sh
node --experimental-vm-modules scripts/check_partial_skill_loading_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

Kirin interprets the same fixture through async SkillView, checking candidate
visibility, completeness, loaded content, policy rejection before reads and body
read counts. This fixture covers registry/tool loading, not upstream AgentService
admission or storage. Rust integration regressions additionally exercise explicit
selection, gesture/command resolution, model tool activation and the inline-shell
wrapper through Engine and real FileStore. Model-origin activations persist their
origin, resume from partial candidates and reject revoked invocation policy before
body reads or checkpoint changes. A 64-case independent property generates
1–24 metadata/policy/availability changes, selection/deactivation conflicts,
prompt/resume calls, pruning and stale writes. Every operation reopens FileStore,
checks turn/publication/catalog/active digest/origin, and requires rejected calls
to preserve the checkpoint and model-call count. The oracle was corrected for
empty-session resumes and catalog deduplication; an input-adapter panic on a
selection/deactivation conflict has a retained shrinking seed. Focused barriers
cover disposal during a partial body read, revision churn, unchanged-candidate
revalidation and changed-candidate rejection. Complete prompt wording, general
tool restrictions and whole-agent/session conformance remain open.

The default immutable-source reference adapter also binds reads to the current
selection rather than the published catalog. A red regression verifies that
partial candidates can supply references, stale digests reject before I/O, and
candidate removal during a read rejects its result. Mutable providers still
override this boundary to make candidate selection and reading atomic.

Skill collection caching is opt-in through a validated 0–1,024-entry capacity.
Unlike the reference's default of 128, Kirin defaults to zero to retain polling
for existing sources without invalidation notifications. Complete observations
are shared by layer, cwd context and registry revision and evicted in LRU order. Registration,
disposal and exact-registration invalidation clear them; failures, partial results
and unstable revisions are not retained. Bodies and references remain uncached.
Async providers receive per-call cwd context; synchronous filesystem sources retain
their captured roots. `SkillDiscovery::try_new` admits a bounded ranked plan for a
lookup cwd. CLI defaults are project `.kirin/skills` (100), project `.agents/skills`
(200), explicit custom required/optional roots (300), user Kirin (400), user agents
(500), and an optional bundle (600). The nearest canonical cwd ancestor with a `.git`
file or directory is the project; without one, cwd is used. The CLI resolves explicit
home settings before `KIRIN_HOME`/`KIRIN_AGENTS_HOME`, then host home defaults.
An explicit bundle overrides `KIRIN_BUNDLED_SKILL_DIR`. Disabling default discovery
retains custom roots and explicit bundles, while excluding environment-derived roots.
Only user Kirin discovery and observation skip `.system`. All default roots may be
absent initially, removed and recreated. Duplicate names across ranked sources use
normal winner policy; duplicate names within custom roots remain invalid. A malformed
shadowed source still rejects the complete refresh, unlike the reference's warn/skip
behavior. Traversal paths are rejected and symlinked `.git` markers are ignored.

`SkillFilesystem` captures validated absolute custom/home/bundle settings, then
resolves the project again for every uncached lookup cwd. Successful lookups retain
1–64 project mounts in LRU order; eviction releases observation and invalidates the
exact outer registration. Its consuming `register` API returns a guard that owns
all observation and forwards source changes; explicit disposal also stops it.
Candidates remain bound to their lookup cwd, canonical project, ranked source and
digest after eviction. The CLI uses this provider with eight retained projects,
uncached catalogs and its startup cwd; changed project boundaries are rechecked at
refresh. A real executable test checks all six ranks from a nested worktree cwd,
native observation, config/environment precedence, bundle environment fallback and
isolated startup.

An independent 96-history state machine varies lookup cwd, package/policy/reference
mutations, `.git` boundaries and project capacity across real filesystem roots. It
checks LRU retention, complete/failed publication, stale catalogs and origin policy
after each command. Separate tests exercise concurrent cross-project reads, native
cache invalidation, prompt cancellation with a deliberately queued filesystem worker,
custom registration names and disposal. Optional bounded async read revalidation
admits an unchanged selection after notification races without replacing the catalog;
controlled tests reject changed bodies, policy, rank, locator and provider ownership,
and check cancellation and bounded churn. The CLI enables this mode; generic views
retain strict revision rejection by default. Watchers for shared custom/home sources are
currently retained separately per project rather than shared between mounts.
Cached embedding hosts must explicitly invalidate after `.git` boundary changes;
native package observation does not watch project markers. The adapter uses the
host's local filesystem, rather than an injectable abstract filesystem.
An independent stateful property executes 96 histories of 1–63 writes, corruptions,
directory removals/recreations, reference changes and observations across six real
roots. It checks complete/failed publication, winner provenance, invocation policy
without fallback, body loading and reference ownership after every command; failed
refreshes retain the previous complete catalog. Separate tests check project boundary
selection, relative-root/cwd isolation and disposal of all ranked watcher registrations.

Filesystem observation uses an explicit managed registration with a validated
50–60,000 ms interval (500 ms default) and at most 64 roots. Serial full-file scans
run on blocking workers and invalidate complete caches on changed packages, first
failure and recovery. Failures retain last-good snapshots; identical repeated
failures do not churn revisions. A one-entry immediate-rescan queue supports host
writes. Disposal and shutdown stop observation and release queued callers; late
blocking reads cannot invalidate a replacement. Root removal/recreation is retried,
while redirection of a captured root through a symlink is rejected. Required roots
must exist at discovery and their later absence fails a scan. Explicit optional
roots may start absent and their later absence contributes no packages in a
successful scan. `discover_with_optional` captures their nearest existing ancestor
without creating directories; dangling links and redirection are rejected even
when the leaf at the new destination is absent. The CLI exposes these through
`optional_skill_roots`, with existing `skill_roots` retaining required semantics.
Polling remains the library default; native notifications are opt-in through
`SkillWatchOptions::try_native` or the CLI's `--watch-skills` flag.

Its independent 96-history model uses real files and cache capacities 0–2, checking
1–63 mixed body/policy/reference writes, corruption, package/root removal/recreation,
scans, publication and shutdown/re-registration operations after every step. Timer
scheduling, root symlink redirection, queued/backpressured cancellation and retained
handles have separate deterministic tests. The retained regression seed exercises
adding a new reference before rediscovery; it is not exposed by an older selection.

A separate independent 96-history optional-root model checks 1–39 mixed edits,
corruption, required/optional root removal, missing-ancestor recreation and repeated
scans against real files. Every step compares watcher status, filesystem/registration
revisions, both published catalogs and stale activation. A periodic-timer test
observes a root absent at startup; a spawned CLI stdio test activates newly created,
edited and recreated packages without restarting the process. Multiple observers
sharing a reference tree remain unverified.

Native observation was compared with DeepSeek Harness commit
`687f282e8625c6b8d11ff58211a90524be2e4317`,
[`skill-filesystem` documentation](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/skill/skill-filesystem/README.md)
and [implementation](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/skill/skill-filesystem/src/index.ts).
Kirin uses `notify` native backends, a one-entry event queue, a fixed 50 ms
coalescing window, and periodic reconciliation. It installs at most 4,096
nonrecursive bindings for roots, bundle directories, reference directories and
safe existing ancestors. Binding identities are checked on each scan to recover
from directory replacement. An initial queued scan covers edits made after
discovery but before binding. Initial native admission failures leave no source
registration; later binding failures retry while periodic scans continue. Native
events are hints: only a complete registry scan publishes a revision or failure,
and invalid files preserve the last-good snapshot. Unlike the reference, Kirin
observes reference contents because they are included in package activation
digests. The CLI exposes the native observer through `--watch-skills` on `run`,
`serve` and `mcp`, with a 500 ms full-scan fallback. Its command-owned guard retains
the registration until shutdown, and its uncached view still validates files at
each invocation and engine step. Required-root and native-backend admission runs
before MCP connections are opened. Executable MCP tests cover immediate
optional-root creation, edits, ancestor removal/recreation, corruption and repair,
stale-session rejection, explicit reactivation and deactivation. Host tests cover
idle observation and disposal of sources retained beyond the command guard.

An independent native-event PBT runs 24 real-filesystem histories of 1–16
write/corrupt/remove/observe commands and checks status, publication, last-good
catalogs, revisions and both activation origins after every step. Its 60-second
fallback interval exceeds the 30-second observation deadline, so success
requires native events. Controlled tests cover startup gaps, reference edits,
missing-ancestor creation, ancestor rename and recreation, symlink rejection and
directory rebinding, binding-limit admission, and exact-registration disposal.
A controlled flat-file test also checks nested shared reference edits and filename
changes through native events. Multiple-observer tests cover independent source
teardown and shared-root replacement followed by peer shutdown. The observation
deadline allows concurrent macOS stream registration/rebinding to settle while
remaining shorter than the periodic fallback; measured FSEvents reconfiguration
can exceed the former five-second deadline. These tests execute on macOS;
Linux/Windows backends and shared upstream watcher fixtures remain unverified.

The same pinned filesystem provider discovers direct `.md` files as well as bundle
`SKILL.md` files. Kirin supports both layouts with the frontmatter name authoritative
for flat files and the root as their resource base. Its existing bundle directory/name
validation remains stricter than the reference. Both layouts pass through one
fallible entry constructor before publication, with identical UTF-8, boundary,
size, metadata and reference validation. Duplicate names or malformed eligible
files fail the complete scan rather than being skipped with warnings. Flat skills
share only the configured root's `references/` tree; bundle references stay scoped
to their directory. Changed references require reactivation under a new digest.
A rename or format migration updates the filesystem revision even when package
bytes and digest are unchanged, so cached providers can refresh the body locator.

An independent 96-history real-filesystem PBT runs 1–63 mixed operations across two
flat files and a bundle competing for the same name: body/policy writes, corruption,
removal, shared reference edits/removal, reloads and observations. After every step
it checks revisions, complete/last-good catalogs, both activation origins, instructions
and registered reference contents against a pure locator/definition/reference model.
The retained regression seed is the minimal flat write followed by reload that
failed before support was implemented. Focused tests cover format migration, flat
renaming, duplicate roots, shared/bundle reference isolation, symlink redirection,
UTF-8 and size/count/depth limits. Dangling bundle instruction/reference links
are rejected rather than treated as absent, with focused failure/recovery tests. Real CLI stdio tests run flat-file creation,
edits, removal/recreation, malformed files, stale-session rejection, reactivation
and deactivation both with and without `--watch-skills`. Default root discovery
and the reference's warning-and-skip behavior remain differences.

An independent cache model runs 128 histories of 1–95 commands, varying capacities
0–4 and four view scopes. It mixes complete/partial/failing source changes,
registration, duplicate registration, disposal, final-handle drop, invalidation,
late callbacks and observations. After each command it checks visible metadata,
completion, revision, exact discovery count and absence of body reads. The layered
precedence property also runs with capacities 0–5. Separate deterministic scenarios
check LRU hits/eviction, shared views, body staleness, incomplete/failed collections
and revision changes during provider I/O. A two-thread gate holds an old collection
until another collector caches the newer revision; the old caller must retry and
reuse the new cache without overwriting it or issuing another discovery. These are local sequential/model and
controlled-interleaving tests, not shared implementation conformance tests.

Recovery tests use real local HTTP sessions for uncertain mutation outcomes,
crash loops, stability reset, failed discovery, disabled recovery and disposal
during backoff, initial POST headers, initial SSE body and tool discovery. Real stdio child tests additionally check recovery after an accepted mutation loses
its reply, repeated startup crashes, terminal retry exhaustion, killing a child that
ignores stdin EOF and disposal of a replacement stalled before its handshake.
Each child holds the same socket until exit, so a replacement detects overlapping
processes and shutdown asserts that the socket is released. Controlled
duplex/transport tests check delayed cleanup, failed cleanup and terminal withdrawal
without opening a replacement when closure is unconfirmed. An independent retry
budget property checks 128 histories of 1–127 failed/brief/stable outcomes after
every command, including disabled and terminal states. This property exercises the
supervisor's budget component; it does not claim end-to-end process lifecycle PBT.

Resource pagination has a separate independent graph model, exercised against
real duplex MCP servers for both resources and URI templates. It generates 96
graphs of 1–70 nodes with opaque Unicode cursors, termination, cycles, broken or
missing pages, empty pages and explicit single-page requests. The model compares
the exact wire traversal, item order, continuation cursor and success/failure;
failed traversals cannot return partial success. Deterministic cases cover 63/64/65
pages and 2048/2049 aggregate items. Real HTTP tests pause the second page, force
connection recovery, and prove that the interrupted request fails without replay
or cursor forwarding to the replacement session. A subsequent explicit request
collects only the new session's pages. These are adapter-specific scenarios, not
shared cross-implementation conformance tests.

MCP names retain Kirin's existing clean `namespace__tool` spelling for persisted-call
compatibility. Lossy normalization adds a hash of the JSON identity pair; the
reference uses an `mcp__` prefix and NUL-delimited identity hash. These are deliberate
local spelling differences, not byte-for-byte name compatibility. Constructor PBT
covers bounded deterministic names; duplex tests check exact wire dispatch, refresh,
multiple namespaces, resource access at the namespace bound and adversarial collisions.

The MCP generation property executes 96 histories of 1–63 commands against two real
duplex servers. Commands advertise a version, remove tools, fail a later discovery
page, introduce duplicates/invalid schemas, refresh, retain an older definition and
invoke it. An independent version-number model checks the complete visible tool set
and per-server wire execution counts after every command, including rejected/no-op
updates. The saved regression seed catches spurious stale-definition rejection from
comparing canonical published schemas against unnormalized stored routes. Controlled
interleavings separately check serialized refresh and shutdown with queued work;
the sequential property does not establish concurrent correctness by itself.

## Behavioral references

The Hermes command builder explicitly loads skills and carries the accompanying
user instruction into the turn. Kirin exposes this through
`InvocationData.skill_command`, the direct CLI `--skill-command` flag and validated
`RunInputData.skill_command` for library hosts. The core resolves up to five leading
commands against freshly refreshed user-visible metadata within the existing run
deadline and cancellation boundary. Case and underscore aliases resolve to Kirin's
ASCII kebab names. Unknown/forbidden first commands reject; unknown, forbidden or
repeated extra commands start the remaining literal instruction. Repeating the first
command once among extras consumes a slot without activating its body twice.
Selection/deactivation conflicts are revalidated before acquiring a session lease.

The engine uses the existing user-origin activation path and checks policy and
package identity on every subsequent request. The original command is the user
message; skill bodies stay in the system assembly. All four invocation policies,
unknown/malformed inputs, conflicting prompt or deactivation, no-argument commands,
fresh catalog selection, cancellable refresh and resume are covered. Two independent
48-history properties (1–23 operations each) run mixed commands, prompts,
deactivation and resume against `FileStore`. The stacked-command model explicitly
predicts active sets, including alias, limit, duplicate and policy transitions;
it never calls the production resolver. Every step checks persisted activation,
origin, stable identities and model requests, or exact checkpoint preservation and
no model calls on rejection. Compaction is kept outside these invocation-state
oracles; the earlier repeated-command regression seed remains retained.

HTTP and executable CLI/MCP tests exercise shipped boundaries, including MCP schema
advertisement, aliases and multiple selected bodies. Fourteen shared fixtures run in
Rust and against the actual pinned Hermes `resolve_slash_key` and
`split_stacked_skill_commands` functions with a fixed user-visible catalog. They
cover repeated extras/first commands, the five-slot boundary, aliases, unknown and
forbidden tails, literal shell text and Python's control-character whitespace.
`python3 scripts/check_skill_command_reference.py /path/to/agent/skill_commands.py`
verifies the source digest and executes only those pure definitions and their stack
limit, with a fixture resolver replacing discovery. This comparison covers admitted
Kirin names. System assembly retains its existing name ordering and the original
user command rather than Hermes's command-builder prompt scaffold; those assembly
differences are outside the pure-function comparison. Eighteen additional shared
fixtures execute the pinned `slugify_skill_name` function and its actual regular
expressions, including Japanese, accented/full-width letters, Greek context-sensitive
lowercasing, Turkish dotted I, numeric categories and combining marks. The Rust
command grammar uses Unicode letter/number categories rather than Rust's broader
Alphabetic property. Unicode table-version differences remain outside this evidence.

Kirin admits optional `display-name` metadata while retaining its ASCII canonical
package IDs. This separates presentation from persistence rather than widening the
package/path grammar. Canonical IDs remain reserved even when user-disabled;
ambiguous display aliases fail closed independently of catalog order. This
intentionally differs from Hermes's first-wins discovery collisions. The metadata
and slug limits are validated by constructors, deserialization and filesystem parsing.
A 128-case independent PBT checks collision, canonical precedence, policy and order
against fixed reference outputs. Engine regressions reserve forbidden and
provider-hidden IDs before storage access while preserving custom origin projections.
Filesystem reload tests check alias replacement,
version changes and unchanged publication on invalid metadata; core persistence and
shipped CLI, HTTP and MCP tests exercise Unicode selections. Plugin command
namespaces and broader discovery conformance remain acceptance work. The
pinned command builder passes user arguments literally; no argument interpolation
was found in that path, so it is not a demonstrated missing reference feature.

Active skill bodies now expand `${KIRIN_SKILL_DIR}` and `${KIRIN_SESSION_ID}`, with
the Hermes names supported as aliases. Filesystem sources supply a canonical
resource base for bundles and direct `.md` files; other sources may omit it.
Unavailable directory values remain literal. Values come from the verified source
and current validated session, with no environment lookup or recursive expansion
in the default renderer. Shell execution requires the separate opt-in adapter below. The source body and user arguments stay unchanged. Validated
construction and deserialization reject invalid bases and expansion beyond the
instruction limit, reserving the maximum valid session length. Directory-dependent
filesystem identities include their base, preventing resume from silently changing
the rendered path after relocation; location-independent packages retain their
existing identity.

The token-stream PBT uses an independent concatenation oracle. Host tests check
session isolation and filesystem-backed resume, while engine tests cover model
activation and budget finalization. Executable CLI/MCP tests observe rendered model
requests and check that inline shell text creates no file. Eight fixtures for the
shared Hermes variable names additionally compare literal, unavailable, repeated,
nested, Unicode and nonrecursive cases with the actual pinned reference function.
`python3 scripts/check_skill_template_reference.py /path/to/agent/skill_preprocessing.py`
verifies the source digest and executes only its pure substitution definitions.
The same fixture file is exercised by the Rust suite. This is conformance for that
small function only; it does not cover the rest of preprocessing or either harness.

The separate `kirin-skill-shell` adapter now supplies opt-in Unix inline helpers.
Validated options require explicit existing trusted roots, bounded per-command time
and output, and a bounded command count checked before execution. Canonical
resource directories outside those roots, including moved/symlink-rebound or
missing directories, retain literal snippets. This is an explicit host execution
allowlist, not an OS sandbox or an installation provenance database. Template
substitution precedes single-pass shell expansion; empty whitespace commands are
removed, stdout/stderr and empty nonzero exits follow the short-output reference
behavior. Invalid UTF-8 is replaced; retained pipe memory is bounded even for a
continuous writer. Cancellation, future drop and timeout kill the process group;
normal exit also cleans up background members before waiting on output pipes.
Detached processes that leave that group require an external sandbox.
Unlike the reference's unrestricted literal substitution, a body containing
helpers rejects referenced directory/session values outside ASCII letters, digits
and `_./:-` before executing anything. Regression tests cover quote injection,
template-created snippets and unsafe directory names. This deliberately rejects
some template contexts instead of interpreting external values as shell syntax;
`pwd` remains available for arbitrary directory names.

Core `SkillSource::render_instructions_async` defaults to the pure renderer and
returns immutable, size-validated `RenderedSkillInstructions`. Initial selections,
package identity and invocation state are validated before any preprocessing.
Prepared text is retained once per activation per run, including finalization;
source digests and checkpoint identities remain unchanged. A new run/resume renders
active skills again, and an explicit model activation prepares them again. This
transient rendering lifecycle differs from Hermes's persisted command scaffolds.

Tests cover cancellation/drop/timeout/normal-exit child cleanup, directory rebinding,
closed stdin, UTF-8 output bounds, stderr fallback, command-count rejection and
initial selection/rejected-resume atomicity. Async engine boundary tests cover
initial and model activation interruption without rerendering on later turns.
Real CLI/MCP subprocesses verify the same opt-in configuration, literal user input
and helper execution counts. The independent 32-history PBT generates nine total
operations across two sessions (activation, resume, deactivation, source edit,
cancellation, model activation, conflicting input, untrusted rendering and invalid
resume). It checks execution counts and reopened persisted state after every
operation, including rejected ones; a minimized repeated-model-activation seed is
retained after fixing the test model's reused call IDs.

Sixteen parser fixtures run against Rust and the actual pinned Hermes
`expand_inline_shell` function with a deterministic helper stub, verified by source
SHA through `python3 scripts/check_inline_shell_reference.py /path/to/agent/skill_preprocessing.py`.
They cover delimiters, multiline rejection, Unicode/control whitespace and output
that contains another snippet. This comparison covers parsing, not arbitrary shell
commands or complete preprocessing. Deliberate differences include millisecond
timeout markers, a local truncation marker instead of Hermes's compression marker,
process-group cleanup and explicit trusted roots instead of Hermes's hub provenance
gate. Installation/provenance integration, Windows execution and wider shared
command/lifecycle scenarios remain work; this does not establish full parity.

### Managed package lifecycle comparison

Inspection of pinned Hermes `tools/skills_hub.py`, `skills_hub_models.py`,
`skills_hub_install.py`, `skills_guard.py` and `hermes_cli/skills_hub.py` shows that
installation binds a source identifier to package bytes, validates paths before
quarantine writes, records provenance, and updates from the recorded source.
Its scanner attestation also binds source/content/scanner version. These source
inspections do not constitute shared execution conformance.

The separate `kirin-skill-store` crate implements the offline lifecycle first.
Checked constructors and checked deserialization admit bounded packages, declared
origins and manifests; private fields preserve those invariants. Directory import
preserves raw bytes. Full SHA-256 covers length-framed source identity, sorted
paths and bytes. `ReviewedPackage::try_new` requires the caller's exact approved
digest and has no deserialization bypass. This expresses host review, not a malware
verdict or authenticated publisher identity.

A process lock serializes manifest revision CAS. Staging writes and syncs immutable
objects before atomically publishing the next manifest. Readers verify every active
object, including scripts/assets and unexpected entries, before returning a view.
Updates require the recorded origin, and locally edited bytes block publication.
Corrupt manifests fail closed; lock failures never fall back to unlocked writes.
Old and unpublished versions remain available on disk, so interruption before
manifest publication leaves the prior version usable and retry can reuse an object.
As with other durable stores, a filesystem error after manifest rename can leave
commit status ambiguous. Trusted local parent directories are required; this does
not defend against every concurrent malicious filesystem replacement.

`kirin skills pack/inspect/install/list/remove` works without model configuration.
The CLI's `managed_skill_store` provider participates at rank 350, refreshes at
invocation/step boundaries and unregisters with its host. It preserves ordinary
activation permissions and stale-candidate checks. No automatic script execution
or managed-store native watch is implied.

A 96-case independent model generates install, foreign-origin update, remove,
stale-revision and reopen histories, checking real persisted state after every
operation, including unchanged manifest bytes after rejection/no-op. Focused tests
cover unrelated-package isolation, retained versions, corrupt manifests, staged
object recovery, extra files/links, and a single winner among threads and separate
CLI processes. Actual CLI/model subprocess tests exercise managed activation, and
host tests exercise update/removal/reinstallation without restart and disposal.
A temporary negative control removed the recorded-origin guard: the model failed
and shrank to two commands (install a foreign origin, then replace it from the
original origin). The guard was restored and the minimized seed retained.
A CLI boundary regression first reproduced an accepted 1 MB binary package whose
pretty JSON exceeded the reader limit; compact package output now round-trips
through both the bounded reader and the actual `inspect` command.
The separate `kirin-skill-github` adapter now covers explicit commit acquisition.
Pinned Hermes `tools/skills_hub_github.py` resolves a tree before collecting skill
files, retains raw bytes, and records the revision; it also provides catalogs,
branch resolution, authentication fallback and partial-fetch behavior.
Kirin requires an explicit full commit, a complete bounded tree and every selected
blob. It rejects redirects, missing blobs and non-regular entries, verifies Git
blob hashes/sizes, and returns no partial package. Acquisition is cancellation-
and deadline-bounded and never writes to the managed store. The CLI composes fetch
with ordinary inspect/review/install. Only the fixed HTTPS GitHub API receives an
optional API token; returned download URLs are ignored.

Checked version-2 packages bind the commit into the full approval digest while
preserving the stable origin used by update policy. Version-1 offline encodings
and digests are unchanged. A 64-case independent model generates 1–24 fetch/install,
failed-fetch, stale install, remove and reopen operations; every step reopens the
real filesystem store and compares revision, active content, origin and immutable
commit, including byte-identical skills at different commits. Rejection/no-op
steps must preserve manifest bytes. Focused HTTP fixtures cover root/directory
layouts, redirects, error/rate statuses, missing and corrupt blobs, malformed or
truncated trees, links/submodules, counts/sizes, chunked overflow, cancellation and
the overall deadline. These are local protocol fixtures, not shared upstream
conformance. A manual production-client smoke also fetched and inspected
`anthropics/skills/skills/doc-coauthoring` at
`dbd4588f9e1033efb41dad4bef2f7947c8993d44` through the public GitHub API
without installing it (one 15,815-byte `SKILL.md`). Live availability is not a CI
assertion.

`kirin-skill-guard` embeds all 134 rules from the pinned Hermes guard with its MIT
notice. A hash-verified Python oracle (`scripts/check_skill_guard_reference.py`,
Python 3.11+) checks the exact rule table, 182 shared scans with a positive case for
every rule ID, and all 24 trust/verdict/force decisions. Rust executes those same
fixtures. The CLI exposes JSON scan reports and applies community admission before
opening the store; declared origin labels cannot promote trust. Digest approval
precedes a fresh scan of the immutable package. Caution needs an explicit override;
dangerous community packages cannot be overridden. Reports are observations and
cannot be deserialized as installation authority. The lower-level store remains a
separate explicit-approval adapter, so library hosts choose their admission policy.

Conservative differences are deliberate: every installed UTF-8 file is scanned,
ignore files cannot exclude content, Markdown triple quotes never exempt model
instructions, invalid text encodings fail and opaque binary bytes produce caution.
Shared cases include LF, CRLF and CR boundaries. Eight additional Unicode/control
line separators are deliberately treated more conservatively than the reference:
independent regressions ensure a comment cannot mask the next command through them.
Regex backtracking, line length/count, findings, checks and elapsed time are bounded;
exhaustion rejects rather than issuing a partial report. Static heuristics do not
establish that arbitrary code or instructions are benign. An independent 64-case
model generates 1–20 install/update, incorrect approval, forced/unforced caution,
dangerous rejection, stale CAS, remove and reopen operations. Every step reopens a
real filesystem store, checks exact revision/digest/origin/instructions/reference
bytes, and requires rejection/no-op manifest bytes to remain unchanged. CLI tests
also cover spoofed publisher labels and preserving installed state on blocked updates.
A temporary negative control disabled the scan admission gate. The model shrank
the failure to one correctly approved dangerous install without force; the seed is
retained and replayed with the gate restored.

Explicit read-only GitHub update checks capture verified installed packages and
one store revision, release the lock, and query only canonical recorded origins.
A cached default-branch probe pins all candidate tree/blob reads. Exact revisions
skip acquisition; otherwise exact file paths/bytes determine update availability,
including equal content at another commit. Candidate name/source mismatches and
per-origin errors cannot reassign provenance. Available bundles still require the
normal scan, exact approval and revision CAS. Reports bound rows/candidate bytes;
cancellation/deadline/invalid installed state return no partial report.

Twelve shared decision fixtures execute four hash-pinned Hermes installer
functions in `scripts/check_skill_updates_reference.py` and Kirin's real local HTTP
and filesystem adapters. They cover exact revision, changed/unchanged bytes,
unrecorded installs, acquisition failures and unsupported providers. The oracle
compares decisions and acquisition work, not the different digest formats.
Kirin deliberately also probes unrecorded installs to pin their candidate; failed
probes become unavailable rather than falling back to an unpinned fetch. Corrupt
managed stores fail before any network request, rather than returning Hermes's
per-row orphaned/invalid-install states. This is scoped update-decision evidence,
not full upstream lifecycle execution.

An independent 64-case model generates 1–20 install, stale/source-changing install,
remove, remote mutation/failure, filtered update-check and reopen operations. Each
step reopens the real filesystem store, compares revision/origin/commit/exact bytes,
and requires rejected/no-op/read-only steps to preserve manifest bytes and object
count. A temporary negative control compared names instead of file bytes and
incorrectly classified changed content as current; the model shrank this to a
valid version-1 install followed by one check against remote version 0. The seed
is retained and replayed after restoring byte comparison. Local HTTP fixtures
exercise cancellation/deadline, mutable heads, shared repository probes,
per-candidate failure isolation and name mismatches. A controlled probe interleaving
checks that the filesystem lock is free, permits another install, retains the
original observation revision, and rejects subsequent installation with that stale
CAS. Constructor regressions cover exact aggregate byte/count bounds and duplicate
names; CLI process tests cover filters, missing stores and read-only behavior.

Read-only GitHub requests now retry transport failures, interrupted bodies and
transient HTTP responses within three attempts. The client disables implicit
transport retries so the adapter owns that budget. Normal backoff is 1 then 2
seconds. Rate-limit handling honors seconds/HTTP-date `Retry-After`, then a primary
quota reset, or waits at least 60 seconds when no hint exists. Server waits above
60 seconds terminate the request rather than being shortened. Observed limits
gate subsequent calls on the same client with a monotonic cooldown, including
after cancellation/deadline; malformed delays require a fresh client. A mutex
protects only the cooldown state and is released before awaiting. Requests keep
their URL/query, Accept and credential; each interrupted body is discarded.
Ordinary 4xx, redirects, size/hash failures and malformed package data do not
retry. The operation's existing total deadline/cancellation covers all waits.
The minimum rate-limit waits follow
[GitHub's published guidance](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api#handle-rate-limit-errors-appropriately).

Eighteen shared cases execute against hash-pinned Hermes `_github_get`,
`_is_rate_limit_response` and `parse_retry_after_seconds` through
`scripts/check_github_retry_reference.py`. Shared fixtures run through the Rust
policy too. Deliberate differences are explicit in those fixtures: missing rate
hints wait at least 60 seconds, overlong/malformed hints stop instead of permitting
an early retry, zero delays retain the local backoff, secondary 403 hints are
recognized, and 5xx honor server delays. Credential fallback and redirects remain
disabled. Local TCP/HTTP regressions exercise connection and partial-body recovery,
the exact attempt bound, recovery during read-only update checks, cancellation
while waiting, retained cooldowns and unchanged installed bytes. A 64-case
independent state model generates 1–16 fetch/install (including transient prefixes,
exhaustion and stale CAS), remove and reopen commands, checking manifest bytes,
object count, effective revisions, exact contents and recorded commit after every
step through the real HTTP and filesystem adapters. A temporary negative control
reduced the retry allowance and shrank to one version-0 fetch/install with two
transient failures; its seed is retained and replayed with the correct policy.

### Explicit mutable GitHub reference acquisition

`skills fetch` now accepts exactly one of `--commit`, `--ref`, or
`--default-branch`. The checked `GitHubSkillRef` constructor and serde boundary
reject malformed/oversized Git references before network activity. Named references
use [GitHub's commit resolution endpoint](https://docs.github.com/en/rest/commits/commits#get-a-commit);
repository defaults reuse the bounded single-commit probe used by update checks.
Only a validated full commit SHA reaches subsequent tree/blob acquisition. Resolution
and acquisition share one deadline and cancellation scope, and no failure returns a
partial package or installs content. An explicit branch/tag selector is acquisition
input; installed provenance records repository/path plus the immutable commit.
Update checks continue to compare against the repository default branch.

The inspected Hermes GitHub adapter acquires from the default branch and caches a
repository tree. Kirin adds explicit named reference resolution while preserving its
existing complete-byte/hash validation and digest-approved installation. This does
not close catalog discovery, search, or other remaining distribution gaps.

A 64-case stateful property generates up to 16 mixed remote-reference changes,
fetch/install attempts, stale-revision rejections, cancellations, removals and
reopens. It compares a small independent model after every operation and reopens the
real filesystem store to verify exact content/commit/revision. Rejected/no-op steps
must preserve manifest bytes and object counts. Controlled HTTP tests also cover
moving branches/tags/defaults, encoded references, malformed and oversized metadata,
non-followed redirects, transient retries and a shared resolution/acquisition deadline.

Other remote providers/catalogs, broader source authentication,
scheduled update checks/installation, audit timelines, garbage
collection and broader shared upstream lifecycle execution remain open. This is not complete Hermes distribution
parity.

- [Agent loop](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent-loop/src/agent.ts): step/turn exception boundaries and cancellation reasons.
- [MCP resources](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-resources/README.md): explicit scoped access, pagination, canonical binary and model projection.
- [MCP client](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-client/README.md): instructions, transport and lifecycle.
- [MCP connection supervisor](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-client/src/connection.ts): outage budget, stable uptime reset, close barrier and disposal.
- [Skill registry](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/skill/skill/README.md): provider resolution, invocation policy, staleness and invalidation.
- [Filesystem skills](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/skill/skill-filesystem/README.md): invocation boolean grammar, discovery forms, roots and refresh lifecycle.
- [Harness architecture](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/docs/architecture.md): composition and subsystem inventory.
- [Hermes skills](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/website/docs/developer-guide/creating-skills.md): package portability and skill lifecycle.
- [Hermes skill commands](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/agent/skill_commands.py): explicit user invocation, literal instruction payloads, stacked commands and preprocessing boundary.
- [Hermes skill preprocessing](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/agent/skill_preprocessing.py): literal directory/session substitution and separately gated inline helpers.

- [Hermes package hub](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub.py): source lookup and update provenance.
- [Hermes package admission](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_install.py): quarantine, paths and installed content identity.
- [Hermes skill guard](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_guard.py): scanner attestation and trust policy.
- [Hermes GitHub acquisition](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_github.py): tree pinning, byte collection, provenance, catalogs and retries.


### Scoped native tools and inherited restrictions

`ScopedRuntime` now owns bounded native tool registries alongside skills/resources.
A validated `ToolRestriction` intersects allow/deny masks over inherited tools;
exact-layer routes remain exempt and overlay last. Nearest inherited shadows,
original catalog ordering, empty masks, hidden inherited-name validation, exact
independent disposers and live parent changes follow the pinned ToolRuntime.
Kirin additionally reserves its four harness control names against adapter
shadowing and treats those controls as implicit global capabilities. Restriction
construction and JSON decoding reject invalid or unbounded name lists; publication
rejects unknown/own-only names, global filters, duplicate routes, foreign runtimes
and capacity excess without advancing the shared topology epoch.

The [shared fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_restrictions.json)
runs three histories against the actual hash-checked Cordis, scope and ToolRuntime
modules using the existing pinned source manifest:

```sh
node --experimental-vm-modules scripts/check_tool_restrictions_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

The [Rust replay](../crates/kirin-runtime/tests/tools.rs) checks the same 18 ordered
catalogs and 54 dispatch probes, including absent-tool rejection before backend
execution. A separate small capability model generates 64 histories of 1–32
operations after three public global registrations. It compares every catalog,
visible dispatch result and control mask after registration, restriction,
independent receipt disposal, owner closure and parent rebinding. Rejected
operations preserve publication epochs. This model does not use the production
registry to compute its expected results. Focused tests retain an admitted old
route across identical-schema replacement and restriction, check backend policy
and epoch changes, deduplicate guidance and permit callbacks to mutate topology
outside registry locks.

The [host integration test](../crates/kirin-cli/tests/scoped_tool_registry.rs)
uses actual Runtime/Engine admission and reopens FileStore after eight stages:
parent routing, inherited denial, sibling isolation, own-tool exemption, exact
removal, rebinding to a fresh session, owner closure and global withdrawal. It
checks model-visible schemas/guidance, exact backend invocation counts and durable
tool results, with checked checkpoint round trips. This is a native Toolbox
composition surface; it does not establish upstream middleware, PTC/run_code,
rich output, spill handling, full AgentService or event-log parity. Teardown
withdraws future routes but does not join already admitted tool executions.

### Owned monotonic tool guards

The hash-pinned ToolRuntime's `guard`/`guardReason` path runs global and
farthest-first ancestor guards in registration order and stops at the first
reason. It exposes no force-allow result. Guards apply to own tool registrations,
are independent of presentation restrictions, and use exact owner-bound disposal.
The native scoped registry now exposes the corresponding
`RuntimeScope::guard_tools` contribution. Guard contributions share the bounded
registry capacity, runtime identity, admission tickets, publication epoch and
closure behavior used by tools and filters. Publication failures are atomic.
`ToolDenial` has private data, checked construction and checked deserialization;
blank, multiline/control-character and over-1,024-byte reasons are rejected.

[Shared histories](../crates/kirin-runtime/tests/fixtures/deepseek_tool_guards.json)
cover the first-denial order, own-route non-exemption, sibling isolation, live
parent rebinding, argument-dependent rejection, independent/idempotent receipt
removal and owner closure. Both the Rust replay and the actual source runner
check every guard trace, denial reason, successful value and exact backend
invocation delta:

```sh
node --experimental-vm-modules scripts/check_tool_guards_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

This executes actual Cordis/scope/tools/system-prompt modules from the existing
SHA-256-checked manifest at commit
`687f282e8625c6b8d11ff58211a90524be2e4317`, through 2 histories and 13 dispatch
probes. There are no replaced framework behaviors. The independent capability
PBT also generates guard registration mixed with tool registration, filtering,
exact removal, owner closure and reparenting: 64 cases of 1–32 generated commands
after three setup registrations, comparing ordered catalogs, guard denial
precedence, dispatch outcomes and control masks after every step. It uses a separate
logical record model to predict guard order and reasons. This sequential model
does not establish concurrent linearizability. A focused reentrant removal test
checks that the current admission retains its exact guard snapshot and later
admissions see removal. Separate tests cover panic, cancellation following a
guard, foreign-runtime/capacity rejection and callbacks that mutate topology.

`Toolbox::check_call` is a side-effect-free synchronous admission hook. Engine
checks it before controls, local handoff, approval and read cache. The default
`execute_checked` and scoped dispatcher check policy again before body dispatch.
The adapter contract reserves `Error::ToolDenied` for rejection with no dispatch.
Engine records a bounded `TOOL_DENIED` result and removes any provisional mutation
verification obligation when that error arrives after the started checkpoint.
The read-retry path does not retry denials. Scoped guard panics fail closed with
a generic validated reason; arbitrary panic text is not model-visible.

The [Engine/FileStore tests](../crates/kirin-cli/tests/tool_guards.rs) execute an
allowed read, reject the next identical read despite its existing cache entry,
then restore access and use the original cache. They also reject a visible
`update_task_state` without persisting a task. Another test rejects mutation
handoff and approval before dispatch, and rejects external mutation after the
durable started checkpoint, both for a returned reason and a guard panic. Reopened files
have no phantom mutation verification or pending calls; external bodies and
verification adapters were never invoked.

Boundaries: guards may run more than once per call and must remain prompt and
side-effect-free. Successful admission is a snapshot: later revocation cannot
recall an accepted call or cached read. Custom adapter overrides of
`execute_checked` must honor their own `check_call` policy; the outer scoped
registry always enforces its own captured guards. Kirin checks before approval
as well as before body dispatch, whereas upstream's guard is downstream of its
pre-execute/approval waterfall. Pre-execute admission and post-execute decisions
are covered below. Full execution contexts, additional result contexts, PTC and
spill behavior remain acceptance work. These are native library APIs, not model-supplied policy
or CLI configuration.

## Scoped around-dispatch middleware

`RuntimeScope::wrap_tools` owns a `ToolMiddleware` contribution in the same bounded
registry as routes, filters and guards. A checked owner admission publishes it
atomically; exact receipt removal and owner disposal withdraw future admissions.
Visible wrappers run in registration order across the live ancestry, while guards
retain their separate farthest-first, first-denial behavior. Admitted calls keep
their exact route and wrapper snapshot through reentrant removal/replacement.

The [shared histories](../crates/kirin-runtime/tests/fixtures/deepseek_tool_middleware.json)
execute in Rust and the actual SHA-256-checked upstream runtime at commit
`687f282e8625c6b8d11ff58211a90524be2e4317`:

```sh
node --experimental-vm-modules scripts/check_tool_middleware_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

The source runner executes actual Cordis/scope/tools/system-prompt modules with
no framework replacements. Two histories contain ten dispatch probes, comparing
exact enter/unwind traces, immutable call ID and arguments, body invocation
deltas, error flags and rendered text (plus successful native values upstream).
They cover registration order across layers, sibling isolation, live reparenting,
exact/idempotent removal, closure, short-circuit success/error and retry. Cordis
uses a shared continuation cursor: retry consumes remaining wrappers rather than
restarting inner ones. A consumed short-circuit wrapper can therefore be bypassed
by an outer retry; mandatory policy must use the preceding guards.

The independent capability PBT now mixes wrapper registration, delegation,
short-circuit success/error with route/guard/filter registration, removal, closure
and parent rebinding. It runs 64 cases of 1–32 generated commands after three setup
registrations and checks ordered catalogs, control visibility, first guard denial,
wrapper traces and dispatch results after every command. This is a sequential
model, not a concurrent linearizability claim. Focused cancellation tests use
explicit rendezvous to prove caller cancellation survives an additional wrapper
token, cancellation waits for body quiescence, and scope closure retains accepted
work. Further tests cover success versus error after cancellation, guards before
short-circuiting, callback reentrancy, panic redaction and atomic registration
rejection across runtime identity, capacity and closed owners.

`ToolNext` has private construction and binds immutable calls to the selected
route. `run_with_cancellation` combines tokens without spawning a detached relay
or abandoning the execution. Middleware must still cooperate, await delegated
work and avoid detaching tasks or dropping in-flight continuations. Panics map to
generic adapter failures. The dispatcher tracks possible delegated effects and
prevents a later `ToolDenied`/`ToolDefinitionChanged` from asserting no dispatch.
The [Engine/FileStore integration](../crates/kirin-cli/tests/tool_middleware.rs)
checks pre-body denial/change and post-body denial/change/panic: dispatched
mutations keep fresh verification, while genuine pre-body rejection leaves no
phantom obligation. Reopened checkpoints are validated and omit panic payloads.

Boundaries: these are trusted native host APIs. Cache hits, harness controls and
local handoff do not enter external-dispatch wrappers. Native definition-owned
output contracts and per-dispatch canonical result identity are covered below.
Scoped pre/post decisions are covered below. Complete execution contexts, rich
result handling, PTC/run_code and spill still require acceptance.


## Scoped pre-execute policy and per-call approval

`RuntimeScope::before_tools` owns an asynchronous `ToolPrePolicy` contribution in
the same bounded registry as tools, guards, filters and wrappers. Registration
validates runtime identity, owner admission and total capacity before publication;
exact receipt disposal and closure withdraw future admissions. Visible listeners
use registration order across ancestry and a shared continuation cursor. Their
immutable calls and exact route/policy snapshot survive awaits, removal, route
replacement and parent rebinding without holding registry locks in callbacks.
Outer listeners can replace delegated decisions, so mandatory policy remains in
monotonic guards after the pre-policy/approval waterfall.

The [shared histories](../crates/kirin-runtime/tests/fixtures/deepseek_tool_pre_policy.json)
run against Rust and the actual SHA-256-checked upstream Cordis/scope/tools/prompt
graph at commit `687f282e8625c6b8d11ff58211a90524be2e4317`:

```sh
node --experimental-vm-modules scripts/check_tool_pre_policy_reference.mjs \
  /path/to/pinned/source/root /path/to/typescript/lib/typescript.js
```

Five histories contain 25 dispatch probes. They compare exact listener/guard/body
traces, immutable call identity and arguments, body invocation deltas, denial
reasons, cancellation classification and approval invocation counts. Cases cover
mixed-layer registration order, siblings, reparenting, repeated next consumption,
exact/idempotent disposal, closure, deny/cancel/ask, absent approval channels,
agentless calls, per-call grants, rejection, cancellation, unavailable channels
and mandatory guards after approval. Cancellation histories check denial
precedence: a guard can still deny after a cancelled allow; an explicit denial or
rejected approval survives caller cancellation, while cancelled approval plus
caller cancellation becomes a pre-dispatch abort. The approval service is an
explicit host adapter fixture installed into the real tool runtime; this does not
claim conformance of the upstream approval-service implementation itself.

`ToolApprovalRequest::try_new` and serde decoding enforce checked reasons,
16 translation entries, bounded ASCII locale tags and an English fallback for
nonempty translations. The registry's approval adapter is fixed at construction.
Each grant is scoped to one immutable call, scope and request; it never persists
a blanket permission. Missing channel/agent and negative outcomes fail closed.
Rust policy/approval errors and panics deliberately become a generic denial,
redacting arbitrary host payloads. Upstream structured exception projection and
optional denial `info` are not implemented by this API.

The independent capability PBT adds pre-policy registration/delegation and
allow/deny/cancel/ask to its route/filter/guard/wrapper/removal/reparent/closure
commands. Each of 64 generated histories (1–32 commands after three initial
routes) compares catalogs, controls, policy enter/unwind traces, first guard
rejection and dispatched results after every command. This is sequential stateful
coverage, not concurrent linearizability. Rendezvous tests separately prove that
cancellation awaits policy/approval quiescence through owner closure and that
in-flight admission retains its route/policies across reentrant replacement.
Callback failures are redacted; registration rejection leaves epochs unchanged.

`Error::ToolCancelledBeforeDispatch` is a no-external-effects guarantee. Engine
settles it as `CANCELLED` and removes only that call's provisional mutation
verification. Around-dispatch middleware cannot return this guarantee after an
invoked body with possible effects; it becomes an unknown outcome requiring
fresh verification. [Engine/FileStore coverage](../crates/kirin-cli/tests/tool_middleware.rs)
checks pre-policy deny/cancel/ask/error/panic and around-wrapper cancellation
before/after a body. Reopened checkpoints have no phantom obligations before
execution, preserve verification after execution and exclude private payloads.

Boundaries: trusted native callbacks must avoid effects during admission, observe
cancellation and settle owned work without detached tasks or abandoned futures.
Registry-owned execution awaits callbacks; Engine's existing read deadlines and
caller cancellation can still drop the outer read future. Cached reads, controls
and local handoff use synchronous guards and do not run this async waterfall.
Engine also checks guards before its own approval/cache path; the external
scoped dispatch uses pre-policy/approval, guards, wrappers, normalization and post
decisions. Full upstream execution contexts, PTC/run_code, rich result handling
and spill remain separate acceptance work. Native normalization and post decisions
are covered below.


## Native canonical JSON output contracts

The pinned [`createSuccessResult` and `normalizeDispatchResult`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/index.ts)
validate a detached JSON value before rendering it and computing presentation
metadata. An unchanged result remains canonical only for its owning dispatch;
authored successes are normalized through the tool output contract again.

Kirin's [`NativeTool`](../crates/kirin-runtime/src/tool_output.rs) admits immutable
external definitions with required output schemas, an async `ToolValueExecutor`
and a pure synchronous `ToolOutput`. `register_value_tool` binds that contract to
the scoped route. Values are owned JSON and renderer inputs are immutable borrows.
Checked `ToolPresentation` supplies content, optional metadata and model text.
`ToolResult` retains `value` separately from presentation and MCP structured
content, rejects ambiguous/error-plus-value combinations, bounds each native value
and metadata to 2,000,000 serialized bytes and 64 nesting edges, and validates on
construction and decoding. Explicit JSON null is preserved as present, including
through FileStore reopen. Engine output validation and verification use canonical
values without object coercion.

The dispatch records opaque process-local result identities from the body. An
unchanged clone is not re-rendered. DTO reconstruction, wire decoding, a result
from another dispatch, and wrapper short circuits do not inherit this trust:
the captured contract checks `value` and replaces authored presentation. A missing
or schema-invalid value becomes an error before rendering. Checked wrapper errors
remain errors with their feedback. No identity is serialized or host-mintable.
Body, schema and rendering failures are redacted tool errors, visible to retry
wrappers; they cannot claim no dispatch and erase mutation verification.

The [shared fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_output.json)
contains 15 cases and 16 calls: all JSON kinds, untouched clones, reconstructed
results, forged content/metadata, short circuits, cross-dispatch replay, invalid
body/authored values, missing values, render failure and error metadata. The
[reference runner](../scripts/check_tool_output_reference.mjs) uses the existing
SHA-256-verified actual Cordis/ToolRuntime module graph. Run with Node's
`--experimental-vm-modules`, the pinned reference checkout and TypeScript 6.0.3;
it asserts the same observations as the [Rust tests](../crates/kirin-runtime/tests/tool_output.rs).
Rust additionally checks constructor/serde rejection, null round trips,
nonpersistent identity, and retry visibility. An independent sequential PBT runs
64 histories of 1–44 commands: install/replace/remove wrappers and dispatch values,
with a model containing only the installed behavior and first cached value. Every
call checks body/render counts, canonical value, content and current-call metadata.
These histories do not claim concurrent execution safety.

[Durable Engine tests](../crates/kirin-cli/tests/tool_middleware.rs) execute a
mutation followed by fresh native readback for success, body error/panic, invalid
value and render error/panic. All six retain one mutation and one verification;
reopened FileStore checkpoints retain the successful boolean/null metadata and
exclude private failure details. A [separate reopen test](../crates/kirin-store/tests/native_output.rs)
covers null, array and nested object canonical values.

Boundaries and deliberate differences: only `register_value_tool` opts into this
contract; ordinary Toolbox/MCP routes keep their existing behavior. The route's
captured definition is retained across removal/replacement rather than resolving
a possibly different definition after wrapper completion. Rust combines rendering
and metadata in one pure adapter and redacts native failure details rather than
publishing upstream structured exception diagnostics. Concludes-turn flags,
content projection/finalization hooks, PTC/run_code, rich block rendering and spill
remain open. Post-execute decisions and producer contexts are covered below.


## Scoped post-execute decisions

Kirin now implements the decision/replacement part of the pinned
[`postExecute` waterfall](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/index.ts).
`RuntimeScope::after_tools` owns registration-order callbacks across the visible
ancestry. Snapshots retain exact policies and output contracts through disposal,
route replacement and parent changes. Every callback receives the same immutable
normalized result; repeated `next` consumes the remaining listeners, and only the
final decision is applied. Installing/removing a policy advances cache epochs.

`ToolPostDecision` has private checked state. Constructors and decoding reject
ambiguous content-plus-value replacements, unknown fields, invalid blocks and
oversized/deep JSON. Explicit null is preserved as a value replacement. Accepting
content preserves canonical value/metadata, clearing stale model text; accepting a
value revalidates/renders with the captured native contract. Error results cannot
be resurrected by value replacement. Legacy/MCP routes support accept, content and
block; they cannot gain a native value contract through post decisions. Blocking
clears the original value, structured data, metadata and projection. Callback
errors/panics produce generic error results, preserving mutation verification.

The [shared fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_post_policy.json)
and [actual-runtime runner](../scripts/check_tool_post_policy_reference.mjs) cover
14 cases: default accept, value/null/content replacements, empty content/feedback,
block, policy/schema failure, error acceptance and attempted resurrection, nested
and repeated delegation. The runner verifies the same source/data hashes and
TypeScript version as the existing pinned ToolRuntime runner. Run it with:

```sh
node --experimental-vm-modules scripts/check_tool_post_policy_reference.mjs \
  /path/to/pinned/reference /path/to/typescript/lib/typescript.js
```

[Rust tests](../crates/kirin-runtime/tests/tool_post_policy.rs) add constructor/wire
bounds, legacy data retention, exact ownership/capacity/cache epochs, panic
redaction and controlled cancellation/disposal interleavings. An independent PBT
checks 64 histories of 1–40 operations: install/replace/remove policy slots, rebind
parents, close owners and call. The model stores only owner/mode/order and predicts
visible callback order, render counts, errors, values and text after every step.
There is no persistence in this registry property. Separate
[Engine/FileStore integration](../crates/kirin-cli/tests/tool_middleware.rs) reopens
checkpoints across seven post outcomes (block, error, panic, cancellation, valid or
invalid replacement, content replacement), retaining one real mutation and one
fresh verification for every case.

Boundaries: rich execution context,
projection/finalization, PTC/run_code and spill are still open. Pre-dispatch denials,
cache hits, controls and outer dispatch errors bypass this post pipeline. The
captured native definition is deliberately retained instead of resolving a new
route after the await. Rust redacts host failure payloads and clears stale model
projections on content replacement. Awaited registry cancellation lets callbacks
settle, but outer Engine timeouts or dropped futures cannot promise quiescence;
trusted host adapters must not detach effects. These tests do not establish full
DeepSeek Harness parity or concurrent linearizability.


## Producer-authored additional contexts

Kirin implements the additional-context composition in the pinned
[`postExecute`, `normalizeDispatchResult` and `toolAbortedResult`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/index.ts).
Accepted plain/content/value results retain body contexts followed by decision
contexts. A block discards the original contexts and retains only the decision's
contexts. Policy failures are redacted and discard their unfinished context result.
Authored native successes normalize their values while preserving their authored
context list. Cancellation after awaited settlement preserves generated contexts
on an error result, without retaining a successful canonical native value.

The [shared fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_contexts.json)
contains 11 actual-runtime cases: accept/content/value/block, empty and combined
contexts, failed-result acceptance, attempted resurrection and throwing policy.
The [runner](../scripts/check_tool_context_reference.mjs) imports the SHA-256-verified
actual Cordis/ToolRuntime graph at the same pinned commit and TypeScript 6.0.3 as
the existing reference runners. Run with:

```sh
node --experimental-vm-modules scripts/check_tool_context_reference.mjs \
  /path/to/pinned/reference /path/to/typescript/lib/typescript.js
```

[`ToolContext`](../crates/kirin-core/src/types/tool_context.rs) has private checked
state. Construction and decoding validate stable ID, source kind, known block
shapes, notice summary and snapshot sections; unknown source forms and extension
blocks remain bounded opaque JSON. Notice summaries are single-line and at most
120 UTF-16 units. Per-context limits are 256 blocks and 2,000,000 encoded bytes;
block/source nesting is limited to 64 JSON edges. Each attached list is at most
256 contexts and 2,000,000 encoded bytes. User role is fixed by the message variant,
so decoding cannot inject another role. `ToolResult`, `ToolPresentation` and
`ToolPostDecision` expose checked context builders; the result wire key is
`additionalContexts`. Canonical model-facing tool output excludes these messages.

Engine stores a FIFO in its checkpoint while other calls in the current batch
remain pending. Settling or repairing the final call drains it into separate
`Message::ToolContext` entries after all tool results. Verification readback
contexts also queue while a batch is pending. Context-bearing reads bypass the
result cache. Older checkpoints without the queue field remain readable; a
checkpoint with queued contexts and no pending calls is rejected. Pruning does
not erase context-bearing or native-value results. Contexts have their own checked
size limit and do not consume the tool presentation budget; replacing oversized
tool output with an error retains its separate contexts. The bundled Chat Completions
and Messages adapters send text contexts as user content. Session search indexes
only text blocks, excluding reasoning, extension payloads and source metadata.

[Core tests](../crates/kirin-core/tests/tool_contexts.rs) include an independent
sequential PBT with 32 histories, each up to 21 operations including an initial
start. Its command enum covers start, local settlement, FileStore reopen, invalid
token, cancellation and resume. The oracle stores only round/waiting state,
expected delivered FIFO and body count. The history budget keeps compaction outside
this property. Every step checks messages, queued order,
pending count, body calls (including cache bypass), message validity and idempotent
repair against the real Engine and on-disk FileStore. Incompatible start and
replayed settlement commands assert rejection rather than being discarded.
Separate tests cover checked wire/size/depth bounds, interrupted-batch repair,
pruning, [protocol projection](../crates/kirin-model/tests/tool_contexts.rs),
[scoped cancellation/composition](../crates/kirin-runtime/tests/tool_contexts.rs)
and [search after reopen](../crates/kirin-store/tests/message_search.rs).

Boundaries: rich blocks and attachment handles survive core/persistence round
trips. Attachment handles are bounded opaque objects; host adapters validate and
resolve their service-specific schema. Bundled model routes explicitly reject
unsupported rich context blocks.
Full rich rendering, upstream execution context services,
projection/finalization hooks, PTC/run_code and result spill remain acceptance
work. Queue durability covers committed settlements; dropping an in-flight outer
future cannot guarantee that a producer finished or that uncommitted context was
saved. These sequential histories do not establish concurrent linearizability or
full DeepSeek Harness parity.


## Native bodies can defer checked contexts through dispatch

The pinned [`ToolRunContext.deferContext` and `dispatchScheduledExecution`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/index.ts)
own a queue separate from a wrapper's returned result. After body/wrapper
normalization, this queue precedes the returned contexts. Body failure and
cancellation preserve it; replacing or copying the result does not erase it.
Repeated delegation contributes to the same queue. A wrapper that throws instead
of returning a result discards the unfinished queue. Post policies subsequently
apply the normal accept/block rules.

The [shared 18-case fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_deferred_contexts.json)
and [actual ToolRuntime runner](../scripts/check_tool_deferred_context_reference.mjs)
exercise success, body failure, invalid output, replacement/copy/revival,
short-circuit, repeated delegation, wrapper failure, post content/value/block/
failure, cancellation and cleanup after cancellation. The runner checks complete
source metadata/content and FIFO order using the SHA-256-verified Cordis and
ToolRuntime graph at the pinned commit and TypeScript 6.0.3:

```sh
node --experimental-vm-modules scripts/check_tool_deferred_context_reference.mjs \
  /path/to/pinned/reference /path/to/typescript/lib/typescript.js
```

Kirin's [`ToolRunContext::defer_context`](../crates/kirin-runtime/src/tool_output.rs)
accepts only checked `ToolContext` values. Each append checks the aggregate
256-context/2,000,000-byte limits before committing; failure preserves the previous
queue. Dispatch prepends accepted contexts exactly once after wrapper normalization
and before post policies. If the deferred and authored queues together exceed
the limits, settlement returns a checked error without contexts or a turn-conclusion
marker. Existing Rust wrapper failures remain typed errors instead of upstream's
materialized error results; both discard their unfinished queue.

Clones share a per-dispatch FIFO and expire on settlement or future drop. An append
and settlement synchronize through one mutex: an accepted racing append belongs
to that result; a later append is rejected. Cancellation cleanup can append while
the dispatch is live. Expiration and checked bounds are stricter host guarantees
than the upstream mutable callback. Dropping the unfinished outer future discards
uncommitted contexts rather than promising durability before settlement.

[Runtime tests](../crates/kirin-runtime/tests/tool_deferred_contexts.rs) include the
shared cases, aggregate byte/count bounds, combined result overflow, direct native
dispatch, dropped futures and 32 real-thread settlement races. An independent
64-history command PBT covers defer/clone/conclude/cancel, success/failure and
wrapper copying across two executions, checking stale handles and exact FIFO
contents. Its minimized cancellation-plus-copy failure is retained as a regression
seed and as an actual-runtime fixture case. These race probes are regression
evidence, not an exhaustive concurrency proof. Full execution-context services,
rich projection/finalization, PTC and result spill remain acceptance work.

## Successful tools can conclude an agent turn

At the pinned commit, [`ToolRunContext.concludeTurn` and result normalization](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/index.ts)
carry this execution's request only on a successful result. Authored native
wrappers normalize against execution-owned authority. Post-content replacement
preserves the marker; post-value replacement re-renders it from the same execution;
blocks and failures clear it. The pinned
[`executeToolCalls`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent-loop/src/tool-calls.ts)
is also executed with the actual ToolRuntime and Session in eight batch cases:
exclusive/parallel scheduling crossed with all four combinations of two tools'
conclusion requests. Both bodies run and tool results commit in model order.
Host wiring supplies only the initiating session and parallelism configuration;
the complete Agent/AgentLoop state machine is not loaded. Static inspection of
[`Agent`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/agent-loop/src/agent.ts)
shows that the returned conclusion avoids another model request.

The [shared 14-case fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_conclusion.json)
and [actual ToolRuntime runner](../scripts/check_tool_conclusion_reference.mjs)
cover ordinary/terminal success, body failure/panic, invalid native value,
post-block/throw/content/value, authored copies, forged and short-circuited flags,
a wrapper reviving a body failure, and cancellation. The runner uses the same
SHA-256-verified Cordis/ToolRuntime source graph and pinned TypeScript as other
reference runners:

```sh
node --experimental-vm-modules scripts/check_tool_conclusion_reference.mjs \
  /path/to/pinned/reference /path/to/typescript/lib/typescript.js

node --experimental-vm-modules scripts/check_tool_conclusion_scheduler_reference.mjs \
  /path/to/pinned/reference /path/to/pinned/agent-loop/reference \
  /path/to/typescript/lib/typescript.js
```

The scheduler runner additionally checks the SHA-256 of `agent-loop/src/tool-calls.ts`
at the same pinned commit and bridges its three runtime imports to the actual
already-verified module namespaces. Both reference roots may be the same checkout.

[`ToolRunContext`](../crates/kirin-runtime/src/tool_output.rs) is minted only after
call validation, shared by delegations within one native dispatch, and closed by
a drop guard. Requesting conclusion is idempotent while live and fails after
settlement, cancellation or dropping its owning future. The original
`ToolValueExecutor::execute` remains compatible; contextual bodies override
`execute_in_context`. Trusted generic tool adapters can use checked
`ToolResult::try_with_conclusion`; decoding an error with `concludesTurn: true`
fails. The control marker is excluded from model-facing tool text.

Engine checkpoints a committed request while local/approval work remains,
bypasses the result cache for terminal reads, and drains the batch before ending
the turn. Pending mutation verification must complete; failed verification leaves
a resumable `NoProgress` result with the request retained. Verification readbacks
are harness work and do not forward turn control. A successful drain returns
`ToolConcluded` with empty output and no synthesized assistant answer or extra
model invocation. CLI success status recognizes this termination. A newly admitted
prompt starts a fresh turn, and settlement clears consumed control state. Turn
completion does not alter task completion state.
Local results pass the same output-size bound as external adapter results before
verification and commitment; oversized successes lose their conclusion request.

[Core tests](../crates/kirin-core/tests/tool_conclusion.rs) include an independent
32-case command property of up to 17 operations, including an initial start:
start with/without conclusion, local settlement with/without conclusion, reopen,
resume, bad tokens and cancellation. The model tracks round, waiting/requested
state and body count. Each step reloads the actual FileStore, checks pending work,
committed request state, body/cache behavior and transcript validity. Rejected
commands must preserve messages and control state. History budget excludes
compaction from this property. Focused cases cover wire validation, completed
request replay, verification across reopen, oversized adapter/local results and
preservation of an unfinished task. [Runtime tests](../crates/kirin-runtime/tests/tool_conclusion.rs)
share the actual-runtime fixture and reject retained control handles after
settlement or an explicitly dropped native future. Direct native invocation also
rejects a successful conclusion if the body cancels its execution token.

Boundaries: the full upstream execution context (nested dispatch, service handles,
projection/finalization, PTC/run_code and spill) remains acceptance work. Rust's
verification and local suspension behavior are host-specific extensions. Sequential
FileStore histories do not establish concurrent linearizability, and expiring a
control handle cannot guarantee that a detached external effect stopped.


## Definition-owned final content transforms

The pinned [ToolRuntime `finalizeContent`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/index.ts)
captures a synchronous tool-owned callback at execution creation and calls it once
on the complete normalized outcome after post policies, including pipeline errors
that bypass post policies. Returning undefined preserves content. Replacements
preserve every other registry-owned field. A thrown callback produces an error
without invoking the callback again.

Kirin's [`ToolOutput::finalize_content`](../crates/kirin-runtime/src/tool_output.rs)
implements this boundary for visible native routes, direct native execution and
checked execution. The immutable admitted route retains its callback across
registration replacement and disposal. Results entering finalization already
include deferred contexts and authoritative turn control. None returns the
original result unchanged; replacement changes only content and clears the Rust
`model_text` projection. Errors, panics and invalid replacement blocks produce
`tool content finalization failed`, clearing success data and control.

The [26-case shared fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_finalization.json)
executes through both Rust and the actual SHA-256-verified ToolRuntime/Cordis
graph, with the previously recorded commit and TypeScript 6.0.3:

```sh
node --experimental-vm-modules scripts/check_tool_finalization_reference.mjs \
  /path/to/pinned/reference /path/to/typescript/lib/typescript.js
```

The [runner](../scripts/check_tool_finalization_reference.mjs) checks single
invocation, input success/failure and selected pre-finalization content, canonical
values, metadata, contexts, final content and turn control. Cases cover body
failure/panic/invalid output/cancellation, wrappers, post replacement/block/failure,
pre deny/cancel/failure, precancellation, empty/no replacement, and finalizer
failure. Private error text is deliberately not compared. Upstream accepts some
JSON content shapes and argument shapes that Rust rejects; invalid block and
argument validation are additional Rust tests, not claimed shared parity.

Rust preserves its typed error contract: a changed model-facing failure is carried
by checked [`ToolFailurePresentation`](../crates/kirin-core/src/types/tool_failure.rs),
which requires an error result and retains the original cause. Engine uses that
cause for read retries and mutation accounting before persisting the presentation.
The wrapper guard also examines the original cause, so a presented no-dispatch
claim cannot erase a body invocation. No replacement preserves existing typed
errors. Hidden/unknown routes have no native finalizer. A dropped unfinished
future does not claim a settled result or call finalization.

[Runtime tests](../crates/kirin-runtime/tests/tool_finalization.rs) additionally
cover direct/checked paths, invalid content, stale definitions, captured callbacks
across in-flight replacement, dropped futures and forged presented denials. A
64-history command PBT uses an independent registration model to check exact
callback counts through registration, disposal, execution and cancellation.
[Core integration tests](../crates/kirin-core/tests/tool_failure_presentation.rs)
exercise denied/stale/cancelled mutations, unknown mutation outcomes and transient
read retries against MemoryStore and FileStore, including reopen.

Validation for this change: 114 Rust tests across the nine related runtime and
six core integration suites passed, including the new 64-history PBT. The actual
pinned ToolRuntime passed all 26 shared fixture cases. Workspace all-target Clippy
with warnings denied, formatting and diff checks also passed. This is focused
regression coverage; the complete workspace test suite was not rerun for this
change.

This closes final content transformation for the implemented native pipeline.
The separate before-post `projectContent` hook, full execution identity/services,
post-policy handling of pre-dispatch errors, PTC/run_code and result spill remain
acceptance work. In particular, Rust still returns typed errors for pre-dispatch
rejection instead of feeding them through post policies. MCP, skills and broader
Hermes distribution/runtime acceptance retain their previously documented gaps.

### Before-post native content projection and rejected-call post policies

The same pinned ToolRuntime's `projectContent` stage now has a native host
adapter counterpart, `ToolOutput::project_content`. It runs once on the captured,
normalized outcome before the captured post-policy waterfall. Returning `None`
preserves identity and the model projection; returning checked content changes
only content and clears `model_text`. Canonical values, metadata, deferred
contexts and authoritative turn control survive successful projection. A post
content/value replacement remains authoritative and does not project again.

Checked pre-policy and guard denials, approval cancellation and cancellation
after admission now enter projection and post policies. Pre-policy/approval
callback exceptions, guard panics, wrapper pipeline exceptions, invalid arguments,
stale definitions and precancellation bypass these stages but still reach the
captured finalizer. A projection error, panic or invalid block skips post policies,
clears success data, contexts and turn control, and reaches finalization as a
redacted checked failure. Direct native execution also settles cancellation after
projection before finalization.

Typed failures keep their original operational cause through projection and post
replacement. A no-op accept preserves the original typed error; changed failure
presentation uses checked `ToolFailurePresentation`. A callback returning a typed
denial error is still a pipeline exception, distinct from a checked deny decision.
This distinction prevents display changes from changing dispatch accounting.

The [27-case shared fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_projection.json)
runs through both Rust and the actual SHA-256-verified ToolRuntime/Cordis source
graph at `687f282e8625c6b8d11ff58211a90524be2e4317`, using TypeScript 6.0.3:

```sh
node --experimental-vm-modules scripts/check_tool_projection_reference.mjs \
  /path/to/pinned/reference /path/to/typescript/lib/typescript.js
```

The [actual runner](../scripts/check_tool_projection_reference.mjs) and
[Rust adapter](../crates/kirin-runtime/tests/tool_projection_reference.rs) check
project/post/finalizer invocation counts, failure classification, content entering
post policy, resulting content, canonical value/metadata, contexts and turn
control. Cases include no/empty replacement, post content/value replacement,
blocking, body errors/panics/invalid output/cancellation, pre and guard rejection
versus exceptions, precancellation, wrapper replacement/failure, projection
failure, context/conclusion preservation and clearing, and finalization order.
Private exception strings are deliberately not compared.

[Additional Rust tests](../crates/kirin-runtime/tests/tool_projection.rs) reject
invalid content and cover direct/checked execution, stale definitions, argument
validation, projection-triggered cancellation, captured callbacks across disposal
and replacement, and dropped unfinished futures. A 64-history command PBT with
up to 49 commands uses an independent stage model. It compares each registered
callback's entire trace after every registration/replacement/removal, pre-policy
change/removal, and direct/checked scoped call with cancellation or stale
expectations. This is an in-process registry/lifecycle property, not a persistence
or concurrency claim.

Validation for this change: all 123 Rust tests in the eleven related runtime and
six core integration suites passed. The strengthened projection PBT and its eight
companion tests also passed a final rerun. The actual pinned ToolRuntime passed
all 27 projection cases and all 26 existing finalization cases. Workspace
all-target Clippy with warnings denied, formatting and diff checks passed. This
is focused regression coverage; the complete workspace test suite was not rerun.

This closes the before-post hook and the checked rejection/post-policy gap listed
in the previous section. Rust retains its stricter checked-content contract and
typed cancellation seam: a wrapper returning `Error::Cancelled` is a settled
cancellation, whereas an ordinary wrapper adapter exception bypasses post policy.
Full execution identity/services, PTC/run_code, result spill, richer context
rendering and broader Hermes distribution/runtime acceptance remain comparison
work, alongside the previously recorded MCP and skills boundaries.

### Commit-pinned GitHub skill catalogs and metadata search

The pinned Hermes GitHub source lists immediate visible child directories, inspects
`SKILL.md`, then searches a case-insensitive substring across space-joined name,
description and tags. Nonempty `metadata.hermes.tags` takes precedence over top-level
tags; empty nested lists fall back to top-level tags. Distinct paths can publish the
same skill name. Kirin now exposes these behaviors through checked `SkillQuery`,
`GitHubCatalogEntry` and `GitHubCatalog` instances, `GitHubSource::catalog` /
`catalog_ref`, and `kirin skills search`. Omitting the query lists matching entries.
The caller explicitly supplies one repository and parent directory, and exactly
one of a full commit, branch/tag reference or default branch. Reference resolution
happens once within the shared operation deadline. Each result carries its exact
repository/path/commit for later acquisition, so branch movement does not silently
change the selected package. Discovery does not install, execute or grant trust.

The source reads a bounded recursive tree, selects only immediate child `SKILL.md`
files, verifies blob sizes and Git blob hashes, and validates each complete skill
with the existing parser before constructing metadata. There are at most 256 skills,
24,000 bytes per skill file and 2,000,000 bytes of metadata downloads; the tree is
limited to 20,000 entries / 8 MB. Tags are bounded strings. Queries are at most
1,024 bytes with no control characters, and output limits are 1–100. A query limit
does not skip validation of later entries. Existing fixed-origin credentials,
read-only retries and shared rate-limit cooldowns apply. Truncated trees, duplicate
scoped paths, link/submodule ancestors, corrupt metadata and missing blobs reject
the whole catalog. Cancellation and the total deadline cover resolution and all
metadata reads; no partial search result reaches CLI stdout.

`catalog_cases.json` supplies one listing and 22 shared query cases, including
case folding, Japanese text, cross-field matches, nested-tag precedence/fallback,
duplicate names, hidden/underscore/nested-directory exclusions and result limits.
The Rust cases cross the controlled HTTP tree/blob boundary.
`scripts/check_skill_catalog_reference.py` verifies SHA-256 of the two pinned
Hermes files,
[`tools/skills_hub_github.py`](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_github.py)
and [`tools/skills_hub_models.py`](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_models.py),
then executes their unchanged `search`, `inspect` and
`_list_skills_in_repo` method ASTs, four query/frontmatter helpers, three path/cache
helpers, provider lookup and `SkillMeta`. HTTP, grouping and cache are controlled
adapters, and PyYAML supplies the YAML interface for the string/list fixtures;
this is not a whole Hermes executable or production GitHub test. Reproduce with
`python3 scripts/check_skill_catalog_reference.py <pinned-github-source.py>
<pinned-skills_hub_models.py>` (PyYAML required).

A separate independent stateful property runs 64 histories of up to 16 generated
operations after initial discovery: move the remote head, observe another catalog,
search a retained observation, fetch its selected immutable package, cancel before
I/O, and reject an invalid query. Every step checks all retained snapshot commits
and names; fetches check the recorded revision and revision-specific binary bytes.
This exercises actual local HTTP, not a filesystem store or concurrent execution.
Focused tests also cover constructor membership, malformed metadata, byte/count
limits, missing/corrupt blobs, tree truncation, link rejection, cancellation and
timeouts during both resolution and metadata reads, root catalogs and empty scopes.

Validation: all 475 tests in `kirin-skill-github`, `kirin-skills` and `kirin-cli`
passed with `--test-threads=1`. Four existing executable tests timed out in the
first parallel run; the unchanged tests subsequently passed both separately in
serial and with their normal parallel execution. The pinned Hermes runner passed
all 22 shared queries. Workspace all-target Clippy with warnings denied passed.
The complete workspace test suite was not rerun.

This stage closed explicit single-repository listing and metadata substring search.
Multi-tap routing, provider filters and sidecar groupings were subsequently added
as described below, followed by bundled defaults and per-search tree reuse.
Cross-command catalog caching, additional registries and publisher authentication
remain work.
Kirin uses strict skill validation and rejects a failed catalog as a
whole; Hermes accepts looser metadata and can skip failed directories/taps. Remote
tree ordering is retained, without claiming arbitrary Contents API ordering or
malformed-input parity. Repository-root skills are fetched directly; a catalog
lists immediate child skills and does not include its own `SKILL.md`.

## Configured multi-tap GitHub search and category labels

The GitHub adapter now accepts checked `GitHubTap` instances with immutable commit
or branch/tag/default selectors and optional fallback category labels. Checked
`GitHubSearch` requests require 1–32 taps, the existing bounded query, and a bounded
provider input. Fields are private and tap deserialization re-enters validation;
unknown fields and invalid revisions/labels are rejected. The CLI exposes bounded
JSON configuration through `skills search-taps` before constructing credentials.

Provider routing uses the seven fixed repository mappings in the pinned Hermes
GitHub source. It skips mismatched taps before I/O, merges matching metadata in
tap order, deduplicates by repository/path and only then limits the result. The
first matching tap wins for the same identifier. Hermes's trust-preference helper
cannot change a tie here because a given repository/path has the same intrinsic
provider/trust mapping; Kirin does not infer admission trust from a provider label.
Repeated successful repository/reference resolutions share a commit within one
search, and identical pinned catalogs are memoized within that search. A later
search observes the remote head again; this is not cross-command caching.

A repository-root `skills.sh.json` is read from the same immutable tree as the
SKILL.md metadata, checked as a regular blob with exact size and Git SHA-1, and
included in the aggregate metadata budget. The sidecar is capped at 128 KB;
member keys and labels are bounded and checked, with at most 4,096 unique keys.
Groupings use the actual upstream `skills` member array. First membership wins,
including an empty title that permits fallback. A nonempty name grouping takes
precedence over a directory grouping and then the tap bucket. Invalid JSON or
an irrelevant JSON shape falls back; unsafe labels and integrity errors fail
that tap. Categories/provider labels do not participate in the text query.

Every configured tap has an explicit observed/failed/provider-skipped outcome.
Observed outcomes record the immutable directory and total validated catalog
entries. Per-tap failures contribute no entries and contain no arbitrary adapter
message, URL, token or server body. Cancellation and the single whole-search
deadline return an error with no report, even after earlier taps succeeded. The
single-catalog API remains all-or-nothing. Partial reports are output metadata,
not deserializable installation or trust authority.

`tap_cases.json` supplies nine shared cases layered on the existing catalog
fixture: ordered multi-repository merge, repeated identifiers, global limiting,
duplicate names, provider normalization and pre-I/O pruning, query matching,
category name precedence, first grouping/empty-title fallback, unknown provider,
and a failed tap. The reference runner verifies the same pinned source hashes as
the preceding catalog section and now also executes the unchanged static
`_parse_skillsh_groupings` method with the actual provider mapping constant.
HTTP, cache, trust and file fetching remain controlled adapters; this does not
execute a whole upstream application or prove live GitHub API behavior.

A separate independent stateful property generates 64 histories of up to 16
operations after an initial search. It models head moves, blob availability,
provider/query/limit changes, cancellation and retained immutable fetches. Every
step checks all retained entries against independent repository/revision/category
expectations. Search observations and request traces check filtering, failure
isolation and at-most-once successful reference resolution per search. Binary
fetch results are checked against the modeled immutable revision. This is real
local HTTP with controlled responses, not a filesystem or concurrent test.

Validation: all 64 GitHub adapter tests, 13 skill CLI executable tests, 26 CLI
library tests and two skill command parser tests passed (105 tests total).
The pinned Hermes runner passed the nine shared multi-tap cases and all 22
existing catalog queries. Workspace all-target Clippy with warnings denied passed.
The complete workspace test suite was not rerun.

Bundled default taps were subsequently added as described below. Remaining work
includes persistent catalog caches, other registries, publisher authentication and
broader installation conformance. Strict malformed-metadata/label and complete-catalog
rules remain intentional differences from Hermes's looser, directory-skipping
behavior. No whole-harness parity claim is made.

### Bundled GitHub taps and shared immutable trees

The CLI now accepts `skills search-taps --default-taps`, optionally combined with
`--taps extra-taps.json`. The validated `GitHubTap::try_defaults` constructor creates
24 default-branch directories from Hermes commit
`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`,
[`GitHubSource.DEFAULT_TAPS` and `__init__`](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_github.py#L206-L253).
`GitHubSearch::try_with_defaults` appends up to eight extra checked taps, retaining
the 32-tap total bound before filtering or I/O. Existing configured-only searches
keep their meaning. Neither list selection grants trust or installation authority.

The list preserves upstream directory order: OpenAI curated/system, Anthropic,
HuggingFace, NVIDIA, gstack, K-Dense scientific skills, then 17 OpenScience category
directories. Repository casing and trailing directory slashes are normalized through
checked construction. Science buckets are display fallbacks; pinned sidecar labels
still take precedence. A bundled address does not guarantee that its current remote
metadata satisfies Kirin's stricter validation.

Successful tree headers are validated and memoized by repository plus immutable
commit for one search, separately from directory catalogs. Each scope still checks
ancestor modes, duplicate paths, byte/count budgets and blob integrity. Failed
reads are not cached; a successful tree may be reused after one directory fails.
The 24 directories span seven repositories, so the synthetic complete-catalog test
requires seven reference resolutions and seven recursive tree downloads, rather
than 24 tree downloads. Additional duplicate directories reuse their catalog.
Caches end with the search; later calls observe fresh branch heads. This is bounded
per-search memoization, not a persistent catalog cache.

`default_taps.json` is a shared expected list. The hash-verified reference runner now
executes the unchanged upstream default-list assignment and constructor ASTs in
addition to the existing search/listing/inspection methods. It verifies all 24
ordered entries, defaults-plus-extra order and independent constructor lists.
Rust tests compare checked serialized addresses and labels with that expected list.
Focused real local HTTP tests verify default/extra merge order, deduplication,
one tree request per repository/commit and isolation of an invalid directory from
a valid directory sharing that tree. Executable tests cover defaults alone,
empty/one/eight extras, pre-credential rejection of nine extras and offline provider
skips. Parser tests require an explicit selection and allow both flags together.

A new independent stateful PBT generates 32 histories of up to 12 operations after
an initial search: head moves, missing/restored blobs, provider/limit/extra-count
changes and cancellation. It predicts each tap outcome and selected entry, checks
request counts, and rechecks all retained immutable results after every operation.
It exercises actual local HTTP with controlled responses; it does not prove live
remote catalog acceptance, persistence or concurrent search behavior.

Validation: all 68 GitHub adapter tests passed with one test thread. The first
parallel run reached the fixture's three-second acquisition deadline in an existing
malformed-reference test under heavy host load; that test and the full adapter
suite passed on the serial rerun without changing production or fixture deadlines.
The 26 CLI library tests, 23 CLI binary unit tests and 15 skill executable tests
passed (132 tests across these suites). The pinned runner passed default-list
construction, nine shared multi-tap cases and all 22 existing catalog queries.
Workspace all-target Clippy with warnings denied and formatting checks passed.
The complete workspace test suite was not rerun.

The previous category-filter work item was not supported by the inspected pinned
[GitHub source](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_github.py),
[unified search](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_search.py) or
[CLI search/browse paths](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/hermes_cli/skills_hub.py): categories there are labels,
not a search filter. No broader frontend category behavior or whole-harness parity
is claimed. Persistent catalog caching was subsequently added as described below.
Remaining distribution work includes additional registries, publisher
authentication and broader installation conformance.

### Optional persistent discovery cache

`skills search` and `skills search-taps` now accept `--cache PATH`. A separate
`kirin-skill-cache` crate implements the `CatalogCache` adapter with SQLite. The
default remains a fresh remote observation with no implicit cache directory.
The CLI lifetime is one hour, matching pinned Hermes
[`INDEX_CACHE_TTL`, `_read_json_if_fresh`, `_read_index_cache` and `_write_index_cache`](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub.py#L239-L270).
Library construction permits 1–86,400 whole seconds and rejects invalid TTLs
before filesystem effects. Database identity/version checks reject unrelated
databases; SQLite transactions make writes atomic across independent connections.
Successful stores retain at most 64 rows / 64 MiB of serialized metadata, with
a 16 MiB per-value cap, evicting oldest observations first.

Only address/name/description/tags/provider/category metadata is persisted.
Restoration enters checked constructors again, including catalog membership,
unique paths, provider derivation and label constraints. Keys include a versioned
digest of endpoint, credential identity and the checked tap selector. They do not
contain plaintext credentials. The full catalog is cached before query/limit
selection and fallback buckets; a later query cannot inherit a truncated result.
Provider exclusion happens before lookup. A warm reference can reuse its recorded
commit until expiry without a head/tree/blob request. Within one multi-tap search,
the first observation of a reference selects its commit for all its scopes;
conflicting cached scope revisions are ignored. Fetches and update probes do not
use the catalog cache, and discovery metadata grants no installation authority.

Expired, malformed, future-dated or wrong-scope/commit rows are misses. Runtime
cache read/write errors fall back to remote discovery; invalid CLI cache setup
returns an error. Cache I/O shares discovery cancellation/deadlines. Blocking SQLite
work runs outside the async executor; an already dispatched metadata write may
finish after its caller is cancelled. This does not install or execute a skill.

Hermes uses JSON files and modification times; Kirin uses explicit observation
seconds and SQLite. Both accept the expiry second and UTF-8 BOM JSON. Hermes's
helper accepts future modification times; Kirin deliberately treats future
observations as misses. Authentication-separated keys, checked restoration,
capacity limits and explicit opt-in are intentional differences. Omitting the
flag requests fresh metadata without replacing an existing persistent cache.

`scripts/check_skill_cache_reference.py` hash-verifies the pinned facade and
executes its three unchanged cache helper ASTs, with a controlled clock/directory
and actual temporary filesystem reads/writes. The shared eight-case fixture covers
fresh/inclusive/expired/future times, malformed/missing JSON and a BOM; it explicitly
records the future-time difference. This is helper-level evidence, not a run of
the whole upstream application.

The SQLite stateful PBT uses 48 shrinkable histories of up to 24 operations:
store/overwrite, time advance or rewind, reopen, corrupt and repeated load. A small
independent model holds version/time pairs and compares every key after every
step, also rechecking retained immutable results. Separate examples cover byte/row
eviction and simultaneous writers on two connections. Construction also checks
the exact version-one schema and rejects altered constraints or added triggers,
even when application/version identifiers match. GitHub tests use actual
local HTTP plus a controlled cache adapter for reuse, expiry, corruption,
credential/selector isolation, incompatible scope commits, failure fallback,
provider skips, cancellation and deadlines. CLI executable tests seed a real
SQLite cache, then read it from separate search/search-taps processes with outbound
HTTP directed to an unavailable proxy. These boundaries are tested separately;
the HTTP fixture is not a live GitHub/SQLite integration or a concurrency proof.

Validation: all 76 GitHub adapter tests, seven SQLite cache tests, 26 CLI library
tests, 23 CLI binary unit tests and 17 skill executable tests passed (149 tests
across these suites), with one test thread. The checked-cache regressions and
CLI flag test failed before implementation; the altered-schema regression also
failed before the schema check was added. The pinned runners passed the 24 default
taps, nine multi-tap cases, 22 catalog queries and eight cache helper cases.
The complete workspace test suite was not rerun.
Workspace all-target Clippy with warnings denied and formatting checks passed.


### Opt-in text tool-result spill

The new [`kirin-spill`](../crates/kirin-spill/src/lib.rs) crate separates a checked
storage request/reference contract from the text post policy. The Unix local
backend writes the exact concatenation of ordered text blocks, including NUL,
CRLF and Unicode. Its namespace hashes the complete principal/tenant/session
identity; exclusive random filenames never replace an earlier artifact. Existing
roots must be owned by the current user and mode `0700`; newly created directories
use `0700` and files `0600`. Descriptor-relative no-follow opens, inode checks
around writes and final permission checks reject root/session replacement.
Trusted parent directories are a host precondition. This is filesystem hardening,
not a sandbox or an authorization service for subsequent reads.

Register the policy first on a session-owned scope. It waits for later post
policies, honors blocks and canonical value replacements, and bounds only settled
text content. Native JSON values, structured content, metadata, additional contexts
and conclusion control survive. Text previews retain contiguous Unicode-safe head
and tail segments and a retrieval notice within the configured UTF-8 text-byte
budget. JSON framing and canonical values are outside that budget. Unsupported
content, oversized input, tiny budgets and reader tools pass through. Storage
errors, unwinding panics, invalid byte counts or an oversized notice preserve the
original decision and increment a payload-free counter. The backend is awaited;
a dropped caller can leave an already dispatched blocking write running. Final
content hooks can subsequently replace the preview.

Reference inspection used the pinned DeepSeek
[`AbstractSpillStore` contract](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/spill/spill/src/types.ts),
[`SpillPolicy`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/spill/spill-policy/src/index.ts)
and [`local store`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/spill/spill-local/src/store.ts).
The [24-case shared fixture](../crates/kirin-spill/tests/fixtures/deepseek_text_retention.json)
and [reference executor](../scripts/check_spill_retention_reference.mjs) hash-check
and execute the entire actual pinned `retainContent` module with an explicit UTF-8
byte-pricing callback and TypeScript 6.0.3. They compare head/tail text and omitted
bytes for ASCII, Japanese/emoji, NUL/CRLF, ordered blocks and empty blocks. This is
pure helper evidence; it does not run the actual SpillPolicy, model-token pricing,
images, PTC or the upstream storage lifecycle.

To reproduce, supply the pinned source tree and the TypeScript 6.0.3 compiler:
`node --experimental-vm-modules scripts/check_spill_retention_reference.mjs /path/to/deepseek-source /path/to/typescript/lib/typescript.js`.

The Rust retention property compares 256 generated Unicode strings/budgets with
an independent scalar-sequence model. The storage PBT exercises 48 shrinkable
histories of up to 24 commands: save under three complete identities, reopen,
change session permissions and observe. After every command it compares retained
immutable artifacts with a small independent map, including rejected writes and
absence of extra files. This is sequential state-machine evidence. A separate
12-writer test checks unique artifacts and exact content under controlled
concurrency; it is not a proof over arbitrary interleavings.

[Runtime tests](../crates/kirin-spill/tests/policy.rs) exercise the real registry
waterfall, downstream blocks/content replacements, errors, fallback and failure
accounting. The panic regression failed before containment was added, and the
initial storage and policy behavior tests failed before implementation.
[Engine/FileStore integration](../crates/kirin-spill/tests/engine.rs) checks the
actual model/tool loop, native canonical values, metadata, additional context and
preview persistence, then drops and reopens both adapters and verifies the full
artifact. It also verifies that a canonical value replacement bypasses spill.

This increment is an opt-in SDK adapter, with a Unix local backend. Hosts supply
authorized retrieval tools and own artifact quotas/cleanup. CLI composition,
model-token/image budgeting, PTC/run_code output integration, automatic retention
sweeps and inherited fork-reference handling remain acceptance work. Artifacts
persist after drop; a failed notice can leave an orphan for host cleanup. These
gaps retain the open result-spill work in the tool-pipeline inventory.

Validation: all 16 spill tests and 33 related runtime tests passed, with one test
thread. These include 48 storage histories and 256 retention cases; the 24 actual
pinned helper cases also passed. Workspace all-target Clippy with warnings denied,
formatting and diff checks passed. The complete workspace test suite was not rerun.


### Scope-bound spill retrieval and CLI composition

The checked `SpillRead` and `SpillPage` contracts add bounded UTF-8 byte paging.
`LocalSpillStore` authorizes the complete principal/tenant/session identity before
opening an artifact. Only the exact locator spelling under that identity is
accepted. Descriptor-relative no-follow opens reject aliases, symlinks, hardlinks,
non-regular files and files without owned `0600` permissions; root/session
identity and `0700` permissions are checked around reads. A nonblocking open
prevents a substituted FIFO from hanging before its file type can be checked.
Each page reads at most 65536 bytes, keeps complete Unicode scalars and checks
observed size/timestamp changes. Trusted ancestors and host process isolation
remain preconditions; these checks are not a filesystem sandbox.

`SpillConfig` composes an immutable host configuration with a separately bound
`SpillToolbox` for each checked session. The decorator forwards inner checked
execution, typed denials, dynamic routing, instructions, cache epochs and control
visibility. It bounds settled text while preserving native values and metadata,
and adds `spill_read`, rejecting reserved-name collisions. Retrieval is uncached,
accepts no model-authored identity, and bypasses spill to avoid a recursive loop.
Its bounded JSON text page can exceed the configured inline preview budget.
The SDK post policy and decorator share the same failure-contained preview path;
the decorator runs outside native finalizers, while the post policy participates
inside the native waterfall.

CLI `run`, `task`, `serve` and `mcp` commands opt in through checked `spill`
configuration. Deserialization rejects invalid budgets and unknown fields before
resource startup; opening the private local store precedes MCP connections.
Configuration requires process restart. An omitted setting preserves the
existing toolbox. The runtime binds the host identity and invocation session;
restarting with that same identity can retrieve earlier artifacts.

The [retrieval state machine](../crates/kirin-spill/tests/retrieval.rs) runs
48 shrinkable histories of up to 24 commands over three fixed identities: save,
read at generated byte offsets/limits, change permissions and reopen. After every
command it compares authorization and Unicode page contents with an independent
text model, then rechecks every retained artifact, including after rejected
commands. This is sequential evidence; existing controlled concurrent-write
coverage remains separate. Focused tests cover checked wire configuration,
page progress/overflow, aliases, links, permission changes, FIFO rejection and
replaced roots. Separate adapter-boundary tests reject incorrect reader offsets
and oversized pages, and check pre-cancelled dispatch.

The [executable integration](../crates/kirin-cli/tests/spill_cli.rs) runs the real
CLI against a local model endpoint and nested stdio MCP server. It verifies the
preview notice, complete retrieval, retrieval after process restart, and refusal
from another session. Invalid-budget/public-root cases assert failure before an
MCP startup marker or session state is created. The retrieval and executable
behavior tests failed before their implementation was added.

This closes CLI spill wiring and supplies authorized retrieval. Model-token and
image budgets, authorized artifact search, PTC/run_code integration, quotas,
automatic retention and inherited fork references remain acceptance work. No new
upstream conformance claim is made beyond the preceding pinned pure-helper
fixture. Full text persists until the host removes it.


Validation: all 22 spill tests, 33 related runtime tests, 29 selected CLI runtime
and integration tests, 23 CLI binary unit tests and nine existing executable tests
passed with one test thread (116 tests across these suites). The spill properties
include 48 storage histories, 48 retrieval histories and 256 retention cases.
The complete workspace test suite was not rerun.
Workspace all-target Clippy with warnings denied, formatting and diff checks
passed.

### Authorized literal search within spill artifacts

`SpillSearch::try_new` requires a checked host scope and validates locator encoding,
a nonempty literal query of at most 1024 UTF-8 bytes, byte offset and bounded window.
Each search performs one authorized `SpillReader` operation (at most 65536 bytes) and
returns its first case-sensitive match as an absolute start/end byte range.
Continuation advances past the match's first scalar to preserve overlapping
matches, or retains enough overlap when no match is found. A short custom
reader page that cannot establish safe continuation is rejected. The result
types have private fields and checked construction; external data cannot bypass
query/window validation.

The session-bound toolbox and CLI expose reserved, uncached `spill_search`,
forwarding the same checked routing and dynamic-definition checks as retrieval.
It accepts no caller-authored identity, bypasses spill and observes cancellation.
Callers follow `next_offset` until it equals `total_bytes` and use `spill_read`
around a match to obtain text. A null hit before that endpoint is not a claim
about the entire artifact. Sequential pages assume immutable artifacts; no
cross-call snapshot or content-version token is provided.

This is a Kirin search adapter over its checked reader, not a claim of matching
an upstream search tool. The pinned DeepSeek spill backend supplies files and
retrieval guidance for filesystem tools; its separate best-effort startup age
sweep remains unimplemented here. Model-token/image budgets, PTC/run_code,
quotas, automatic retention, inherited fork references and broader platform-tool
parity remain acceptance work.

The search state machine runs 48 shrinkable histories of up to 20 commands:
save, literal search, permission changes and reopen. Every search enumerates
all matches by following the public cursor and compares their positions with
an independent full-string model; every command rechecks all retained file
contents and artifact counts, including after rejection. Focused cases include
Unicode boundaries, overlapping matches, NUL text, empty/oversized queries,
invalid byte offsets and insufficient custom-reader overlap. Adapter tests
exercise foreign-session refusal, unknown arguments, reader-contract violations,
cancelled dispatch and stale definitions. The executable CLI integration searches
a nested MCP tool's spilled result, reads around the match, repeats after restart
and rejects another session.

Validation for this increment: 28 spill tests and 29 CLI regression tests passed
(57 total), including 48 mixed search histories. The complete workspace test
suite was not rerun.
Workspace all-target Clippy with warnings denied, formatting and diff checks
passed.


### Owned startup age retention for private spill artifacts

The pinned DeepSeek [local startup lifecycle](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/spill/spill-local/src/index.ts)
and [cleanup implementation](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/spill/spill-local/src/cleanup.ts)
start one best-effort sweep, use a strict modification-time cutoff, prune empty
sessions and join the same sweep on disposal. Kirin now supplies these behaviors
for its explicitly configured private Unix root. The CLI defaults to 30 days;
`cleanup_period_days: 0` disables cleanup. Checked constructors and wire settings
reject invalid periods, with a supported integer range of 0 through 4294967295.

`SpillCleanup::try_new(days, now)` captures a checked cutoff. The public one-shot
`LocalSpillStore::cleanup` returns counts without paths or payloads. Enabled
cleanup requires a Tokio executor and returns a validation error outside one;
disabled cleanup needs no executor and performs no I/O.
`try_start_cleanup` registers a worker with `RuntimeScope`; setup never waits on
filesystem work, and disposal joins that exact worker even after a cancelled
waiter. Entry failures are contained and counted; startup filesystem failure is
reported when the worker finishes without failing the command. The CLI creates
its owner before opening spill storage and joins the worker even when later
startup validation fails. SDK `LocalSpillOptions::try_open_in` registers the same lifecycle;
`try_open` remains storage-only. Explicit owner disposal must precede executor
shutdown.

The sweep only visits exact 64-hex session directories and generated artifact
names. It requires owned private directories, regular owned 0600 files and a
single hard link. Descriptor-relative no-follow operations revalidate root,
session and artifact identity before deletion. Root advisory locks serialize
cooperating writes and sweeps across store instances/processes; fresh open file
descriptions ensure same-process writers also serialize. Empty session pruning
cannot race a cooperating save, which recreates a pruned session as needed. The
configured root is never removed. Trusted parent ancestry and isolation from
uncooperative same-user processes remain host responsibilities; this does not
provide protection against such a process racing the last check and unlink.

There are deliberate differences: DeepSeek uses 12-hex session names, permits a
broader set of regular files inside its sessions, and discovers/prunes prior
generated default temporary roots. Kirin retains its exact private namespace and
requires an explicit stable root; it does not scan other temporary roots.
Modification times are the retention clock, not access times or durable reference
counts. Expiration can invalidate references retained by session history. There
is no periodic sweep, disk quota or clock-restoration policy. Model-token/image
budgets, PTC/run_code integration and inherited fork references remain open.
This increment is source-informed implementation and native regression evidence,
not a new shared upstream cleanup conformance claim.

The cleanup state machine generates 48 shrinkable histories of up to 24 commands:
save Unicode text, alter modification time, sweep at an explicit time, reopen,
and change root permissions. After every command, an independent age model
checks artifact existence, unchanged retained bytes and exact remaining session
directories, including after rejected commands. Focused tests cover nanosecond
cutoff boundaries, disabled cleanup with a replaced root, links/FIFOs/foreign
entries, private permissions and best-effort startup failure. Separate controlled
concurrency checks interleave independent writers with sweeps and prove owned
shutdown waits after cancelling a disposal waiter. A real CLI child dispatches
its model while cleanup is blocked on a root lock, waits at exit until that lock
is released, preserves fresh artifacts, and tests default/disabled/one-day modes.
The cleanup tests first failed on the missing public API before implementation.
Additional regressions first reproduced an executor-free cleanup panic and a
failed CLI startup returning before its accepted sweep finished; both paths now
have explicit handling.

Validation for this increment: all 342 `kirin-spill` and `kirin-cli` tests passed,
including the 48 mixed cleanup histories and the existing retrieval/search,
MCP, skills, streaming and durable-session regressions. The complete workspace
test suite was not rerun.
Cleanup-filtered regressions also passed after final lint fixes. Workspace
all-target Clippy with warnings denied, formatting and diff checks passed.

### Fixed-density token budgets for text spill

The pinned DeepSeek [meter estimate](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/llm/token-meter/src/estimate.ts)
prices each text block as `ceil(UTF-16 code units / 4) + 4`.
Its [spill policy](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/spill/spill-policy/src/index.ts)
reserves the retrieval notice and gap, then applies ordered head/tail retention
to individual blocks before merging adjacent text. Kirin now provides that
text-only estimate and retention path through `SpillPolicy::try_new_tokens`,
`SpillConfig::try_new_tokens` and `LocalSpillOptions::try_new_tokens`.
This is the pinned fixed-density heuristic, not an exact model tokenizer.

The CLI accepts `max_inline_tokens` instead of `max_inline_bytes`. Exactly one
budget is required; existing byte configurations and constructors retain their
behavior. Token caps are checked integers from 0 through 9007199254740991.
The options byte accessor now returns `Option<usize>`, with `None` in token mode;
the new token accessor returns `Option<u64>`. Wire decoding, SDK construction
and per-session composition all use checked admission. Zero requests retention
but cannot fit a recovery notice, so the original result remains and a failure
is counted. It does not disable spill. Unsupported content and read tools pass
through; storage failures, panics, incorrect saved sizes or an oversized notice
also retain the original result. The 16 MiB full-text safety bound still applies.

`TokenTextRetention` preserves whole scalars, contiguous ordered ends and exact
omitted UTF-8 bytes. Each side receives half the estimated content budget and
pays for individual block framing; spare space stays unused. Preview output
merges the retained text and includes the notice in its checked estimate.
Native post-policy block/value precedence, canonical values, error flags,
metadata, additional contexts and turn-control behavior remain intact.

The [32-case fixture](../crates/kirin-spill/tests/fixtures/deepseek_token_retention.json)
is produced by the actual pinned `retainContent` and `estimateContent` modules,
including fragmented/empty blocks, ASCII, CJK, astral scalars and zero/boundary
budgets. The [reference executor](../scripts/check_spill_token_reference.mjs)
checks both source SHA-256 digests and executes their complete modules using
TypeScript 6.0.3. It has no runtime stand-ins. Run it with:

`node --experimental-vm-modules scripts/check_spill_token_reference.mjs /path/to/deepseek-source /path/to/typescript/lib/typescript.js`.

The native retention property compares 256 generated block sequences and token
budgets against a scalar-wise linear oracle with independent pricing. Policy
tests exercise framing-sensitive tiny blocks, notice-only limits, read bypass,
storage failures/panics, settled replacement content and block/value precedence.
Engine/FileStore tests reopen canonical values, contexts and stored full text.
An executable CLI test calls a nested MCP tool, retains Unicode beyond the byte
mode's 640-byte cap under a 200-token estimate, retrieves/searches the artifact
after restart and refuses another session. Invalid token configuration is
rejected before spill/state storage and MCP child startup.

These fixtures prove the pure text retention and estimate cases, not the entire
upstream runtime or route-owned image behavior. Image pricing/recovery, PTC logs,
quotas, prior-default-root discovery and inherited fork references remain open.

The source audit also corrected the older byte fixture's retention-module SHA-256
metadata to `d5bdb2d450d368361703aa7277ccb91507e9123284f6a3a960303691cd8debf1`,
verified against freshly fetched raw source at the same pinned commit. All 24
existing expected byte-retention outputs remain unchanged and match that module.

Validation for this increment: all 351 `kirin-spill` and `kirin-cli` tests
passed, including native Engine/FileStore, executable MCP/restart and the
existing skills, streaming, cleanup and durable-session regressions. Both
reference executors passed all 56 cases (24 byte and 32 token cases). The
256-case retention property passed. Workspace all-target Clippy with warnings
denied, formatting and diff checks passed. The complete workspace test suite
was not rerun.


### Immutable execution identity and routing snapshots

Native dispatch now mints a checked immutable `ToolExecution` before argument
schema admission. Pre policies, context-aware guards, middleware, native bodies,
projection, post policies and finalization observe the same token and captured
call/definition/calling scope. Repeated delegation shares identity; replaying a
call ID and concurrent calls mint distinct tokens. Definition disposal or
replacement cannot change an admitted snapshot or its finalizer. Standalone
native execution has no composition scope; a global view has an empty scope.
Read-only snapshots remain readable after settlement, but context append and
turn control still expire. The body context exposes its fused cancellation signal.
Tokens have no public constructor, serialization or dispatch authority.

Cache admission and harness controls also invoke execution-aware guards with a
fresh observation snapshot, so caching cannot bypass that policy. An observation
token does not identify a subsequent dispatch. Existing closure guards and legacy
output hooks retain their defaults. Scope is a routing view, not durable session
authority or the upstream agent object. Capturing a full native definition is a
Rust metadata extension; it does not implement upstream PTC schema binding.

The [12-case fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_execution.json)
covers rejection, callback exceptions, cancellation and repeated delegation. The
[reference executor](../scripts/check_tool_execution_reference.mjs) runs each
history twice against the complete hash-checked pinned ToolRuntime module graph,
using TypeScript 6.0.3, and checks symbol identity, frozen arguments, call/root IDs,
agent identity, order and outcomes. All 24 executions passed. Rust uses the same
stage/outcome fixture and separately tests replay and concurrent route replacement.

An independent stateful property runs 64 histories of up to 40 register, dispose,
guard-toggle, execute and cache-check commands. It observes public routing APIs,
callback order, identity, exact domain errors and their precedence, and catalog
state after every command. No counterexample was found. This property covers
live in-memory routing; an Engine/FileStore reopen regression separately
checks cached reads, harness controls and non-persistence of identity. It does not
claim persistence coverage from the in-memory model.

At that increment, nested parent/root identity, service handles, PTC/run_code and
complete upstream execution-context semantics remained open; native nested dispatch
is covered in the following increment. Unknown-route policy behavior also
remains different: Kirin rejects an absent route before execution policies.

Validation: all 486 tests across `kirin-runtime`, `kirin-cli` and `kirin-spill`
passed with no ignored tests, including the executable MCP/skills, native
Engine/FileStore, mutation-verification and spill regressions. After strengthening
the exact-error oracle and separating the property interpreter from its macro,
all six execution-identity tests passed again. Workspace all-target Clippy with
warnings denied, formatting and diff checks passed. The remaining workspace
crates' full test suites were not rerun.

### Native nested execution and composite settlement

The pinned [ToolRuntime contract](https://github.com/deepseek-ai/DeepSeek-Harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/index.ts)
assigns each dispatch a fresh opaque token, defaults the root ID to its call ID
and accepts an immediate parent token for correlation. The pinned
[PTC adapter](https://github.com/deepseek-ai/DeepSeek-Harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/ptc.ts)
passes those fields and forwards child contexts and successful conclusions.
These are the reference contracts for this increment; a parent token does not
confer routing authority or automatically forward control requests.

`ScopedToolbox::execute_nested` and `execute_nested_checked` now accept a
registry-minted `ToolRunContext`. Both use the selected view's complete normal
pipeline, including schema validation, pre-policies, guards, middleware, native
execution, projection, post-policies and finalization. Read-only `ToolExecution`
metadata records the original root call ID and immediate parent token, including
through repeated call IDs and multiple nesting levels. Construction stays
private and checked. Parent metadata remains usable after settlement, while its
append/conclusion requests stay expired. Checked dispatch rejects a replaced
whole definition before the body; matching the whole spec remains stricter than
the upstream optional schema-only check.

The nested call inherits a child of the parent's actual fused body cancellation
token. Caller cancellation or an added middleware deadline reaches descendants;
cancelling one child does not cancel its parent or siblings. A controlled
interleaving test holds child cleanup open after cancellation and checks that
both dispatches drain before settlement, including disposal of an in-flight
registration. A separate visibility test proves that holding a parent context
cannot expose a tool outside the selected view.

The shared [eight-history fixture](../crates/kirin-runtime/tests/fixtures/deepseek_nested_tools.json)
covers three nested bodies, successful conclusion, leaf failure, middle and outer
post-policy blocks, outer failure, no conclusion, and child/parent cancellation.
The [reference runner](../scripts/check_nested_tools_reference.mjs) executes each
history twice against the full hash-verified pinned module graph with TypeScript
6.0.3. All 16 outer executions (48 native dispatches) passed. Both implementations
check the same ordered 24 pipeline observations, FIFO context IDs and error/control
outcomes; the runner additionally checks fresh symbol identities, shared callback
identity, frozen arguments, root/parent IDs and agent identity. A post-policy
block discards earlier contexts and conclusions unless explicitly supplied by
the block result, matching the actual runtime behavior.

An independent in-memory stateful property runs 96 histories of up to 60 mixed
root/nested dispatch, checked/unchecked dispatch, repeated ID, invalid argument,
guard toggle, cancel, registration/replacement and disposal operations. After
every operation it checks exact domain errors and precedence, cancellation
ancestry, body counts, immutable metadata, token uniqueness and visible catalog
state. No counterexample was found. This sequential model does not claim
persistence or concurrency coverage; the controlled cancellation test is separate.

An Engine/FileStore reopen integration exercises a native composite with a
mutating child, forwarded context and conclusion, outer verification, and a
remaining sibling in the model batch. Verification belongs to the composite's
declared aggregate policy and runs before the next sibling; conclusion does not
skip either operation. The outer result durably contains the forwarded context
and conclusion, and reopening does not replay that conclusion into the next turn.
Opaque identities are not serialized and child calls do not invent standalone
Engine messages or checkpoints.

This is native composition infrastructure. It does not implement PTC/run_code,
program evaluation, SDK generation, collapsed admission, scheduler limits,
backpressure, durable child dispatch logs, service handles or full upstream
execution-context semantics. Hosts must declare aggregate composite approval and
verification policies, explicitly forward contexts and successful conclusions,
and choose the intended view. Nested runtime dispatch does not independently
queue Engine mutation verification or durable child checkpoints. Unknown-route
policy ordering and other previously recorded differences remain open.

Validation: all 139 `kirin-runtime` tests and six targeted `kirin-cli` tests
(`nested_tools`, `tool_guards`, `tool_middleware`) passed with no ignored tests.
This includes the 96-history nested property, existing 64-history execution
identity property, deterministic cancellation interleavings and real FileStore
reopen coverage. All eight pinned reference histories passed across 16 outer
executions. Workspace all-target Clippy passed with warnings denied; formatting
and diff checks passed. The remaining workspace test suites were not rerun for
this increment.


### Owned preparation, dispatch and commit stages

The runtime exposes checked `try_prepare` / `try_prepare_checked` admissions and
nested counterparts. A `PreparedTool` consumes itself into a `DispatchedTool`,
which consumes itself through `finish`. There is no public stage constructor,
clone, deserializer or mutable result access. The captured immutable execution,
whole canonical tool definition, route and callbacks survive each phase. Standard
and nested immediate calls use exactly these stages. Rust compile-fail examples
check that neither body dispatch nor finalization can be replayed.

Admission performs validation, pre-policy and guards without running body,
projection, post-policy or finalizer. Rejected admissions retain a typed pending
completion: decisions still receive post-policy; validation and pipeline failures
bypass it. The host must consume both later phases for finalization even when
`requires_dispatch()` is false. No intermediate body value is exposed as an
accepted result. Cancelling while an admitted call waits skips wrappers/body and
passes `ToolCancelledBeforeDispatch` through applicable post-policy and the
captured finalizer. Cancelling after body settlement is rechecked during finish.

The shared [stage fixture](../crates/kirin-runtime/tests/fixtures/deepseek_tool_stages.json)
and [reference runner](../scripts/check_tool_stages_reference.mjs) use the full
hash-verified pinned runtime scheduler capability. Seven cases, each executed
twice, check observations separately after preparation, dispatch and commit:
success, pre-policy denial/failure, guard denial, middleware failure, native body
failure and post-policy failure. All 14 actual reference executions agree with
the Rust fixture on those stage boundaries and final error status. These cases
exclude cancellation while waiting and live registry mutation; they do not
claim those upstream mechanisms are identical. Rust keeps its existing stronger
captured-route/policy semantics and skips cancelled wrappers before dispatch.

An independent in-memory property generates 96 histories of up to 60 mixed
prepare, dispatch, finish, cancel, guard toggle, register/replace and dispose
commands, then drains each remaining admission through the same dispatch/finish
commands. Valid, invalid-schema, pre-cancelled, checked/unchecked and repeated-ID
inputs are included. After every operation it checks the exact domain error and
precedence, captured definition, token uniqueness and correlation, callback
counts/order, cancellation, phase ownership and current catalog. The shrinking
pass caught an invalid test generator (non-object arguments cannot construct a
checked ToolCall); the generator now uses valid call objects with missing schema
fields, and its regression seed is retained. No production counterexample was
found. This sequential model does not claim storage or concurrent scheduling.

A separate controlled interleaving admits two calls serially, holds both bodies
open at once, settles the second first, and commits the first then second. It
checks that projection/post-policy/finalization wait for explicit commit and that
contexts/conclusion survive dispatch exactly once while retained body controls
expire. Other tests check captured callbacks after registration/owner disposal,
pre-cancelled finalizer-only outcomes and nested parent cancellation between
admission and dispatch. Existing Engine/FileStore integration tests exercise the
same immediate runtime path through durable outer-result settlement.

This provides the staged runtime prerequisite for PTC. It does not implement the
program evaluator, generated SDK, collapsed model admission, exclusive/parallel
classifier, bounded queue, ordered commit driver, log backpressure, persistent
child dispatch events, session sandbox-mode coordination or service handles.
The host of this low-level API owns queue ordering and must drain dispatched
futures. Dropping a stage intentionally does not spawn asynchronous finalization.

Validation for this increment: all 145 runtime tests and both compile-fail
examples passed, as did six CLI integration tests covering nested execution,
guards and middleware with Engine/FileStore reopen. The 96-history property was
rerun after narrowing its observation lock before an await; it passed with the
retained regression seed. The actual reference runner passed all 14 executions.
Workspace all-target Clippy passed with warnings denied; formatting and diff
checks passed. Other workspace test suites were not rerun for this increment.

## Live ordered tool queue

`ToolScheduleDriver` now drives the existing consuming preparation, dispatch and
finish stages through a live submission handle. Its constructor checks 1–32
parallel body tasks and a total admission capacity between that limit and 4096
before returning either endpoint. Accepted-send order defines FIFO admission
and commit. Preparation and finish share one lane; only dispatch futures overlap.
Settled later bodies release pool slots while their outcomes wait behind the
first unfinished commit. Exclusive calls retain their barrier through the entire
post-policy and finalization pipeline. A dropped result ticket does not revoke
accepted work.

Trusted registrations can supply a synchronous, side-effect-free
`ToolConcurrency` classifier. Missing, hidden, invalid-schema, unclassified and
panicking registrations default to exclusive; read-only metadata does not grant
concurrency. Every pending driver pass re-reads the visible registry. The chosen
classification and admission share one captured route/policy snapshot, so a
concurrent registration replacement cannot substitute an exclusive body into a
parallel slot. A deterministic two-thread regression first failed against the
separate classifier/admission snapshots, then passed after unifying the capture.
Admitted callbacks stay owned through later replacement or disposal.

Submission capacity covers queued, running and awaiting-commit admissions. This
is a deliberate stronger memory bound than the reference body's pool limit;
log-work backpressure has not been implemented. Cancellation wakes blocked
submitters, abandons queued work before pre-policies/body, and waits for started
body cleanup plus applicable post/finalization. A host must cancel and await the
driver, or drop all handles and await its normal drain. Aborting or dropping the
driver aborts owned Tokio tasks and cannot await asynchronous cleanup. Policies
and bodies remain cooperatively cancellable. `try_nested` preserves root and
parent tokens, derives the signal from the actual parent body and never cancels
the parent when a child queue is cancelled. Composite policy coverage and
contexts/conclusion forwarding remain explicit host responsibilities.

`scripts/check_tool_scheduler_reference.mjs` runs the actual pinned
[`run_code` bridge](https://github.com/deepseek-ai/DeepSeek-Harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/ptc.ts)
through the full hash-verified source graph. A controlled evaluator adapter calls
the real supplied tool binding; it does not implement a replacement queue or
evaluate a program. Rust and this runner assert the same checked-in event traces
for reverse body settlement with ordered post-policy, queued reclassification
with an exclusive post-policy barrier, and cancellation/cleanup drain. All three
reference scenarios passed. The classifier/admission replacement regression is a
Rust safety extension, not a claimed reference execution trace.

An independent in-memory command model generates 96 histories of up to 60
operations with body pool limits 1–3. Commands mix waves of 1–5 calls, registration
replacement/disposal, guard toggles, cancellation and run restart. Checked and
unchecked admission, valid/invalid arguments, changed definitions and repeated
call IDs are included. After every operation it compares exact domain errors
and precedence, each callback lane's order/count/arguments/captured definition,
finalization token uniqueness, active-body bounds, current classification and
catalog. Every wave is drained before the next generated operation; these are
sequential lifecycle histories, not a concurrency proof or persistence test.
Separate controlled interleavings cover body overlap and cap, reverse settlement,
post-policy barriers, live route replacement, dropped tickets, admission
backpressure, blocked submit cancellation, and parent/child cancellation drain.

This closes the in-memory classifier, bounded queue and ordered driver gaps
listed in the preceding staged-runtime increment. Program evaluation, generated
SDK bindings, collapsed model admission, persistent dispatch events/log
backpressure, session sandbox-mode coordination and service handles remain open.

Validation: all 154 runtime tests and both compile-fail examples passed, followed
by all nine queue tests after the final queue layout and ready-entry cleanup.
The 96-history property test passed again after the final test-only lint cleanup.
All six CLI nested-tool, guard and middleware integration tests passed, including
their file-store reopen checks. The three actual-reference traces, workspace
all-target Clippy with warnings denied, formatting and whitespace checks passed.
Other workspace test suites were not rerun for this increment.


## TypeScript program SDK projection

`kirin-tool-sdk` now supplies a checked, immutable TypeScript SDK snapshot, and
`ScopedToolbox::try_typescript_sdk` projects one current visible registry snapshot.
It validates/canonicalizes each definition without resolving tools hidden from a
partial view, rejects duplicate names and excludes `run_code`. Input and canonical
output types, quoted access, comment escaping, error declarations, function-body
and REPL instructions, and valid bash examples follow the actual pinned
[`ts-types.ts`](https://github.com/deepseek-ai/DeepSeek-Harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/ts-types.ts).
Unsupported schemas degrade the whole type to `unknown`; legacy absent output
contracts also render as `unknown`. Explicit work stacks avoid recursive schema
rendering and annotation inspection. TypeScript cannot enforce every runtime
schema rule (notably exactly-one `oneOf`); dispatch must retain runtime validation.

The comparison runner loads the full hash-verified graph and invokes its actual
`jsonSchemaToTs` and `renderToolsSdk` exports. All 33 schema and four complete prompt
comparisons passed. TypeScript 6.0.3 strict compilation checks those actual
declarations with valid programs and expected type errors for missing/wrong
arguments, invalid enum members, closed-object extra keys and return assignments.
Kirin tests compare the same bytes. Property ordering uses Kirin's canonical wire
order plus JavaScript array-index ordering. Rust integers outside ±(2^53−1)
conservatively yield `unknown`, avoiding a rounded contract outside the lossless
JavaScript input domain. Negative-zero fixtures retain raw JSON source so a
fixture refresh cannot erase that rejection case.

An independent sequential in-memory PBT runs 96 histories of up to 60 operations
mixing root/child registration, duplicate rejection, repeated disposal, inherited
restriction changes, SDK captures and checked/unchecked dispatch. After every
operation it compares current visibility, all captured immutable definitions,
exact domain errors and execution counts, including no body on rejection. A
retained minimal history (register, capture, dispose, unchecked dispatch) records
the existing `ToolDefinitionChanged` contract. These histories do not exercise
persistence, network adapters, topology reparenting or concurrent mutation.

TypeScript SDK generation closes part of the preceding generated-bindings gap.
The program evaluator, Python runtime bindings, collapsed model admission, persistent child
dispatch events/log backpressure, sandbox/platform integration and service
handles remain open. SDK declarations alone grant no execution authority; hosts
must mount compatible bindings, use checked live dispatch and honor the promised
scheduling, cancellation, output and failure behavior before exposing this prompt.

Verification for this increment passed 164 runtime/SDK tests (including two
compile-fail doctests), 20 related CLI integration tests, the actual-reference
runner above, workspace all-target Clippy with warnings denied, formatting and
whitespace checks. Other workspace test suites were not rerun.

## Python program SDK projection

`PythonSdk::try_new` and `ScopedToolbox::try_python_sdk` now project checked,
immutable Python static declarations from one visible tool snapshot. Shared
catalog validation rejects duplicates before excluding `run_code`, canonicalizes
individual definitions and preserves partial views without resolving hidden
verification tools. The generated protocol, nested `TypedDict` declarations,
optional fields, literal values, subscript guidance and instructions follow the
actual pinned [`py-types.ts`](https://github.com/deepseek-ai/DeepSeek-Harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/core/tools/src/py-types.ts).
Missing output schemas and unsupported whole schemas degrade to `Any`; the
conservative integer and negative-zero rejection boundary is shared with the
TypeScript projection. Integral f64 literals use the exact integer value of the
binary float rather than JavaScript's shortest decimal spelling.

The actual hash-verified graph comparison covers 38 raw schema projections and
ten complete prompts, including nested declarations, reserved and normalized
identifiers, control characters, empty protocols, class-name collisions and
UTF-16 caps, deep objects and array limits. CPython 3.12 parses and compiles these
selected declarations; it does not execute them or perform static type checking.
Unicode identifier/normalization dependencies are pinned to Unicode 17 and case
mapping is checked in the Rust 1.97.1 environment. Like the reference, names from
newer Unicode tables can fail under older Python versions. Floating-point
`Literal` members also remain advisory rather than universally accepted by
Python static checkers. No broader Python-version compatibility is claimed.

After checked domain construction gained its depth-64 limit, Rust SDK admission
continues to compare all 38 raw schema projections and the eight admissible
complete prompts. The upstream `array-nesting-cap` (182 array wrappers) and
`deep-object-class-cap-and-collisions` (96 object wrappers) prompt fixtures are
retained unchanged but must be rejected before constructing a ToolSpec. The
reference runner still compares all ten upstream prompts and parses/compiles their Python
declarations; that evidence does not imply that out-of-domain tools are admitted
by the Rust SDK. Explicit input/output schema tests accept depth 64 through
construction, serialized restoration and SDK projection, and reject depth 65
through both construction and deserialization. Raw-schema conversion retains
its separate deep-array and iterative union tests.

The independent sequential scoped-registry model now mixes captures in both
languages over 96 histories of up to 60 register/dispose/restrict/capture/dispatch
operations. Every step checks both current projections, every prior immutable
capture, exact dispatch errors and body call counts. This is an in-memory
visibility and dispatch property, without persistence or concurrent mutation.
At that increment the generated bindings gap was reduced; Python execution and
runtime bindings, program-only model admission, persistent child logs/backpressure
and sandbox or service integration remained open. A host must supply compatible
execution and checked live dispatch before exposing either language's instructions.

The focused runtime/SDK suite passed 168 tests (including two compile-fail
doctests), and 20 related CLI integration tests passed. Both actual-reference
runners passed, including strict TypeScript checks and the selected CPython
parse/compile checks.
Workspace all-target Clippy with warnings denied, formatting and whitespace
checks also passed. Other workspace test suites were not rerun.

## Opt-in Python process evaluation and bindings

`kirin-program` now evaluates actual Python source requests and connects
`tools.name(args)` / `tools["name"](args)` to the Rust scoped queue. This advances
the execution/bindings gap left by the SDK projection above. The API captures
one current SDK, uses checked live dispatch for every call, returns canonical
values, and exposes `ToolCallError.toolName`. Static stubs are not executed.
Printed output is curated; raw child tool results stay in an ordered host report.

The API validates immutable source requests, executable configuration and limits
through `try_new`. A fresh host-selected interpreter is killed/reaped at every
settlement. Started native callbacks and their ordered post policies drain before
return, while queued requests are abandoned. A nested run preserves parent/root
metadata and downward cancellation. Bounds cover calls, queue capacity, protocol
frames and combined stdout/stderr, plus the execution deadline. Native cleanup
is cooperative. Argument normalization rejects lossy Python values before
dispatch; the safe-integer bound is an explicitly conservative boundary.

This adapter implements the published Python SDK call contract with real process
tests; it has not been compared against an upstream Python execution backend.
The independent property runs 48 shrinkable histories with up to 24 operations,
including valid and no-op adds/reads, schema failures, non-object and lossy values,
and undeclared names. Each step compares output/state, canonical results and
rejection categories against a small integer model. This is an in-memory native tool boundary through
real Python process I/O, without persistence. Separate controlled interleavings
exercise actual `asyncio.gather`, reverse body completion, ordered finalization,
captured-definition replacement and parent cancellation cleanup. Additional
examples check maximum-length parent IDs, explicit null versus absence, legacy
error results, syntax/exit failures, stdout/stderr limits, call limits and a
noncooperative Python busy loop. Non-object arguments raise a catchable binding
error without creating an invalid Rust call. Child IDs stay bounded independently
of parent ID length; execution contexts preserve parent/root correlation.

Remaining gaps include TypeScript evaluation, persistent interpreter state,
program-only model admission, durable child dispatch logs/backpressure, sandbox
and approval coordination, context/image/conclusion presentation, and CLI/service
installation. The Python process runs with host OS permissions and does not
confine descendants or memory. The host must choose isolation and cover nested
effects in outer policy/verification; the adapter does not automatically grant
model code access. See [the full contract](../crates/kirin-program/README.md).

Verification: 181 tests across `kirin-program`, `kirin-runtime` and
`kirin-tool-sdk`, plus 20 related CLI integration tests, passed. The new crate's
11 process/constructor tests and two compile-fail examples also passed with
CPython 3.9 and 3.12. Workspace all-target Clippy with warnings denied, formatting
and whitespace checks passed. Other workspace test suites and upstream reference
runners were not rerun for this increment; previously captured SDK fixtures were
checked by the Rust tests above.

## Opt-in model-facing Python composition

`PythonToolbox::try_new` connects the process adapter to actual engine model
requests. The model sees `run_code`, its host-selected verification tool and
engine controls; child tools are described by the current Python SDK. Every
bound call still uses checked scoped dispatch. The mandatory outer mutation
policy covers host process and nested effects, with engine approval before
execution and read-back verification even after a child requests conclusion.
Direct adapter dispatch does not run the engine approval/verification workflow.
Scoped registries reserve `run_code`, preventing registration back into the
source view. Private fields and checked constructors remain required.

The reference checked for this increment is
`packages/core/tools/src/ptc.ts` at DeepSeek Harness revision
`687f282e8625c6b8d11ff58211a90524be2e4317`, SHA-256
`6f7fbc75413f53196fbf5c7d78884939cb12905b2a5f09741d03d632b84d7ab4`.
Its curated program output, separate child records and image/context/conclusion
forwarding informed this composition. The new adapter has real engine and
interpreter tests; no upstream Python backend equivalence is claimed.

Raw child outcomes go to a required host-only `ProgramObserver` after process
and native cleanup. Recording precedes context projection, so aggregate context
overflow cannot skip the completed raw report. Observer failure produces a
generic error without disclosing its private error or concluding the turn.
The observer is a cooperative completion hook, without crash durability,
per-dispatch streaming or logging backpressure.

Only bounded printed output is automatically projected into the outer result:
64 KiB combined stdout/stderr at UTF-8 boundaries, plus a 4 KiB error bound and
an output truncation flag. Failed programs keep curated output and accepted
contexts as tool errors, without successful canonical values or turn conclusion.
Explicit prints can disclose child values. Attachment-backed image blocks get
separate contexts; adjacent raw text is excluded. Child additional contexts,
including those attached to error results, retain submission order. Aggregate
context bounds still apply. A successful child conclusion propagates only after
successful program completion and host recording.
Parent cancellation can replace the model summary with a cancellation result
(or `Err` without retained context); the host report still records captured
output. Calls still awaiting queue commit have cancellation outcomes rather
than preserved raw results. Already retained child contexts can be forwarded.

Test-first regressions exposed and fixed missing recording on context overflow.
The new model-adapter property runs 24 shrinkable histories with up to 12
operations: valid calls, program failures, observer failures and invalid input.
After every operation a small independent counter predicts effects and recorded
calls; assertions also check errors, conclusion and context order. Storage is
in-memory native state and host observations, through real interpreter I/O.
Separate engine tests use `MemoryStore` to verify model-visible catalog/history,
approval and read-back; examples cover images, context limits, reserved-name
rejection and UTF-8 truncation. Sequential properties do not prove concurrency.
A separate controlled interleaving holds native cancellation cleanup open,
checks no premature completion or recording, and then verifies retained
completed contexts and the host cancellation report after cleanup.

Remaining gaps include TypeScript evaluation, persistent interpreter state,
durable child dispatch logs and backpressure, sandbox/escalation coordination,
spill integration and CLI/service installation. Python still has host OS
permissions, without descendant confinement or interpreter memory limits.
Hosts must choose isolation, verification scope, durable recording and any
backend-specific system prose. See [the adapter contract](../crates/kirin-program/README.md).

Verification: 334 distinct tests passed across `kirin-core`, `kirin-runtime`,
`kirin-tool-sdk` and `kirin-program`. The program crate's 23 process/model tests
and three compile-fail construction examples were checked with CPython 3.9 and
3.12. Workspace all-target Clippy with warnings denied, formatting and whitespace
checks passed. Other workspace test suites and upstream runners were not rerun
for this increment; the pinned PTC source hash above was verified locally.

### Program settlement observation and checked child failures

The native queue now separates host observation from ordinary result delivery.
`ToolScheduleTicket::settled_result` returns the committed, normalized
post-policy/finalizer outcome even when the queue is cancelled later.
`result` still checks cancellation at delivery. Calls abandoned before admission
still produce cancellation, and the host path never recovers raw values already
suppressed by the tool pipeline. Private ticket fields and consuming accessors
keep the existing construction and ownership contract.

Python dispatch reports use the host path and retain contexts from started
children that finish cancellation cleanup. Interpreter cancellation/deadlines
still stop evaluation and kill/reap the process; drained settlements do not
resume a finished program. A completed, concluding child cannot conclude a
cancelled outer run.

Checked `Error::ToolPresented` failures now forward their public presentation's
additional contexts. Python's `ToolCallError` receives the public text, while
the required host observer retains the original cause. Other adapter errors
keep their existing binding contract. Recovered and unhandled presented failures
both retain their checked contexts; error presentations cannot contribute a
successful child conclusion.

The pinned DeepSeek Harness PTC source referenced above finalizes and forwards
child contexts before checking whether binding result delivery must stop.
Its SHA-256 was rechecked locally for this increment. This comparison covers
settlement/forwarding behavior; it does not establish upstream runner parity or
add durable dispatch logs, backpressure or interpreter isolation.

Test-first regressions failed on discarded cancellation contexts and checked
failure contexts before the implementation changed. Controlled queue examples
cover cancellation after commit, ordinary cancellation delivery, queued
abandonment and blocked cleanup. The program example holds cleanup open and
verifies that recording waits, then receives both the completed child's context
and the cancelled child's context, without an outer success or conclusion.
Another example verifies safe public error text and retained private host cause.

The queue property runs 96 shrinkable histories of up to 60 operations, mixing
registration, disposal, guard changes, cancellation, restart and waves of calls
with ordinary/host tickets against an independent state model. The program
property runs 24 shrinkable histories of up to 12 operations, now including
recovered and unhandled presented child failures. Independent counters predict
native effects and host records after every operation, alongside context order,
error and conclusion assertions. The persistence boundary is in-memory native
registrations/state and host observations with real Python process I/O;
sequential properties do not prove concurrent histories. No new failing seed
was found after the fixes.

Verification: 337 distinct tests passed across `kirin-core`, `kirin-runtime`,
`kirin-tool-sdk` and `kirin-program`. All 24 program process/model tests and
three compile-fail construction examples passed with CPython 3.9.6 and 3.12.15.
Workspace all-target Clippy with warnings denied, formatting and whitespace
checks passed. Other workspace test suites and upstream runners were not rerun
for this increment.

### Incremental program settlement journals and bounded append work

The pinned DeepSeek PTC source at revision
`687f282e8625c6b8d11ff58211a90524be2e4317`,
`packages/core/tools/src/ptc.ts` (SHA-256
`6f7fbc75413f53196fbf5c7d78884939cb12905b2a5f09741d03d632b84d7ab4`),
was rechecked locally. Its binding delivery precedes asynchronous dispatch-event
append work, and its ordered driver waits when that work exceeds a configured
cap. Those mechanics informed the optional `ProgramDispatchJournal` boundary.
No upstream runner was executed for this increment.

`PythonProcess::try_new_with_journal` opens a distinct run before interpreter
startup and records checked child settlements during execution. Bindings are
sent before awaiting the append. Outstanding append futures are capped at
`parallel`; reaching that cap stops consuming further call frames/settlements
until a write completes. Already admitted native work can continue through the
independent driver; this is not an upstream-equivalent driver commit barrier.
Cancellation, deadlines and failures retain ownership of accepted write futures
and drain them alongside native cleanup. Final status is written only after
both the driver and the append pool drain. Capture/append failure leaves the
run open, returns a generic program failure, and retains the final raw report
for the existing observer. Storage opening and cleanup require cooperative
adapters and are not bounded by the interpreter execution timeout.

The separate `kirin-program-store` crate supplies private file-backed SQLite
storage, FULL-synchronized commits, blocking-worker I/O, distinct run IDs across
restart, idempotent record retries and transactional conflict rejection.
Open records may have gaps; terminal runs require exactly a dense 1..=N history.
Checked reload verifies schemas, digests, serialized identities, count/status
relations and bounded sizes. Domain instances have private fields and fallible
constructors; deserialization validates raw `*Data` values. Limits are 4096
records, 16 MiB per record/context and 64 MiB serialized data per run. New Unix
files are 0600; existing permissive files and symlinks are rejected. The host
owns directory trust, other-platform ACLs, retention and backup.

These records contain raw private values and failure causes; they are not
model-history messages. A terminal program record does not complete the
observer, verifier or enclosing agent turn. Admission/start events, write-ahead
effect recording, automatic replay, spill shaping, TypeScript execution,
persistent interpreters, OS sandbox/escalation integration and automatic CLI
installation remain open. A crash or dropped future can leave an open run or
an external effect that was never durably recorded. Such runs are observations,
never permission to replay effects automatically.

Tests first demonstrated failure without the process hook and without the
SQLite adapter. Controlled process tests block append work to verify binding
release, the append cap and cancellation drain; separate tests cover generic
open/append/finish failures with retained settlements. A real interpreter test
holds the second native call open, reads the first durable settlement through
an independent connection, then reopens the terminal history. SQLite tests
cover conflicting connection races, exact retries, incomplete/terminal restart,
private causes/presentations, file modes, symlinks and corrupted data rejection.
The independent stateful property runs 48 shrinkable histories of up to 40
append, finish and reopen commands, including invalid bounds and conflicting
retries. After every step it compares results and the real file-backed snapshot
against a map/status model. Separate race tests cover concurrent writers; the
sequential property does not prove general concurrent correctness.

The SQLite terminal-state constraint also rejects partially NULL status/count
pairs at write time, in addition to checked reload. A regression test first
demonstrated SQLite accepting the incomplete pair before the constraint fix.

Verification: 43 distinct process, model-tool, journal and compile-fail tests
passed. The process/model suites and live SQLite integration ran with CPython
3.9.6 and 3.12.15; the final SQLite suite was rerun after tightening the terminal
constraint. Workspace all-target Clippy with warnings denied, formatting and
whitespace checks passed. Other workspace test suites and upstream runners
were not rerun for this increment.


### Ordered program starts before preparation and durable start history

The pinned DeepSeek PTC source at revision
`687f282e8625c6b8d11ff58211a90524be2e4317`,
`packages/core/tools/src/ptc.ts`, appends `tool/ptc-dispatch-start` inside the
ordered driver's start stage before `scheduler.prepare`. The observed entry
contains root/parent/child identities, tool name and normalized arguments;
queued entries abandoned before admission do not reach this stage. This is a
source-level comparison, not an execution of the upstream runner.

Kirin now exposes `ToolScheduleStart` through `submit_checked_with_start`.
The lane awaits the accepted hook before preparation/pre-policy and body
launch, preserves its captured registration, and never invokes hooks for
abandoned queued entries. An error or panic rejects that call with a generic
message and cancels later admissions while accepted cleanup still drains.
Normal cancellation waits for an in-progress hook. Hosts must cooperate;
dropping/aborting the driver cannot await asynchronous recording.

The optional process journal requires `ProgramRunJournal::start` and captures
checked immutable `ProgramDispatchStart` values, with `Data` inputs and checked
deserialization. Start-write failure also marks the process recording failed,
prevents that child's effect, preserves the drained raw report and leaves the
run open. The existing settlement path still delivers bindings before waiting
for bounded append work. Its cap pauses process frame consumption; this does
not claim the reference driver's exact commit-side backpressure behavior.

The SQLite adapter commits ordered starts before preparation and exposes
`StoredProgramRun::starts()`. Starts form a dense prefix; overlapping sequence
or call identity must match the settlement's full call. Exact retries remain
idempotent, including on terminal histories. New starts on closed runs,
conflicting identities and closing with unsettled starts fail. Schema v1
migrates transactionally to v2 with existing settlement-only histories intact;
missing starts are never invented. Combined context/start/settlement bytes
remain bounded by 64 MiB, with 4096 entries per stream and checked reload.
Corruption prevents both reading and further writes.

Tests first failed without ordered hook invocation, process start recording
and durable SQLite starts. Controlled tests verify pre-policy/body ordering,
cancellation drain, abandoned entries and generic error/panic containment.
The real Python/SQLite test reads two durable starts and the first settlement
while the second body waits, then reloads the completed history after restart.
The independent file-backed state model compares 48 shrinkable histories of
up to 40 start, append, finish and reopen operations, checking exact rejection
categories and stored maps/status after every step. Existing regression seeds
are preserved and replayed; separate connection races cover conflicting starts
and settlements. The queue's existing 96-by-60 stateful property also passes.
Sequential properties do not establish general concurrent correctness.

A durable start proves observation before policy/body execution, not that an
effect ran or completed. A crash may leave a start without settlement; older
runs may lack starts. Neither state authorizes automatic effect replay. This
closes the earlier start-event gap for the opt-in Python journal, while
TypeScript evaluation, persistent interpreters, automatic crash recovery,
spill/log shaping, OS sandbox/escalation integration, automatic CLI installation
and exact reference backpressure remain comparison work.

Verification: 65 distinct tests passed: 14 scheduler/history tests plus 51
program/store/integration/compile-fail tests. All 51 program/store tests ran
with CPython 3.9.6 and 3.12.15. Workspace all-target Clippy with warnings denied,
formatting and whitespace checks passed. Other workspace test suites and
upstream runners were not rerun for this increment.

### Ordered commit backpressure for program settlement writes

This increment supersedes the process-frame cap described in the previous two
journal entries. In the same pinned DeepSeek PTC source at revision
`687f282e8625c6b8d11ff58211a90524be2e4317`, `settle` resolves the tool binding,
adds asynchronous dispatch-log work, and the ordered commit stage waits while
`logWork.size > maxParallel`. That wait prevents later admission and commit;
already admitted body promises can settle independently. This comparison uses
source inspection, not execution of the upstream runner.

Kirin exposes `ToolScheduleCommit` with `submit_checked_with_observers`.
The callback captures an owned snapshot of the normalized result; its future
runs after the ticket result is published. The shared admission/commit lane
awaits that future, preserving the exclusive barrier and accepted observation
through normal cancellation. Dropped tickets still invoke it; abandoned queued
entries do not. Synchronous callback panics, asynchronous panics and errors
cancel the queue and produce a generic driver error after started cleanup drains.
Already published results remain intact.

The opt-in Python journal uses a separate owned worker, joined with the process
transport and scheduler rather than detached. It starts settlement appends and
acknowledges the commit lane only when outstanding work is at most `parallel`;
there can be at most `parallel + 1` active append futures. This matches the
reference's strict greater-than threshold for this boundary. The transport can
continue receiving bounded call submissions while the lane waits. Storage makes
progress independently even when the scheduler's total queue capacity is one.
Accepted writes, including cancellation records for abandoned calls, drain
before the final journal status. Append errors and panics stop later admission,
preserve the raw host report, redact private causes and leave the journal open.
The immutable checked journal record types and SQLite storage format are unchanged.

The threshold regression failed before implementation. Controlled scheduler
examples cover publication before waiting, dropped tickets, blocking later
admission/commit, independent completion of admitted bodies, cancellation drain
and both callback/future panic boundaries. Real Python tests hold storage writes,
verify the `parallel + 1` threshold, cancel and drain, and run six gathered calls
through queue capacity one while releasing writes individually. An append panic
also retains the successful raw tool result and generic recording failure.
The independent queue property now mixes start/commit observations into 96
shrinkable histories of up to 60 wave, registration, disposal, guard,
cancellation and restart operations. It compares hook order and normalized
settlements against the model after each command, alongside existing execution
and pool bounds. This property is in memory; SQLite's separate 48-by-40
start/append/finish/reopen model and controlled races exercise persistence.
Sequential properties do not establish general concurrent correctness.

This closes the earlier commit-lane backpressure gap for the opt-in Python
journal. Automatic crash recovery or effect replay, TypeScript evaluation,
persistent interpreters, log shaping/spill, OS sandbox/escalation integration
and automatic CLI installation remain separate comparison work.

Verification: all 217 runtime/program/store tests, including integration and
compile-fail documentation tests, passed with CPython 3.9.6. All 52
program/store tests also passed with CPython 3.12.15. Workspace all-target
Clippy with warnings denied, formatting and whitespace checks passed. Other
workspace test suites and upstream runners were not rerun for this increment.

### Per-invocation elapsed-time budgets for Python programs

The pinned DeepSeek PTC source at revision
`687f282e8625c6b8d11ff58211a90524be2e4317`
(`packages/core/tools/src/ptc.ts`) accepts a positive finite `timeoutMs`, describes
the runtime's default and maximum, and forwards the override to `runtime.run`.
Its guidance includes nested tool and approval waits and forbids zero as a way
to disable the deadline. This comparison inspects the tool source only; the
reference runtime implementation was unavailable and its runner was not executed.

Previously Kirin exposed only the process-wide checked timeout. `run_code` now
accepts an optional positive finite numeric `timeoutMs`; the schema advertises
the configured host default/maximum. Fractional milliseconds are accepted, larger
requests are capped before duration conversion, and positive sub-nanosecond
requests can expire immediately. Invalid values fail before interpreter execution,
native effects or report observation. The public native equivalent is the private-field
`ProgramTimeout::try_from_millis` with `PythonProcess::run_with_timeout`.
The existing host timeout remains both default and deployment maximum.

The elapsed deadline starts after journal opening and before interpreter spawn.
It includes startup communication and nested queue, policy and tool waits. Outer
engine approval precedes the program and is outside this deadline. Expiration
produces `TimedOut`, kills/reaps the interpreter, and awaits accepted tool cleanup,
post policies and journal writes before observation/final recording. Already
settled raw values and child contexts survive. Failed execution has no successful
canonical value or turn conclusion and never replays prior effects. Journal opening
and accepted cleanup are not bounded by this budget; cooperative host implementations
remain required. Exact timing equivalence with the reference runtime is not claimed.

The public timeout regression first failed to compile before implementation.
Constructor/schema examples reject zero, negative, nonnumeric and nonfinite values
at their respective boundaries; busy loops verify fractional, immediate and oversized
host-capped budgets. Controlled native cleanup and held journal writes verify drain
ordering, retained contexts, a successful effect recorded once, and terminal recording
only after accepted writes complete. The model adapter's independent property now
mixes immediate timeout and invalid-budget commands with existing success, failure
and observation cases in 24 shrinkable histories of up to 12 calls. It checks effects,
records and result flags after every command using real Python and in-memory native
state. Persistence remains covered by the separate SQLite history property and races;
these sequential properties do not prove arbitrary concurrent execution.

Separate default/maximum host configuration, timeout escalation guidance, OS
sandbox integration, TypeScript execution, persistent interpreters and automatic
CLI installation remain comparison work.

Verification: all 57 program/store tests, including integration and compile-fail
documentation tests, passed with both CPython 3.9.6 and 3.12.15. Workspace
all-target Clippy with warnings denied, formatting and whitespace checks passed.
Other workspace test suites and upstream runners were not rerun for this increment.

### Separate default and maximum program budgets

The same pinned DeepSeek PTC tool source at revision
`687f282e8625c6b8d11ff58211a90524be2e4317` reads distinct
`runtime.timeout.defaultMs` and `runtime.timeout.maxMs` when describing `timeoutMs`.
This increment closes the host-configuration gap recorded above. Kirin now exposes
`ProgramLimits::try_new_with_max_timeout(data, maximum)`, checking
`0 < data.timeout <= maximum <= one hour` and existing resource limits before
constructing the immutable instance. `ProgramLimits::try_new(data)` retains the
same value for both. Private fields and compile-fail coverage prevent unchecked
construction; getters expose both checked durations.

Omitting the call override uses the default. An explicit positive finite override
can extend that default up to the maximum and never changes subsequent calls.
Both native `run_with_timeout` and model-facing `run_code` use the same checked
maximum, and the tool schema describes the default and maximum independently.
Oversized requests remain valid inputs and are capped before duration conversion.
The deadline, accepted cleanup, journal and observation contracts are unchanged.

The new public constructor test failed to compile before implementation.
Examples cover invalid/inverted/zero/oversized configurations, one-nanosecond and
one-hour boundaries, legacy construction and distinct catalog descriptions. A
real Python sequence alternates omitted and extended overrides on one process;
only extended runs produce effects, and later omitted calls still expire.
The independent model adapter property uses a one-nanosecond default and a
five-second maximum in 24 shrinkable histories of up to 12 commands. It mixes
omitted/default timeouts, immediate overrides, huge/fractional valid overrides,
invalid input, child failure, program failure and observer failure. Effect counts,
ordered contexts, result flags and host records are checked after every command.
This property uses in-memory native state and observations; separate SQLite
properties and controlled races cover persistence. No arbitrary concurrency proof
or upstream runtime timing equivalence is claimed.

The comparison remains source-based for this reference boundary. Timeout escalation
guidance, OS sandbox integration, TypeScript execution, persistent interpreters and
automatic CLI installation remain separate comparison work.

Verification: all 60 program/store tests, including integration and compile-fail
documentation tests, passed with both CPython 3.9.6 and 3.12.15. Workspace
all-target Clippy with warnings denied, formatting and whitespace checks passed.
Other workspace test suites and upstream runners were not rerun for this increment.

### Canonical MCP resource values in programmatic tools

The pinned DeepSeek resource tool source at revision
`687f282e8625c6b8d11ff58211a90524be2e4317`,
[`tools.ts`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-resources/src/tools.ts),
returns raw JSON from all three operations and separately renders its model
presentation. Kirin's resource adapter had stored raw JSON only in legacy
`structured_content`; the Python binding requires a canonical `value` and therefore
reported that the resource tool had no canonical JSON value. The shared resource
fixture test first reproduced this omission before the implementation change.

Resource results now populate checked `ToolResult.value` instead of
`structured_content`. This changes their serialized envelope from `structuredContent`
to `value`; consumers reading that legacy field must use `value` or `data()`.
`data()`, attributed model text and binary redaction are unchanged. Canonical JSON
validation applies before result
construction, including its depth limit of 64, and results never contain both
representations. Generic MCP tool results keep their existing contract. All ten
shared resource fixtures now also check canonical value presence and checked
serialization round trips.

A new native integration suite runs the three scoped resource tools through a
negotiated duplex MCP connection, current scoped tool registry, scheduler and real
Python process. It checks automatic two-page listing, templates, Unicode text,
program-visible binary values and model-safe resource presentation. An Engine
example uses `MemoryStore` to check host-only raw observations, curated outer
output in model messages/checkpoints and fresh outer mutation verification.
Programs can explicitly print raw values, so curated output is the program's
responsibility rather than a general information-flow guarantee.

An independent property generates 24 shrinkable histories of up to 12 commands:
child provider installation/replacement, repeated removal, reads of visible or
sibling-private servers and schema-invalid input. Its small model keeps only the
current child identity/failure flag and predicts ancestor restoration, isolation
and no fallback on failure. After every command the test reads through the public
scoped view and compares canonical values and the exact accumulated provider trace.
Python reads also check recoverable binding errors. This property uses in-memory
providers/registrations; the separate wire example and MemoryStore engine test do
not claim durable restart coverage or arbitrary concurrency equivalence.

The hash-pinned reference runner again passed all ten shared mapping/projection
fixtures. It executes the actual tool/render functions with controlled callbacks,
not the upstream Python/PTC execution backend. Broader upstream agent/programmatic
runtime comparison and resource transport timing remain open.

Verification: 93 MCP tests passed (25 resource tests and 68 shared wire cases).
All 63 program/store tests, including integration and compile-fail documentation
tests, passed with both CPython 3.9.6 and 3.12.14. All ten hash-pinned reference
fixtures passed. Workspace all-target Clippy with warnings denied, formatting and
whitespace checks passed. Other workspace test suites and the upstream Python/PTC
runtime were not rerun for this increment.

### Explicit Python working directories

The pinned DeepSeek
[`NodePtcRuntime.resolve` and process launch](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/ptc-runtime/ptc-runtime-node/src/index.ts)
resolve an absolute working directory before execution and pass it to the
subprocess provider. The runtime seam also requires a resolved directory in
`PtcRunSpec`. Kirin had inherited the Rust process's ambient directory at every
interpreter launch, with no explicit host configuration.

`PythonProcess::try_new` now captures and resolves the host directory at
construction. `try_with_working_directory` accepts an absolute existing directory,
resolves symlinks before changing the private configuration and returns an error
for relative, missing or file paths. `working_directory()` exposes the resolved
path. Interpreter launches use that path without changing the Rust host's current
directory. Program-relative files and child processes start there; `os.chdir` in
one program does not change the next run or another evaluator. Native tools keep
their own contexts. The model-facing tool has no directory override.

A test first reproduced a `FileNotFoundError` for a relative file in an explicitly
selected directory before the launch was corrected. The integration examples
check concurrent independent directories, Unicode/spaces, subprocess inheritance,
relative writes and symlink retargeting after configuration. An independent
property runs 24 shrinkable histories of up to 12 commands, mixing selection,
directory deletion/recreation, program-local `chdir` and invalid configuration.
After each command it launches real Python, checks directory and file contents or
startup failure against a two-directory existence/selection model, and verifies
that the host directory is unchanged. These are actual filesystem/process tests,
not durable agent-store or concurrency proofs.

Directory existence is checked at configuration, not guaranteed thereafter.
Removing a configured directory makes startup fail; there is no ambient fallback.
Recreating that resolved path makes it available again. Resolving an initial
symlink does not pin the later filesystem identity or establish confinement.
The upstream Node runtime was inspected rather than executed for this increment.
TypeScript execution, persistent interpreters, sandbox integration, per-run
directory selection and automatic CLI/service installation remain comparison work.

All 67 program/store tests, including the new directory integration/property tests
and compile-fail documentation tests, passed with both CPython 3.9.6 and 3.12.14.
Workspace all-target Clippy with warnings denied, formatting and whitespace checks
passed. Other workspace test suites and the upstream Node runtime were not rerun
for this increment.

### Isolated program environments

The pinned DeepSeek Node PTC
[`environment.ts`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/ptc-runtime/ptc-runtime-node/src/environment.ts)
retains six native startup path variables and replaces the program-visible
environment with an empty object. Kirin previously inherited the Rust host's
environment. A real-process regression first reproduced 108 inherited variables
and a controlled credential reaching a Python descendant.

Python launches now clear inherited variables before interpreter startup, retaining
only `PATH`, `PATHEXT`, `SYSTEMROOT`, `WINDIR`, `TEMP` and `TMP` (ASCII case
insensitive). The bootstrap then clears those and any interpreter-created locale
variables before installing exactly the host-selected map. The default map is
empty. `try_with_environment` checks names, values, ASCII case aliases, a 128-entry
limit and a 64 KiB UTF-8 budget before constructing the configured instance.
The explicit map is a Kirin extension installed after interpreter startup; it
cannot configure startup loaders or module search. Program mutations affect that
program and its descendants, while a later run starts from the checked selection.
Native tool contexts remain host-controlled. The model has no environment override.

Six shared fixtures exercise credentials/runtime options, startup paths, mixed
case, Unicode names, object-property names and empty values. The hash-pinned
`scripts/check_program_environment_reference.mjs` executes the actual upstream
helper against those fixtures, checking retained native paths and the empty
program-facing object. Rust tests use the same ambient maps in separate processes
and check the empty Python map and credential exclusion from descendants. A Unix
interpreter wrapper also rejects a host marker before Python starts. This is not
full Node PTC runtime conformance or Windows runtime validation.

Separate examples check explicit Unicode/empty/locale values, subprocess
inheritance, repeat execution and concurrent evaluators. A property generates 24
shrinkable histories of up to 12 commands, mixing replacement, removal, clearing,
invalid configuration and program-local mutation. After each command it launches
real Python and compares its exact environment to an independent map model,
including preservation after rejected configuration and reset after mutation.
The Rust host environment is also checked unchanged. These process tests do not
claim durable agent-store recovery, sandboxing or arbitrary concurrency equivalence.

Verification: all 72 program/store tests, including compile-fail documentation
tests, passed with both CPython 3.9.6 and 3.12.14. The ignored child-process helper
was explicitly invoked by its parent for all six shared fixtures in each suite.
All six hash-pinned reference cases passed. Workspace all-target Clippy with
warnings denied, formatting and whitespace checks passed. Other workspace test
suites and the full upstream Node PTC runtime were not rerun for this increment.


### Executable TypeScript program adapter

The pinned DeepSeek [Node PTC runtime](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/ptc-runtime/ptc-runtime-node/src/index.ts)
executes erasable TypeScript async function bodies with `await`, JSON returns,
console output, dynamic imports, fresh process state and declared tool bindings.
Kirin previously rendered TypeScript declarations but only executed Python.
`TypeScriptProcess`, `TypeScriptProgram` and `TypeScriptToolbox` now provide actual
Node.js 24 execution. Their private fields and fallible constructors preserve
checked configuration. Syntax remains an interpreter-time check with failed reports.
Both adapters share the Rust scheduler, host maximum deadline, environment/directory
selection, cancellation drain and incremental start/settlement journal path.
The model adapter also shares approval/verification, child contexts/images,
turn-conclusion gating and mandatory observation of the complete raw report.

TypeScript returns are optional lossless JSON: `undefined` is absent and `null` is
present. The serialized return counts against the combined process output limit.
Model projection has a separate 64 KiB combined text/return budget; a return that
does not fit is omitted whole with `output_truncated`. Failure, cancellation,
timeout and journal/observer failures withhold successful returned values.
Native child results remain private unless printed or returned explicitly.

Initial tests failed to compile before the public adapter existed. Subsequent
regressions reproduced a consumed call sequence after locally rejecting an
oversized frame and inherited `toJSON` hooks rewriting transport/arguments.
A failed local write now leaves the next sequence available. Detached own-property
snapshots avoid getters and inherited serialization hooks. Native integer results
that JavaScript cannot represent exactly fail with recoverable `ToolCallError`
instead of silently rounding; host reports retain the original checked values.

The hash-pinned `scripts/check_typescript_json_reference.mjs` executes the actual
upstream [JSON snapshot helper](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/ptc-runtime/ptc-runtime-node/src/json-wire.ts)
against 16 shared acceptance/value cases. The Rust tests pass those same cases
through actual Node/native bindings. This compares accepted values and rejection,
not identical exception behavior: Kirin rejects accessor descriptors without
invoking getters, whereas the upstream helper may invoke and throw from them.
Kirin also bounds Unicode, depth and protocol size. This runner does not execute
the full upstream Node provider, scheduler or sandbox service.

A separate property generates 24 shrinkable sequential histories of up to 16
valid or schema-invalid counter commands. An independent Rust prefix-sum model
checks every observed state and dispatch outcome, plus final native state and
call count. Integration examples check typed function bodies, bracket bindings,
explicit/empty environments, cwd, descendant inheritance, fresh state, null/absent
returns, unsupported syntax, output limits and busy-loop deadlines. Controlled
cancellation holds native cleanup, post-policy and journal appends in turn and
checks settlement waits for each. A separate controlled `Promise.all` interleaving
starts all three bodies before releasing them in reverse order, then checks ordered
post-policy and returned values. Explicit cwd examples verify relative files,
descendant cwd and reset after program-local `chdir`. A real MCP wire server
checks resource pagination, template listing and reads through TypeScript,
including Unicode text and binary resource preservation. Engine tests verify
images/contexts, returned values, turn conclusion, read-back and failed observer
value suppression. These process tests do not establish persistent interpreter
recovery or arbitrary concurrency equivalence.

Persistent interpreters, sandbox/service integration and automatic CLI
installation remain comparison work. Per-run working directories are covered
by the subsequent increment below.

Verification: the final program/store suite passed all 91 tests with CPython
3.9.6 and Node.js 24.19.0, including compile-fail documentation tests. The
CPython 3.12.14 matrix passed all 90 tests before the final MCP example was added;
its four-test MCP target then passed with that example included. All 16 pinned
JSON reference cases passed. Workspace all-target Clippy with warnings denied,
formatting and whitespace checks passed. Other workspace test suites and the
full upstream Node PTC runtime were not rerun for this increment.

### Per-invocation program working directories

The same pinned DeepSeek [Node provider](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/ptc-runtime/ptc-runtime-node/src/index.ts)
selects `request.cwd` or its sandbox policy's workspace root, rejecting relative
paths before subprocess launch. Kirin now accepts optional `run_code.cwd` for
both Python and TypeScript. Native hosts use private `ProgramRunOptions` instances
constructed by `try_new(ProgramRunOptionsData)` and either process's
`run_with_options`. Directory and checked timeout overrides compose without
mutating process configuration; omitted choices retain the host defaults and the
host maximum still caps every timeout. Existing `run` and `run_with_timeout`
delegate through this path.

Kirin additionally requires the directory to exist and canonicalizes symlinks at
construction. Invalid paths fail before interpreter launch or child dispatch.
Subsequent filesystem changes can still fail launch or change path targets; this
API provides no filesystem containment. The selected cwd applies to the
interpreter and descendants, without changing native tool contexts, runtime scope,
skill lookup context or permissions. Each invocation has a fresh process, so a
program's `chdir` cannot mutate another invocation's configured cwd.

`scripts/check_program_cwd_reference.mjs` verifies the exact pinned source SHA-256
`6249fae82fefd0c6862a09a5ef098cfd693b67ce9505e8d79cb59a0f4de4984f` and
extracts its unchanged `resolve` method. Ten shared fixtures cover omission,
absolute paths, dot/parent segments, trailing slash, Unicode/spaces and relative
rejections. Accepted selections are passed to actual Node subprocesses; Rust tests
use the same fixtures through actual Python and TypeScript processes. This runner
supplies a host policy stub and disables the independent timeout branch. It does
not exercise the full upstream provider, sandbox, lifecycle or policy authority.

An independent state machine generates 16 shrinkable histories of up to eight
directory selections, program-local `chdir`, removals, restorations and invalid
paths. It checks real cwd, relative file contents and descendant cwd against a
separate existence/default model after each operation for both backends. An
omitted-options probe after every step checks default retention. This sequential
property does not prove concurrency equivalence. A separate simultaneous-run
example checks distinct overrides and host cwd retention. Additional tests cover
symlink retargeting after validation, removal before launch and a combined cwd/
timeout override capped by the host. Engine/MemoryStore examples for each backend
check model-visible and persisted cwd, native dispatch, read-back verification and
observer recording; invalid model arguments produce no child or observer effects,
and a subsequent omitted cwd returns to the host default. The initial options
tests failed to compile before the checked type and execution API were added.

Verification: all 99 program/program-store tests passed with CPython 3.9.6 and
Node.js 24.19.0, including compile-fail documentation tests. The CPython 3.12.14
matrix passed the same 99 tests and an additional 56 `kirin-store` tests. All ten
hash-pinned cwd reference cases passed. Workspace all-target Clippy with warnings
denied, formatting and whitespace checks passed. Other workspace test suites and
the full upstream provider were not rerun for this increment.

### Streaming TypeScript stdout bytes

The pinned DeepSeek [Node provider](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/ptc-runtime/ptc-runtime-node/src/index.ts)
uses a streaming UTF-8 decoder and flushes its tail when stdout ends. Kirin's
TypeScript bootstrap previously decoded each write independently and ignored
string write encodings. A test writing Japanese and emoji one byte at a time
failed its exact output budget; the shrinkable property independently reduced
another failure to `process.stdout.write('00', 'hex')`, which emitted two digits
instead of a NUL byte. The regression seed is retained.

The private bridge now transfers bounded byte frames. Rust retains at most three
incomplete bytes across frames and finalizes them after interpreter cleanup and
accepted native child settlement. Strings are encoded at the write boundary;
Buffer, TypedArray and DataView values retain their bytes, offsets and lengths.
A leading BOM is preserved,
invalid sequences use U+FFFD, and incomplete tails received before failure,
timeout or cancellation are finalized under the same combined stdout/stderr/
return budget. Invalid chunks and unknown encodings throw before output. This
does not implement Node Writable backpressure or asynchronous write callbacks.

An independent byte-vector model generates 24 shrinkable histories of up to
eight Buffer, Uint8Array, string, console, hex and invalid writes. Every command
prefix runs in a real Node process and compares the final text with the model's
UTF-8 normalization; these sequential histories do not establish concurrency
equivalence. Separate examples cover a scalar split at the 8192-byte frame
boundary, replacement expansion at the output budget, failed returns, timeout,
controlled cancellation with child settlement, and inherited serialization hooks.
The existing large-output model test exposed a nonblocking-pipe `EAGAIN` during
partial frame writes. The bridge now retains its write offset and briefly waits
before retrying a full pipe, rather than appending an error frame to an unfinished
line. A real-process regression emits 224 KiB of multibyte text and checks its
exact budget and JSON return. Host deadlines and cancellation still kill/reap a
writer waiting for pipe capacity.

Sixteen shared fixtures cover Japanese, emoji, BOM, malformed/incomplete UTF-8,
console interleaving, hex/base64/latin1 encodings, rejected writes and failed
programs, offset/length views and raw float/bigint storage. Native Node accepted
the added views while Kirin's shared-case test failed on DataView before the
view conversion was added. `scripts/check_typescript_output_reference.mjs`
verifies the pinned provider SHA-256
`6249fae82fefd0c6862a09a5ef098cfd693b67ce9505e8d79cb59a0f4de4984f`
and extracts its unchanged stdout data/end listeners. It feeds actual native Node
output through those listeners at every chunk width and compares the fixtures.
Run it with `node scripts/check_typescript_output_reference.mjs /path/to/index.ts`.
This comparison exercises the decoder, not the full upstream provider, policy,
scheduler or sandbox. Persistent interpreters, sandbox/service integration and
automatic CLI installation remain comparison work.

Verification: all 107 program/program-store tests passed with both CPython 3.9.6
and 3.12.14 plus Node.js 24.19.0, including compile-fail documentation tests. All
16 hash-pinned stdout reference cases passed. A delayed native-pipe drain probe
also preserved complete frames, 60,001 output bytes and a 10,000-character return.
Workspace all-target Clippy with warnings denied, formatting and whitespace
checks passed. Other workspace test suites and the full upstream provider were
not rerun for this increment.

### Bounded GET SSE field compatibility

Twenty-six additional shared HTTP histories execute the same raw server against
Kirin and the actual DeepSeek supervisor/SDK at commit
`687f282e8625c6b8d11ff58211a90524be2e4317`. Twenty-four response histories span
legacy/modern negotiation and JSON/SSE catalog responses. Two standalone legacy
notification histories span JSON/SSE catalogs. These bring the shared HTTP total
to 166: 24 startup, 16 established-request, 116 response-stream and 10 notification
histories. The existing reference runner verifies upstream source hashes and
uses the unchanged SDK 2.2.0 and actual scoped prompt assembly.

The first repeated-field case succeeded upstream and failed on Kirin before the
fix. GET decoding now accepts repeated ID/event fields, ignores unknown and bare
extension fields, implements bare data/ID/event fields, ignores invalid retry
values and applies valid retry directives immediately. Additional wire cases
check that an overwritten ID becomes the next Last-Event-ID and that retry-only
GET input followed by EOF keeps the new preference while clearing the old cursor.
Notification cases mix these fields before a priming block and a list-change
notification, checking exact requests, fresh discovery and disposal quiescence.
POSTs are never replayed by these GET retries.

The private decoder is constructed only after validating a nonzero byte budget.
It retains incomplete lines across HTTP chunks, decodes UTF-8 with replacement,
handles CR/LF and an initial BOM, and discards unterminated data at EOF. Its raw
input budget also charges ignored and overwritten fields. Individual comments
are bounded without accumulating all prior comments. A size violation terminates
the local stream; it cannot escape into the SDK's outer notification retry loop.
An HTTP regression checks one resumed response GET, one notification GET and
cancellation without any retry after a size violation. Eleven SDK/client GET
comparisons preserve status categories, auth header/scope extraction, content
types, bearer/session/cursor/protocol/custom headers; reserved headers fail before
network access.

Seven decoder tests include a 256-case shrinkable property generating 1–16
independently specified message blocks, duplicate fields, extension fields,
retry directives, multibyte data, LF/CRLF and chunk widths 1–64. It compares events
with independently assembled expected values. This is parser chunking coverage,
not a concurrent or public agent lifecycle state-machine claim. Examples cover
one-byte chunks, malformed/truncated UTF-8, BOM, source failure, unterminated
blocks and exact byte-budget boundaries. Three additional HTTP tests cover
header/status compatibility and bounded response/notification termination.

Scope remains GET streams, including resumed POST responses. Initial POST SSE
bodies still use the SDK's strict field parser. Arbitrarily large JavaScript
numeric retry values are not reproduced: decimal values that overflow u64 are
ignored. The parser examples establish Kirin's CR/LF, UTF-8 and budget behavior;
the shared upstream wire comparison covers the field/cursor/retry cases listed
above rather than all parser inputs. Existing GET content-type, POST-404 recovery
and terminal-call-settlement differences remain. Persistent interpreters,
sandbox/service integration and automatic CLI installation remain separate work.

Verification: all 524 MCP tests passed, including the 166 shared HTTP histories
and the 256-case parser property. The actual pinned supervisor/SDK passed all 166
HTTP histories, 10 stdio recovery histories, 66 instruction cases, 9 stdio
negotiation cases and 30 HTTP negotiation cases. An observed reference-runner
race could read the URL file between its creation and completed write; both HTTP
startup waits now require a complete, parseable fixture URL. The final complete
reference run passed after that correction. Other workspace test suites were
not rerun for this increment. Workspace all-target Clippy with warnings denied,
formatting and whitespace checks passed.

### Bounded initial POST SSE field compatibility

Initial POST response bodies now use the same bounded decoder as GET streams.
Twenty-eight additional shared response histories cover repeated ID/event/retry
fields, ignored and bare extension fields, bare data/ID/event fields, invalid
retry directives, overwritten resume cursors and retry-only input before EOF.
The encoding case includes a UTF-8 BOM, multibyte comments and malformed UTF-8
inside an ignored extension. Each case runs across legacy/modern negotiation
and JSON/SSE catalog responses, against Kirin and the actual hash-pinned DeepSeek
supervisor with its unchanged client SDK 2.2.0. The first repeated-field case
failed on Kirin before the fix; all new cases passed on the reference.

The shared HTTP total is now 194: 24 startup, 16 established-request, 144 response
stream and 10 notification histories. Existing assertions check exact request
and cursor sequences, response correlation, one accepted mutation, retained
session/catalog/guidance, scoped prompt visibility and disposal quiescence.
Retry cases must finish within 750 ms, so an ignored 5 ms preference cannot pass
by eventually falling back to the default one-second delay.

The private POST adapter preserves the Rust SDK's non-SSE response handling.
A 104-case comparison executes both implementations against the same server:
request/notification/response/error messages, bearer/session/protocol/custom
headers, accepted and empty responses, JSON replies and malformed bodies,
multibyte diagnostic truncation, authentication challenges and scope extraction,
HTTP errors, session expiry and correlated legacy discovery rejections. Reserved
headers fail before network access. A primed POST exceeding the raw event budget
terminates without a second POST or any GET. Decoder chunk-boundary and size
properties remain shared by POST and GET; no new public domain type is added.

Remaining comparisons include further response/notification control/error and
concurrent retry interleavings. The existing GET content-type, POST-404 recovery
and terminal-call-settlement differences remain. Overflowing JavaScript retry
values, persistent interpreters, sandbox/service integration and automatic CLI
installation remain separate work.

Verification for this increment: all 560 `kirin-mcp` tests passed, including 309
shared-recovery tests; the actual pinned reference passed all 194 shared HTTP
histories plus the existing stdio, instruction and negotiation comparisons.
Workspace/all-target Clippy with warnings denied, formatting and whitespace
checks passed.

### GET body parsing independent of Content-Type

The successful GET path now applies the bounded SSE decoder regardless of the
response Content-Type, as the actual pinned client SDK 2.2.0 does. POST response
content negotiation remains separate. HTTP errors, 405 termination, bearer and
session/protocol/custom headers, reserved-header rejection and input-size limits
retain their existing handling. No new public domain type is introduced.

Six header variants run over legacy/modern response resumption and JSON/SSE
catalog replies (24 histories), plus initial and resumed legacy notification
streams with both catalog formats (12 histories): missing, text/plain,
application/octet-stream, application/json with charset, mixed-case event-stream
and a non-UTF-8 header value. Notification bodies drive a real tools/list refresh
after cursor omission. The existing malformed-body history now checks the exact
extra cursorless GET ending in 405. Both runners retain catalog/guidance, check
response correlation and exact cursor traces, count accepted mutations and verify
quiet disposal. Shared HTTP coverage now totals 230 histories.

The remaining HTTP 404 recovery and terminal-call-settlement differences, further
error/concurrent retry interleavings, interpreter persistence, sandbox/service
integration and automatic CLI installation remain open.

Verification: all 592 MCP tests passed, including 345 shared-recovery tests.
The actual pinned DeepSeek supervisor and SDK passed all 230 shared HTTP
histories, plus the existing stdio, instruction and negotiation comparisons.
Workspace/all-target Clippy with warnings denied, formatting and whitespace
checks passed. These fixture comparisons do not establish live model inference
compatibility.

### POST 404 rejection without transport recovery

The POST adapter now reports HTTP 404 as a request-local error, matching the
actual pinned TypeScript client SDK 2.2.0 and supervisor. It does not emit rmcp's
SessionExpired, clear the active session, withdraw the catalog/guidance, start a
new handshake or replay the uncertain mutation. A 404 response is rejected even
when its body looks like a successful JSON-RPC or SSE result or a JSON-RPC error.
Pre-session legacy discovery keeps its existing correlated-rejection fallback.
This supersedes the POST-404 recovery difference recorded in earlier sections.

Forty-eight additional shared histories cover six 404 bodies (empty, plain text,
malformed JSON, JSON-RPC error, JSON-RPC result and SSE), recovery enabled and
disabled, legacy/modern negotiation and JSON/SSE catalogs. Each checks the
retained complete generation and scoped prompt, exactly one accepted mutation,
a successful subsequent read on the original session, no extra handshake,
unique request IDs, exact call arguments/order and quiescence after disposal.
The established-request matrix now contains 64 histories and shared HTTP
coverage totals 278 histories.

A separate 30-case local wire matrix rejects 404 for outgoing requests,
notifications, results and errors across the same six body formats. The existing
Rust SDK comparison retains 102 cases; its two attached-404 cases are now
covered by the intentional TypeScript-compatible behavior. Native reconnect
fixtures now interrupt response connections instead of returning 404, retaining
coverage of actual transport failure, recovery budgets, cancellation, atomic
publication, pagination generation isolation and mutation non-replay.

The new local wire test and shared 404 histories failed before the adapter fix.
After the fix, all 641 MCP tests pass, including 393 shared recovery/negotiation
cases and the 11 native reconnect tests. The unchanged pinned reference runner
also passes all 278 HTTP histories with actual scoped prompt assembly, plus
66 instruction, ten stdio recovery, nine stdio negotiation and thirty HTTP
negotiation cases. Workspace/all-target Clippy with warnings denied passes.

Terminal call-settlement timing, further stream/control/concurrent retry
interleavings, interpreter persistence, sandbox/service integration and automatic
CLI installation remain open.


### Terminal resumed GETs preserve the ordinary call's lifetime

Stopping response-stream GET resumption no longer synthesizes an immediate RPC
failure. HTTP 405 and exhaustion of the two-attempt GET budget release the old
response body and keep the stream idle until request cancellation, its deadline
or transport disposal. GET resumption remains stopped; no POST is replayed and
no connection generation is replaced. Completed RPCs, unprimed failures and
bounded parser-limit failures keep their existing behavior.

The prior shared terminal tests observed GET quiescence before cancelling but
never checked whether the ordinary call had already settled. Adding that
observation failed against Kirin and passed against the pinned reference SDK.
The repaired adapter passes it. Twenty-four additional histories exercise
natural request deadlines and disposal after the same terminal GET conditions:
405, exhausted 503 retries, and a successful malformed body followed by a
cursorless GET and 405. Together the 36 histories cover legacy/modern negotiation
and JSON/SSE catalogs. Cancellation and deadline histories also perform a fresh
read with the original complete catalog, guidance and scoped prompt; disposal
histories join cleanup and check traffic stays stopped. All histories verify
exact GET cursors, one accepted mutation, no repeated handshake and unique IDs.
Rust disposal first abandons its borrowed request before consuming the hub; the
reference disposes its shared handle while the request is pending.

Regression coverage passes all 665 MCP tests across the initial run and the
remaining-target rerun, including all 417 shared recovery/negotiation histories.
The initial run hit the existing 750 ms GET-observation watchdog once; an
isolated replay of all 36 terminal histories and the complete shared harness
then passed without extending that watchdog. Timeout diagnostics now include
the scenario and recorded traffic. The pinned reference runner passes all 302
HTTP histories, 66 instruction cases, ten stdio recovery cases, nine stdio
negotiation cases and thirty HTTP negotiation cases. All 48 model-adapter tests
also pass against local fixtures; this does not verify live inference with any
particular model. Workspace/all-target Clippy with warnings denied and the
workspace formatting check pass.

This closes the terminal GET settlement timing difference recorded above for
these histories. Other premature-stream/control/concurrent retry interleavings,
interpreter persistence, sandbox/service integration and automatic CLI
installation remain open.

### Well-known HTTP skill distribution

The `kirin-skill-http` adapter adds metadata discovery and bundle acquisition
from `/.well-known/skills/index.json`, exposed through `skills search-http` and
`skills fetch-http`. Its checked public selectors and entries use private fields
and fallible constructors, including during deserialization. Catalog discovery
does not fetch instructions. Acquisition reads a fresh index, validates every
advertised entry before file requests, preserves binary assets, and produces a
checked package for the existing digest-review and transactional-install flow.

The reference is Hermes commit
[`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`](https://github.com/NousResearch/hermes-agent/tree/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734),
specifically `WellKnownSkillSource` in `tools/skills_hub_sources.py` and its model
helpers in `tools/skills_hub_models.py`. The shared fixture has five URL
normalization cases and thirteen acquisition cases. The Python reference runner
checks both source hashes and executes those actual definitions with controlled
network/cache boundaries. All eighteen reference cases pass. This does not
exercise a live registry or the reference's underlying HTTP/SSRF transport.

The fixture records intentional stricter Kirin outcomes: invalid manifests fail
before file downloads, and invalid instruction metadata or a mismatched skill
name cannot become a package. Duplicate JSON fields, paths and names, portable
path collisions, incomplete downloads, size overflow, unsafe redirects and
non-public DNS answers are rejected. Each operation has a shared cancellation
token/deadline; checked public DNS answers are pinned to the actual connection.
HTTP tests separately exercise binary assets, cross-origin redirects, exact
limits, early EOF, malformed chunking and stalled response bodies.

Stateful PBT runs 32 histories of up to 24 acquire/review/install/remove/reopen
operations against an independent version/revision model. It mixes successful
downloads with missing files, invalid manifests/instructions and cancellation,
then tests incorrect approval digests, idempotent installs, stale revisions and
removals. Each operation reloads the real managed store and compares package
contents and revision. Sequential histories do not establish concurrent-writer
safety. A separate 64-case property checks selector serialization and origin.
An additional red-first boundary regression caught canonical URL expansion
exceeding the selector's accepted length: constructors now reject that overflow
before producing an instance, preserving serialization round trips.

The adapter's 15 tests pass, including the shared fixture and generated
histories. CLI validation passes 24 binary unit tests and two HTTP-acquisition
integration tests, covering help/config independence and rejected selectors
without leaking credentials or emitting a bundle.
Workspace/all-target Clippy with warnings denied and the workspace formatting
check pass. The raw-wire test checks that request bytes were actually received
before emitting its deliberately malformed response.

Mutable HTTP content has no immutable upstream revision or authenticated
publisher. The approved digest binds the observed origin, paths and bytes.
Direct Markdown URL acquisition, additional registry protocols, publisher
authentication and automatic install/update policy remain open. This closes
the well-known distribution gap for the tested protocol subset, not general
skills parity.

### Direct Markdown URL skill acquisition

`kirin-skill-http` now inspects a standalone Markdown URL and acquires its
explicitly referenced support files. `skills inspect-url` downloads instructions
only and returns checked metadata; `skills fetch-url` reads fresh instructions
and emits a package accepted by the existing review, scan and transactional
install commands. Private-field `UrlSkill`, `UrlEntry`, `UrlFetch` and `UrlSource`
instances have fallible constructors. Deserialization repeats validation,
including the union of downloaded and missing paths. Binary content and the
original selected URL are preserved; a redirect does not change the base for
support URLs or the digest-bound provenance.

The comparison uses `UrlSource` and `_referenced_support_paths` from the same
Hermes commit
[`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`](https://github.com/NousResearch/hermes-agent/tree/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734).
The shared fixture contains 24 extraction cases and nine acquisition cases.
`scripts/check_url_skill_reference.py` checks the hashes of
`tools/skills_hub_sources.py`, `tools/skills_hub_models.py` and `hermes_yaml.py`,
then executes the actual parser, YAML helper and adapter definitions with a
controlled HTTP boundary. It requires `ruamel.yaml` (tested with 0.18.16). Run:

```sh
python scripts/check_url_skill_reference.py \
  /path/to/upstream/tools/skills_hub_sources.py \
  /path/to/upstream/tools/skills_hub_models.py \
  /path/to/upstream/hermes_yaml.py
```

Both implementations consume the same extraction and acquisition inputs.
Assertions cover exact request paths, file sets and bytes, metadata and origin;
Kirin additionally checks explicit 404/410 missing paths and serialization.
Cases cover support directories, same-directory Markdown links, percent
encoding, query/fragment suffixes, duplicate references, globs, placeholders,
external links, traversal, collisions and unadvertised files. This comparison
executes no live registry and does not establish the reference transport's SSRF
behavior. Kirin's HTTP tests independently exercise redirects, pinned public
DNS, byte limits, incomplete bodies, malformed chunking, cancellation and an
operation deadline shared across the root and support requests.

The fixture records deliberate differences required by checked package
invariants. Invalid frontmatter or a missing/invalid skill name cannot become an
installable package; at this stage, the URL-slug fallback and unnamed
`awaiting_name` draft flow were unimplemented (addressed in the next section).
Portable path collisions fail before support downloads,
rather than silently dropping the colliding references. Only support-file
404/410 responses are tolerated and reported; other status/transport failures
fail acquisition, whereas the reference skips them. These differences are
explicit remaining parity work or validation policy, not evidence of complete
behavioral equivalence. An irrelevant external link containing invalid UTF-8
percent escapes initially failed Kirin's shared test; filtering it before local
path decoding repaired that regression.

The stateful property now executes each of 32 generated histories against both
HTTP adapters (64 history executions), with at most 24 mixed
acquire/review/install/remove/reopen operations per history. An independent
version/revision model predicts rejection, approval, stale writes, idempotence
and removal. Every operation reloads the real managed store and checks revision,
origin and all modeled file bytes. These sequential histories do not prove
concurrent-writer safety. The existing 64-case selector property remains in the
suite.

The HTTP adapter's 24 tests pass, including the shared comparison fixture and
both adapters' stateful histories. CLI validation passes 24 binary unit tests
and two acquisition integration tests. The reference runners pass all 33 direct
URL cases and the prior 18 well-known cases. CLI integration checks help and
rejected selectors without model credentials; successful acquisition and store
reloads are exercised through the library's controlled HTTP server, not a live
CLI network endpoint. Workspace/all-target Clippy with warnings denied and the
workspace formatting check pass.

Publisher authentication, additional registries, automatic installation/update
policy and the broader interpreter/sandbox integration remain open. Live
inference with Gemma 4 31B or DeepSeek Flash 0731 is still
unverified; HTTP skill fixtures do not establish model compatibility.

### URL drafts and offline naming

`UrlSource::fetch_draft` now acquires bounded raw Markdown and its exact referenced
support files. `UrlDraft` is a distinct checked type with private fields and
fallible construction/deserialization; raw instructions with incomplete naming
metadata never become a `SkillPackage`. Its layout is validated before support
requests, including missing-file placeholders, portable path collisions, file
counts, UTF-8 references and byte limits. Deserialization rejects duplicate map
keys, unadvertised files, missing-reference mismatches and unknown wire versions.
Saved JSON is limited to an 8.1 MB regular file and revalidated on read.

`skills fetch-url --draft` emits this raw draft. `skills name-url-draft --draft
draft.json [--name research] [--description "..."]` finalizes it offline. Name
selection uses an explicit override when supplied, otherwise usable frontmatter,
then the URL filename or parent of `SKILL.md`. If none is usable, finalization
requires an explicit name. The source URL, original draft and
binary assets remain intact. Valid instructions with the selected name and no
description override are byte-exact; other cases rebuild the YAML header while
retaining unknown fields and the body. Only an absent description gets the
documented default. Malformed YAML, empty bodies, invalid remaining metadata and
overflow are still rejected. Approval binds the final package digest, after any
header changes.

The existing pinned reference runner accepts an additional
`--cli /path/to/hermes_cli/skills_hub.py` argument. It verifies the CLI snapshot's
SHA-256 (`5992701cd216e7a6176edc7dc3e3af5baf7288c8122a44accfbeaa33e37db5c8`)
before executing its actual `_is_valid_installed_skill_name` and
`_resolve_url_bundle_name` definitions and name pattern. Fourteen shared naming
cases execute the pinned source's inspect/fetch and the noninteractive CLI naming
function. They assert no extra HTTP calls during naming, unchanged root/support
bytes and synchronized metadata. Kirin consumes the same fixture for name
selection, acceptance, source attribution, original draft preservation and exact
binary bytes. These comparisons use controlled HTTP/console boundaries and do
not execute the full Hermes CLI or interactive terminal prompts.

The fixture explicitly records policy differences: Kirin requires portable
lowercase hyphenated names and complete valid installable metadata; the reference
also admits uppercase/underscore names and tolerates malformed or empty metadata
bodies. Hermes updates the bundle's external name without rewriting `SKILL.md`;
Kirin rebuilds incomplete metadata to preserve its checked package invariant.
Kirin also allows an explicit override for an already named draft. These are
intentional differences, not evidence of identical serialized package bytes.

A new independent command-model PBT runs 32 histories with at most 24 mixed
acquire/name/approve/install/remove/reload commands. Its primitive state tracks
raw and named versions, two installed names and the store revision. Every step
reloads the real saved draft and managed store, checking all modeled bytes,
provenance, revision, stale writes, wrong-digest rejection, idempotence and
failure preservation. Corrupt saved drafts, bad descriptions, unsafe names,
invalid UTF-8, unsafe references, HTTP failure and precancellation remain
reachable. Together with the existing two-adapter histories, this is 96
sequential history executions; it does not prove concurrent-writer safety.

The HTTP adapter's 31 tests, CLI library's 26 tests, CLI binary's 24 tests,
store's 11 lifecycle tests and three CLI acquisition integration tests pass.
The acquisition tests execute offline naming without model
credentials and reject an oversized draft without producing package stdout.
The controlled HTTP integration aborts its server before naming, then verifies
the reviewed installation through a real store reload. The pinned URL runner
passes all 47 extraction/acquisition/naming cases. Workspace all-target Clippy
passes with warnings denied, and the formatting check passes. Live model
inference remains unverified.


### LobeHub catalog and checked agent conversion

The actual `LobeHubSource` in Hermes commit
`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`
([source](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_sources.py))
searches title, description and tags in catalog order, previews 200 characters,
and converts a fetched `systemRole` into a single `SKILL.md`. Kirin exposes
these operations through checked `LobeHubSkill`, `LobeHubEntry` and
`LobeHubSource` types and three CLI acquisition commands. No instruction is
installed or executed during acquisition.

The shared fixture contains ten search cases and five conversions: wrapped and
flat catalogs, title/description/tag and joined-field matching, input ordering,
limit behavior, Unicode previews, title-derived identifiers, optional source
prefixes, absent roles and YAML-sensitive metadata/body content. The Python
runner executes actual hash-checked upstream class/model definitions with a
controlled HTTP/cache boundary. It checks exact upstream request URLs, package
identity, community classification and instruction bodies. Kirin runs the same
cases over a real local HTTP fixture and additionally parses the safely
serialized frontmatter. This proves those controlled semantics, not live service
availability or byte-identical YAML serialization.

To rerun the upstream comparison, save `tools/skills_hub_sources.py` and
`tools/skills_hub_models.py` from that commit, then run:

```sh
python3 scripts/check_lobehub_reference.py /path/to/skills_hub_sources.py /path/to/skills_hub_models.py
```

The SHA-256 hashes of source bytes with trailing LF bytes removed are
`5233ca762a8ceebe462ec1ad956c6ae5cad3782eea7d0366b1201aa6753c864f`
and `59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835`,
respectively. Upstream raw YAML interpolation can misrepresent punctuation and
newlines; Kirin serializes YAML. Kirin also validates the complete catalog before
filtering, rejects duplicate/nonportable identifiers, requires fetched identity
to match the request and enforces the checked package's description/body limits.
These are deliberate admission differences. No stale cache or fallback package
is returned after acquisition failure.

The independent command-model PBT runs 32 sequential histories of at most 24
mixed fetch/search/review/install/remove/reload operations. Its state contains
only a candidate version, optional installed version and store revision. Each
step reloads the real saved candidate and managed store, checks body/provenance,
revision and digest stability, and compares exact domain errors for wrong
identity, empty descriptions, HTTP failure, precancellation, stale writes and
incorrect digest approval. Failed acquisition/review leaves the candidate and
installed package unchanged; idempotent installation/removal does not advance
the revision. This does not establish concurrent-writer behavior.

Validation for this slice passes: 39 HTTP adapter tests; 26 CLI library,
24 CLI binary and four acquisition integration tests; 11 managed-store lifecycle
tests; and the model adapter's four reasoning tests plus its independent
96-history replay portability property (at most 24 operations per history).
The pinned Hermes LobeHub runner passes all 15 shared cases. HTTP/catalog and
agent byte limits are tested at the exact boundary and one byte beyond, and
catalog count admission is checked at 20,000 and 20,001 entries. Model tests use
controlled fixtures; Gemma 4 31B and DeepSeek Flash 0731 live inference, tools,
MCP and skills end-to-end behavior remain unverified.

Workspace all-target Clippy passes with warnings denied.

### browse.sh catalog, content acquisition and persisted origins

Hermes commit `dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734` includes
[`BrowseShSource`](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_sources.py):
search and inspect the community catalog, resolve `/api/skills/{slug}`, then
fetch the advertised `skillMdUrl` as a single `SKILL.md`. Kirin now exposes
checked `BrowseShSkill`, `BrowseShDetails`, `BrowseShEntry` and `BrowseShSource`
types and `search-browse-sh`, `inspect-browse-sh`, `fetch-browse-sh` CLI commands.
Private fields, fallible constructors and serde revalidation enforce admission.
Acquisition produces a package for explicit digest review and installation.

The shared fixture has thirteen search/inspect cases and six fetch cases. It
covers all six search fields, joined-field matching, Unicode previews, catalog
order, limits, missing-description display fallback without duplicating search
fields, optional identifier prefixes, CDN content, extensionless content URLs,
absent/null detail URL fallback to raw GitHub content, and missing identifiers.
The Python runner executes hash-pinned upstream source/model/URL-helper
functions with controlled HTTP/cache boundaries. Kirin executes the same cases
through local HTTP, checking exact package bytes, origin and request order.
The missing-description search case first failed in Kirin and passed in the
reference; matching now uses the original description field while display
metadata retains its fallback. These are controlled comparisons, not execution
of the full upstream CLI or model inference.

To repeat the reference comparison, save `tools/skills_hub_sources.py`,
`tools/skills_hub_models.py` and `utils.py` from that commit, then run:

```sh
python3 scripts/check_browse_sh_reference.py /path/to/skills_hub_sources.py /path/to/skills_hub_models.py /path/to/utils.py
```

Their SHA-256 hashes after removing trailing LF bytes are, respectively,
`5233ca762a8ceebe462ec1ad956c6ae5cad3782eea7d0366b1201aa6753c864f`,
`59a5ed52cc2f596a6089051eb3721353d09053a227331cbc090542393085f835`
and `58d24b200a8fa9813848da4f7a5eb2a45e17cf2be5b10db2a384bf7969a3ee48`.

Kirin deliberately validates the entire catalog before filtering, rejects
unsafe/duplicate slugs and malformed metadata, checks downloaded frontmatter
against the advertised name, and applies package/body limits. Equal names from
different slugs are distinct search results. It accepts only the exact
`raw.githubusercontent.com` fallback host, rejects invalid provided detail URLs
instead of silently falling back, and canonicalizes package identifiers with
the source prefix. The reference permits raw GitHub subdomains and preserves
the caller's identifier form. Kirin uses fresh bounded requests rather than
the upstream catalog cache. HTTP safety, cancellation and an operation deadline
are shared with the existing HTTP skill adapters. These admission and caching
differences remain explicit; they are not byte-for-byte interface parity.

An independent command model runs 32 generated sequential histories of at most
24 mixed fetch/search/review/install/remove/reload operations, plus its recorded
regression seed. Primitive state tracks candidate origin/version, installed
origin/version and store revision. Every step reopens the real saved package
and store and checks exact content, provenance, digest stability, errors and
revision. Wrong identity, unsafe URLs, malformed catalogs, HTTP failures,
precancellation, wrong digest and stale revisions remain reachable. A minimal
three-operation counterexample (install, fetch a same-name package from another
origin, install) exposed an incorrect test-model assumption. The model now
matches the established store contract: origin changes are rejected until the
old package is explicitly removed; rejection preserves the installation and
revision. The seed is retained. This is sequential persistence evidence, not a
concurrent-writer guarantee.

On 2026-10-28, the CLI also searched the live public browse.sh catalog for
`contract`, inspected the returned
`browse-sh/sam.gov/contract-opportunity-search-axgs2u` entry, fetched its package
and passed that package through offline `skills inspect`. Search and inspect
metadata agreed; the sole `SKILL.md` was 15,431 bytes with SHA-256
`7162df248e9413c2fd4d8e058f7db7b09255cd2fdfb41157e7c6d3dd0d82c69c`.
This is a point-in-time acquisition check against mutable catalog content.
The downloaded instructions were neither installed nor executed; this does not
establish model, tool, MCP or skill-execution end-to-end behavior.

Validation for this slice passes: 48 HTTP adapter tests (including eight browse.sh
tests), 26 CLI library tests, 24 CLI binary tests, five acquisition integration
tests and 11 managed-store lifecycle tests. The pinned Hermes runner passes all
19 shared browse.sh cases. Catalog, detail and body admission are tested at their
exact byte limits and one byte beyond; catalog counts are checked at 20,000 and
20,001 entries. An existing direct-URL deadline test exposed scheduler-dependent
wall-clock timing under load. Its replacement synchronizes both real loopback
requests under a paused clock, checks the operation is pending at 499 ms, then
checks timeout at 501 ms despite the second request starting at 300 ms. Truncated
responses and cancellation retain separate coverage.

Workspace all-target Clippy passes with warnings denied.

### Bounded unified skill discovery

A new `kirin-skill-hub` crate composes host-owned discovery adapters without
model, runtime, installation or storage dependencies. Its request, source
identity, filter and metadata types keep fields private, validate constructors
and route deserialization through the same checks. Provider normalization is
checked after Unicode lowercasing as well as before it. Query size is 1024
bytes; both result limits are 1–100; registrations are bounded to 32 unique
identities and the overall search deadline to five minutes.

`skills search-hub --sources examples/skill-hub-sources.json --query research`
composes the existing GitHub taps, well-known HTTP, LobeHub and browse.sh
adapters from an explicit bounded JSON configuration. All CLI adapters assign
community trust. Provider labels narrow discovery and never elevate trust.
Well-known HTTP search validates the entire catalog before filtering and then
limiting, including invalid entries outside the requested match set.

At most eight sources run concurrently. Completed results survive other source
failures and deadline expiry, while cancellation returns an error and drops all
pending futures. Each source has a completed count, failed, timed-out or skipped
observation; remote error text is omitted. Counts describe filtered results
before cross-source deduplication and the final result limit. GitHub tap failure
marks the entire GitHub registry failed and omits its partial entries. Its
existing source-specific search still exposes individual tap outcomes.

The core follows the pinned Hermes source selection and index-miss routing:
when a host injects an available central index, covered API registries are
skipped initially; a nonblank, unfiltered query returning no index entries
retries covered registries except GitHub. That retry has at most eight seconds
and cannot extend the original deadline. Official sources remain eligible
under explicit source selection. Identifier deduplication retains the highest
host-assigned trust in the first identifier position, then uses stable trust
sorting and the requested limit. Equal-trust duplicates keep the first result;
different identifiers sharing a name remain separate.

The shared fixture contains 22 routing, fallback and merge cases derived from
actual functions at Hermes commit
`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`. The reference runner checks source
hashes and executes selection, fallback and deduplication functions with
controlled source descriptors and provider labels. Transport, threads and
central-index downloads are outside this runner's scope:

```sh
python3 scripts/check_skill_hub_reference.py /path/to/skills_hub_search.py /path/to/skills_hub_models.py
cargo test --locked --offline -p kirin-skill-hub -p kirin-skill-http -p kirin-cli
```

Rust tests additionally cover cancellation without partial success, at most eight
live adapters, queued work at expiry, failed-index fallback within the original
deadline, oversized adapter results, provider filtering and constructor/serde
admission. An independent merge oracle checks 96 generated cases across three
asynchronously completing sources. These are pure asynchronous discovery
histories with no storage; they do not claim persistence or installation
conformance.

Validation passes all 376 tests across the CLI, HTTP source and hub crates,
including 49 HTTP tests and ten hub tests. The pinned Hermes runner passes all
22 shared cases. A read-only CLI smoke search against the public LobeHub and
browse.sh catalogs completed both sources and returned three bounded,
community-trust entries; this verifies discovery, not acquisition or execution.
All-target Clippy for the three affected crates passes with warnings denied.

Remaining work at that point included a central-index HTTP/cache adapter, skills.sh, ClawHub,
optional bundled source integration and broader installation conformance.
Discovery metadata cannot authorize a fetch or activate instructions. This slice
does not establish live model compatibility or MCP/skill execution end to end.


### Acquired and persisted Hermes central-index search

`kirin-skill-index` validates remote rows before constructing immutable domain
metadata and ranks matches using the actual pinned `HermesIndexSource.search`
contract: provider filtering before top-N; exact name, name prefix, exact provider,
whole name/provider word, name substring, then other metadata; stable index order
within each rank. Blank queries preserve catalog order; surrounding whitespace
in a nonblank query remains significant. Twenty shared cases execute the actual
class through `scripts/check_skill_index_reference.py`, which checks the pinned
source hash before extracting its definitions. The Rust ranking property uses an
independent bucket oracle across 128 generated catalogs.

The HTTP adapter acquires the fixed public index using the existing DNS pinning,
public-address, redirect and response-size guards. It requests identity encoding
on every hop. Limits are 64 MB and 200,000 rows. Unlike the reference, invalid
rows are excluded with an observable count, all remote trust labels become
community trust, and future cache timestamps cannot satisfy freshness. No row
can authorize installation or execution. Search yields between bounded scan
chunks so cancellation and the run deadline can interrupt large catalogs.

A separate singleton SQLite database persists checked catalog bytes and observation
time in one transaction. Its constructor verifies database identity, version and
exact schema. The loader uses fresh metadata through the inclusive TTL boundary,
tries remote refresh for older data and uses stale nonfuture metadata only after
refresh failure. Cancellation never becomes stale success. Cache load/store
failures remain observable and do not block a successful remote response. Invalid
cache bytes are a miss. Cache setup failure is reported as index unavailability.

The CLI accepts optional `hermes_index` settings, including `cache_path` and
`ttl_seconds` (default 21600), under one overall command deadline. Index preparation
gets half the command budget, with a separate fifteen-second network deadline.
Explicit selection of another registry skips cache/network work. The JSON observation records origin,
accepted/rejected rows and cache failures; unavailable indices leave other
registries eligible. A real CLI subprocess test reopens seeded SQLite metadata,
filters by provider before limiting and verifies community trust and routing.

The stateful SQLite property runs 64 command histories, each up to 48 operations:
store, refresh with controlled clock and remote success/failure, reopen, corrupt
payload and reject invalid timestamps. It reloads the real database after every
operation and compares timestamp, metadata and refresh origin against a small
independent model. A separate concurrent-writer test verifies that the
stored timestamp/catalog pair is one complete committed value. No minimal
counterexample was found in these generated histories. These tests establish
cache and discovery behavior, not installation or model inference compatibility.
The five affected packages pass 404 unit and integration tests. Five separate
model reasoning tests also pass using local HTTP fixtures. All-target Clippy for
the five affected packages passes with warnings denied, and workspace formatting
passes its check.

At this stage, direct skills.sh/ClawHub APIs, bundled sources, central-index
identifier inspect/fetch translation and broader installation conformance remained unaudited.
On 2026-10-28, live CLI validation reopened a public-index cache with 102,266 accepted rows and
three rejected rows, returning three community-trust research results. A separate
cold acquisition on the same connection returned unavailable: an independent
15-second download check received about 7.8 MB of the 43.6 MB response before
its deadline. This is not evidence of successful cold acquisition. Decoding and
SQLite work already running on blocking workers may finish after cancellation.

Neither this slice nor local model wire fixtures establish live Gemma 4 31B or
DeepSeek-V4-Flash-0731 tool/MCP/skills execution end to end.

## Central-index identifier inspection and acquisition

The same pinned Hermes source now runs 11 additional identifier lookup cases and
12 acquisition-routing cases through `scripts/check_skill_index_reference.py`.
They cover exact-before-alias lookup, one known prefix removal, stable first alias,
case sensitivity, resolved paths, original repository paths, unresolved skills.sh
slugs, unavailable entries and distinct repositories. The runner invokes the
actual hash-checked `HermesIndexSource` with a controlled GitHub boundary; it does
not establish upstream GitHub transport compatibility.

Checked index entries retain optional GitHub locations. Older cached entries
without them still deserialize for discovery. Mutable reference selectors cannot
be embedded in locations. `inspect-index` returns metadata and freshness without
GitHub requests; `fetch-index` emits a checked bundle for the existing review and
installation commands. Each repository is resolved once per acquisition and every
candidate is fetched at that commit, with one overall deadline and cancellation.
Only an absent skill permits fallback. Malformed trees, transport errors, byte
integrity failures and backend repository/commit mismatches stop acquisition.

For skills.sh rows, a missing advertised path can locate the requested directory
in the pinned tree. Otherwise only a sole root or generic `skills`, `.agents/skills`
or `.claude/skills` directory qualifies. Concrete GitHub rows do not substitute
another directory. Symlink manifests and link ancestors cannot become packages.
Kirin deliberately retains the package's actual GitHub origin, commit, manifest
name and byte digest; Hermes rebinds bundle source/identifier to index metadata and
can rename a generic wrapper to the requested slug. The acquired result exposes
original index metadata separately, so labels never grant package provenance.

Four affected packages pass 428 unit and integration tests. The new pure routing
property generates 96 acquisitions over six independent presence/source/repository
flags and checks an independent priority oracle, resolve counts and exact package
origin. No counterexample was found. Fixed adversarial adapters cover cancellation
at every boundary, noncooperative deadline expiry and source/commit mismatches.
The CLI subprocess tests reopen real SQLite locations and verify alias inspection,
missing-target failure and validation before configuration I/O. An initial default
parallel GitHub run hit an existing three-second fixture deadline; the complete
four-package run passed with two test threads. The four-package all-target Clippy
check passes with warnings denied, and the workspace formatting check passes.
This is local fixture evidence.

At that stage, direct skills.sh/ClawHub APIs, bundled-source acquisition, broader
installation conformance and live model tool/MCP/skills execution remained unaudited.

## Direct skills.sh query search and pinned GitHub acquisition

The same Hermes commit now runs 11 shared API-search and 25 standard-path fetch
cases through `scripts/check_skills_sh_reference.py`. The runner hash-checks and
executes the actual `SkillsShSource` and GitHub identifier splitter, with controlled
HTTP, cache and GitHub boundaries. It covers API ID precedence, source/skillId
fallback, name fallback, install counts and comma formatting, Unicode query text,
slice-before-invalid-row filtering, legacy input prefixes, nested paths, each
standard directory and absence. These cases do not test the live skills.sh API or
upstream transport. The Rust fixture uses the shared guarded HTTP transport.

`kirin-skill-http` exports checked `SkillsShSkill`, `SkillsShEntry` and
`SkillsShSource` types. Deserialization uses their checked constructors. A raw API
ID is canonical; only caller identifiers strip one registry prefix, so a real
GitHub owner named `skills-sh` is not mistaken for an alias. Query parameters use
URL encoding. The direct API requires a nonblank query, a 1–100 limit and bounded
metadata/response sizes. Malformed envelopes, HTTP failures and cancellation stay
errors rather than successful empty results. Rows with invalid identifiers or
metadata are excluded after slicing, matching the reference ordering. Remote
trust labels cannot elevate the CLI's community trust.

Acquisition resolves the underlying repository once, then tries the literal path,
`skills/`, `.agents/skills/` and `.claude/skills/` in that order. If all are absent,
the existing pinned-tree locator can find the slug directory or a sole generic
skill. Every read shares the original commit and one overall deadline. Only an
absent manifest permits fallback; transport/integrity errors stop. Cancellation
is checked after backend callbacks. Located repository/commit and package
source/revision must match. Repeated locations are not fetched twice. The result
retains actual GitHub origin, manifest name, commit and bytes rather than Hermes'
registry relabelling and generic-wrapper renaming.

The CLI adds `search-skills-sh` and `fetch-skills-sh`, independently of model
configuration. `"skills_sh": true` includes the direct API in `search-hub`, where
existing central-index suppression and miss fallback apply. Fetch emits a package
for the existing explicit review/install workflow.

This slice intentionally leaves sitemap/featured enumeration, HTML detail-page
metadata, title/token matching and alternate-repository discovery, direct ClawHub
APIs, broader installation conformance and live model tool/MCP/skills execution
open. An empty query is rejected explicitly rather than presented as a full catalog.

A read-only live smoke check on 2026-10-28 ran
`kirin skills search-skills-sh --query rust --limit 1` and returned one checked
identifier, `skills-sh/apollographql/skills/rust-best-practices`. This checks current
API reachability and the CLI search path; it does not verify acquisition,
installation, instruction execution or a model's tool handling.

A follow-up live acquisition of that identifier was rejected with
`invalid input: skill allowed-tools`: the published manifest declares scoped
selectors including `Bash(cargo:*)`. At that commit Kirin accepted only plain tool
names. That run remains a failed acquisition smoke test. The follow-up below
addresses the observed parsing gap without changing the host's authorization policy.

Validation: the full three-package run (`kirin-cli`, `kirin-skill-http`,
`kirin-skill-hub`) passed 396 tests with two test threads. After additional test-only
hardening, all 63 `kirin-skill-http` library tests passed. The new routing PBT runs
96 cases across four standard-path hits, a located hit and absence, using slugs up
to 26 ASCII characters. It checks call order, one resolution and immutable package
origin; it is a single-acquisition property, not a stateful or concurrency claim.
Focused cases also cover a repeated located path, forged repository/commit,
post-callback cancellation, a shared deadline spanning resolution and fetch,
encoded query parameters and checked metadata serialization round trips.
The three-package all-target Clippy check passes with warnings denied.
After the lint-only condition simplification, all 11 skills.sh tests passed again.
The workspace formatting check and `git diff --check` pass.

### Scoped skill tool declarations

The follow-up adds a private-field `SkillToolSelector`, constructed through
`try_new` and checked deserialization. It preserves plain names and literal
`Name(scope)` forms, including `Bash(cargo:*)` and `Bash(git status:*)`.
Frontmatter splitting respects spaces inside a scope. Selectors are bounded to
1024 bytes and lists to 24000 bytes; empty scopes, nested/unbalanced parentheses,
controls and non-space whitespace inside scopes are rejected. This is a bounded
advisory syntax, not an implementation of every host's selector language.

The [Agent Skills specification](https://agentskills.io/specification) includes
scoped `allowed-tools` examples and describes the field as experimental.
Kirin retains its existing advisory semantics: activation checks the base tool's
availability, preserves the complete declarations in active-skill serialization,
and leaves approval, visibility and execution policy to the host. It neither
interprets the scope nor claims to enforce its command/path restriction. No tool
aliases are automatically installed. A declaration cannot preapprove a mutation
or hide another tool the host has exposed.

Test-first evidence: the new registry activation/replay regression failed with
`Invalid("skill allowed-tools")` before the implementation. Afterward the targeted
run passed 39 tests: 23 engine, four selector and 12 registry tests. The engine
case checks a scoped available tool, a missing tool and unchanged mutation approval;
the pure properties cover literal/serde/list round trips and arbitrary strings.
These are parser and activation tests, not live model or command-sandbox tests.
The failed live acquisition recorded above has not yet been repeated with the
updated executable, and scope enforcement remains outside this adapter.
The `kirin-core` and `kirin-skills` library Clippy checks pass with warnings denied.

## Direct owner-aware ClawHub inspection and acquisition

The ClawHub adapter at Hermes commit
[`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`](https://github.com/NousResearch/hermes-agent/blob/dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734/tools/skills_hub_clawhub.py)
provides the reference for direct identifier parsing, detail lookup, owner
retention and version/file fallback. `scripts/check_clawhub_reference.py` verifies
the source/model hashes and executes the actual pinned definitions over shared
fixtures. Its HTTP, ZIP and raw-file boundaries are controlled; it does not test
the upstream ZIP decoder, live registry or transport. Rust tests use the same
identity/acquisition cases through local HTTP, including actual ZIP decoding.

`kirin-skill-http` adds checked `ClawHubSkill`, `ClawHubEntry` and
`ClawHubSource`. Fields remain private; deserialization uses checked constructors.
Accepted identity forms include a bare slug, `clawhub/slug`, `@owner/slug`,
`clawhub/@owner/slug` and `owner/skills/slug`. An explicit owner survives missing
owner metadata and is propagated to every version/download request. A conflicting
detail owner yields absence; a conflicting explicit slug or version-metadata
owner/version fails integrity checks. Inspection can enrich a bare slug with the
returned owner, which remains a declared identity rather than authentication.

Fetch resolves `latestVersion.version`, then `tags.latest`, then the first
version-list row (array or `items` envelope). It attempts `/download` first;
missing/invalid ZIPs or ZIPs without `SKILL.md` can fall back to top-level or nested
version files, inline content, or guarded raw URLs. Ordinary absence permits
fallback; HTTP, integrity and cancellation failures stop. One overall deadline
bounds every await. Acquisition shares DNS pinning, public-address checks,
manual bounded redirects, no ambient proxies/credentials, no HTTPS downgrade and
bounded responses with the existing HTTP transport.

Packages retain the manifest name and exact accepted bytes. Their `clawhub`
source identifier records owner, slug and resolved version; a registry label does
not populate the immutable revision field. Existing content digests bind declared
origin and acquired bytes. No remote metadata elevates community trust or bypasses
the existing review/install path. The CLI exposes `inspect-clawhub` and
`fetch-clawhub` without model configuration, with cancellation through Ctrl-C.

At this acquisition stage, search, catalog walking, batch owner enrichment and
ZIP/enrichment retry policies remained open. Non-string
tag-array entries are rejected rather than coerced as in Python. Kirin applies
its existing portable path, package/manifest and aggregate size validation, and
rejects ambiguous duplicate paths rather than preserving Python's overwrite
behavior. Live registry acquisition and model-driven MCP/skills execution remain
unverified.

ZIP metadata is checked before constructing the library's name-indexed archive:
the decoder otherwise silently collapses exact duplicates. The bounded ordinary
ZIP envelope requires a single disk and at most 4,096 central entries; ZIP64
envelopes are unsupported. A duplicate-`SKILL.md` regression first reproduced the
silent replacement before this check was added. No archive is extracted onto the
filesystem. Portable paths, UTF-8, per-member and aggregate package bounds still
apply after decoding. Actual decoded bytes, including discarded non-UTF-8
members, share a 2,000,000-byte budget. A compressed binary-member regression
first failed when these discarded bytes were not counted.

Validation: the pinned Python comparison passes 13 identifier and six acquisition
cases. The Rust run passes 111 tests (78 HTTP-source library, 26 CLI library and
seven CLI HTTP integration tests), including a 96-case pure identifier property.
The property tests identity normalization, not network histories. Both crates'
all-target Clippy checks pass with warnings denied. These checks use local
fixtures and do not establish live model or registry compatibility.

## ClawHub discovery and bounded catalog snapshots

The same pinned Hermes adapter supplies the search/ranking and cursor-walk
reference. Seven new shared cases execute its actual definitions with controlled
HTTP and cold, disabled caches: multiword exact lookup before catalog access,
opaque cursor encoding and duplicate rows, additive ranking plus an exact hit,
listing-API fallback, punctuation fallback, normalized multiword candidates and
an identifier-shaped miss. The comparator asserts both returned entries and
ordered requests. Rust exercises those cases through real local HTTP. The
comparison normalizes returned identities to slug plus owner: Kirin retains an
advertised owner in the checked address, while Hermes listing metadata retains
it separately. No live registry call is part of this evidence.

`ClawHubSource::search` implements the direct-candidate order, ASCII query terms,
additive name/slug/description score, stable tie ordering, case-insensitive final
deduplication and listing fallback. Search limits are 1–100; raw queries are
bounded to 1,024 bytes and reject controls before trimming. All network steps
share the source deadline and cancellation boundary. Listing rows cannot create
unchecked addresses or metadata. Invalid rows are skipped; malformed page
envelopes fail instead of creating complete cached snapshots.

`catalog` returns a checked `ClawHubCatalog` with private fields and checked
deserialization. Zero requests a full walk; positive limits stop at page
boundaries inside a twelve-second interactive budget. The walk requests 200 rows
per page and bounds retained entries to 150,000 and their text to 64 MiB, with a
750-page cap. Only cursor exhaustion (`exhausted`) is cached for six hours in the
source instance. Size-limited, budget-limited, missing-page, repeated-cursor and
page-cap outcomes retain explicit partial stop reasons. In particular, Kirin
does not adopt the pinned implementation's treatment of a page-cap exit as a
complete reusable snapshot. Aggregate size validation saturates rather than
overflowing platform-sized arithmetic. No new field permits unchecked domain
construction.

The CLI adds `search-clawhub` and `catalog-clawhub` with Ctrl-C cancellation and
no model configuration. The catalog command defaults to 200 entries and exposes
the stop reason. `search-hub` accepts an explicit `clawhub: true` source, retains
community trust and skips that registry before I/O for provider-only filters.
Discovery emits metadata; acquisition and reviewed installation remain separate
operations.

A stateful property generates 48 histories of at most 24 commands: replace the
origin with a complete or partial page, corrupt the origin JSON, read, pre-cancel
a read and expire the cache. An independent model stores only origin count,
partial status and cached count. Each read crosses the public catalog method and
actual HTTP transport, checking returned slugs, completion status and request
counts. Canceled reads must leave the snapshot and request count unchanged;
partial/error results cannot replace a complete snapshot. The model uses no
production transition or validator as its oracle.

Additional local HTTP cases stall a catalog response and independently exercise
the twelve-second walk budget, the source deadline and cancellation. Each is
followed by a successful read on the same source, proving that interrupted
requests did not publish a reusable snapshot. Constructor and deserialization
cases reject duplicate identities, unknown fields, invalid stop reasons and
individually valid entries whose aggregate text exceeds 64 MiB. All 48 generated
histories passed without a counterexample in this run.

Validation: 119 tests passed across the HTTP adapter library (85), CLI library
(26) and CLI HTTP integration suite (8). The hash-pinned Python comparator passed
13 identifier, six acquisition and seven discovery cases.
Clippy passed for both packages with all targets and warnings denied. A separate
model-adapter check passed all 19 HTTP, reasoning and streaming tests; these use
local responses and do not establish live Gemma or DeepSeek compatibility.

This closes the direct search/catalog route gap, not all ClawHub behavior.
Persistent/shared catalog caches, per-query caches, batch owner enrichment,
catalog-page retries and ZIP/enrichment retry policies still differ. The current
in-memory snapshot does not survive a CLI process restart. Live registry and
model-driven MCP/skills execution remain unverified.


### ClawHub catalog and ZIP retries (2026-10-28)

The pinned Hermes `dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734` adapter retries
catalog holes up to five attempts at the same cursor, resets its consecutive
failure counter after a successful page, and retries ZIP downloads only for
HTTP 429 (three attempts). Kirin now implements these policies. Interactive
catalog backoffs are 500 ms; full walks wait 2, 4, 8 and 8 seconds. The 750
catalog iteration cap counts attempts, including retries. A failed walk retains
its checked partial entries and `unavailable` status without publishing a cache.

The transport exposes typed internal HTTP status, transport and rejection
failures. Existing well-known callers retain their sanitized domain errors.
ClawHub catalog transport/status holes retry; ZIP transport/non-429 status
failures permit checked version-file fallback. URL/DNS-address policy,
redirect-limit, size and JSON/metadata validation failures remain terminal,
without retries. No error-message matching decides whether a failure retries.
The outer cancellation and operation deadline include all backoff waits, and
interactive catalog retries also share the twelve-second walk budget.

ZIP `Retry-After` accepts numeric seconds and HTTP dates; negative values and
past dates clamp to zero, fractional seconds truncate, waits cap at fifteen
seconds and absent/malformed values use five seconds. Nonfinite numeric values
are treated as malformed rather than allowing the pinned Python implementation's
integer conversion to raise or behave inconsistently. Finite values too large
for a duration saturate before applying the fifteen-second ZIP cap.

`scripts/check_clawhub_retries.py` executes the actual hash-verified catalog and
ZIP methods plus `agent/retry_utils.py::parse_retry_after_seconds`, with HTTP,
cache and clock boundaries controlled. The additional retry utility snapshot's
SHA-256 is `06bedffb67a2439a1b40d0a17e8638c36810a80b508dcda8c636d032cc913397`
after removing trailing newlines. Eighteen shared histories cover recovery,
failure-counter reset, attempt exhaustion, same-cursor retries, missing pages,
partial-result cache exclusion and ZIP delay/fallback decisions. Rust runs the
same cases through actual local HTTP and checks results, attempt counts, retry
URLs, timing bounds and subsequent cache behavior. This establishes controlled
retry behavior, not live registry availability.

A further stateful property generates 48 histories of up to 24 public operations:
read after zero to five HTTP/transport failures, return complete or partial data,
corrupt JSON, pre-cancel and expire the cache. Its independent model stores only
the last complete version. Every read asserts request counts, unconsumed script
rows, returned identities and stop reason. The public catalog method crosses
actual loopback HTTP; the model uses no production parsing or transition helpers.
Focused cases interrupt a retry wait through cancellation or the overall
deadline, check that no later request is dispatched, then recover on the same
source. URL/size/JSON failures are checked for no retry and no cache publication;
exhausted ZIP retries and other HTTP/transport failures exercise successful
checked version-file fallback.

Persistent/shared catalog caches, per-query caches, batch owner enrichment and
its retry policy still differ. Live model-driven MCP/skills execution remains
unverified, including Gemma 4 31B and DeepSeek-V4-Flash-0731. This increment does
not prove complete harness parity.

Validation: all 127 relevant tests passed (HTTP adapter library 93, CLI library
26, CLI HTTP integration eight). The original 13 identifier, six acquisition
and seven discovery cases still pass against the pinned Python source; the new
comparator passes seven catalog and eleven ZIP retry histories. The additional
48-history retry/cache property found no counterexample. Both the interactive
budget across repeated failure resets and malformed/nonfinite/extreme
`Retry-After` cases passed.
Clippy passed for both packages with all targets and warnings denied, and
workspace formatting passed. The implementation and fixture checks above do not
remove the remaining gaps listed in this section.

## ClawHub batch owner enrichment

Optional owner enrichment now follows the inspected Hermes
`_fetch_owner_handle` and `enrich_owners` methods at commit
`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`. Existing owners are skipped;
concurrent lookups preserve catalog order and metadata. Each lookup has a
twenty-second attempt timeout and at most three attempts. Transport failures,
timeouts and 5xx retry after two/four seconds. HTTP 429 instead honors a valid
fractional `Retry-After`, without the ZIP downloader's fifteen-second cap.
Other 4xx, absent owners and malformed JSON stop that lookup without retry.
Fifty consecutive missing owners stop new admissions; success resets the count.

Checked options bound workers to 1 through 30 and the budget to whole
milliseconds from 1 through 120000. Checked report deserialization rejects
inconsistent counts and stop reasons, including a budget stop with no unfinished
work. The CLI exposes `--enrich-owners`, `--owner-workers` and
`--owner-budget-ms`; the latter two require enrichment and validate before HTTP.
CLI enrichment has a separate 120-second source deadline and accepts a budget
up to 119000 milliseconds. Its JSON report contains the new catalog, eligible,
processed and enriched counts, and the enrichment stop reason.

Intentional differences remain: Kirin returns a new snapshot without changing
the input or complete-catalog cache, rejects invalid handles/conflicting slugs,
and drops in-flight futures at the budget or failure cutoff. Python's executor
context may wait for submitted work. Kirin also bounds custom worker counts and
budgets; the upstream method permits larger values. CLI report totals do not
reproduce the Python progress-log stream. Cancellation, source deadlines and
URL/body guards remain terminal and cancel every borrowed worker/backoff.

`scripts/check_clawhub_owners.py` hash-checks the same three upstream snapshots
as the previous retry comparison and executes the actual owner methods.
Fifteen shared lookup histories compare returned owners, HTTP attempts, timeout
arguments and retry delays. Four deterministic single-worker batch histories
compare skip behavior, the failure cutoff and success reset. Separate Rust HTTP
tests verify overlapping workers, ordering, twenty-second attempt timeout,
budget partial results, cache preservation, cancellation/deadline and terminal
validation errors. The batch comparator establishes sequential semantics;
it does not establish Python/Rust concurrency equivalence.

An independent stateful property runs 48 histories of up to sixteen public
commands over actual loopback HTTP: enrich with successful/missing owners and
optional transient failures, pre-cancel and reset. After every command it checks
owners, request counts, untouched input, catalog stop reason, consumed scripts
and checked report round trips against a three-entry model. It does not use
production parsing or transition helpers to compute expected owners.

At this stage, persistent/shared catalog caches and per-query caches remained
work; complete catalog persistence is added below. Live registry
availability and model-driven MCP/skills execution remain unverified, including
Gemma 4 31B and DeepSeek-V4-Flash-0731. These comparisons do not prove complete
harness parity.

Validation for owner enrichment: all 136 relevant tests passed (HTTP adapter
library 101, CLI library 26 and CLI HTTP integration nine). The selected model
and CLI streaming regression suites also passed, bringing this run to 195
tests. All nineteen shared owner histories passed against the pinned Python
methods, and the 48-history stateful property found no counterexample. An
additional red/green regression rejects completed reports marked as budget
exhausted. Clippy passed for both changed packages with all targets and warnings
denied. These tests use local HTTP fixtures, not live model inference.

### Chat Completions nullable metadata and finish consistency

The JSON adapter accepts `tool_calls: null` as no calls. The SSE adapter accepts
null role/tool-call metadata and null or omitted function fragments without
publishing an executable call early. Non-null malformed fields still fail.
This follows the optional fields in the official OpenAI
[message type](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_message.py)
and [chunk type](https://github.com/openai/openai-python/blob/main/src/openai/types/chat/chat_completion_chunk.py).
This is a protocol comparison, not an executed differential test of that SDK.

Both paths require explicit `stop` and `tool_calls` finish reasons to agree with
the presence of calls. JSON responses that omit the finish reason or role keep
their existing compatible-gateway behavior. A supplied JSON role must be
`assistant`; a nullable SSE role is metadata rather than a final message role.
Non-null deprecated `function_call` fields are rejected instead of being
silently dropped. The `length` path continues to discard every call, preserving
safe text and reasoning. Final calls still pass checked constructors, including
identity, name, object-argument and duplicate-ID validation.

Regression tests first reproduced rejection of valid null fields and acceptance
of contradictory finishes. Loopback HTTP tests exercise JSON and byte-split SSE
with Unicode, reasoning, split arguments, omitted/null function metadata,
malformed metadata and unsupported legacy calls. An independent stateful
property runs 128 histories of up to 32 commands, mixing answer/reasoning/value
fragments, nullable no-ops and metadata-only slots. It checks observer output
after every command against logical string accumulation, then either verifies a
validated complete call after the terminal marker or rejects an injected bad
role, tool list, function, type or legacy call. Byte widths from one through 32
exercise transport fragmentation. The command vector and width shrink together.
The property exercises the stream parser; separate HTTP tests cover the actual
adapter boundary. No concurrency or live-model inference claim follows from it.

Gemma 4 31B and DeepSeek-V4-Flash-0731 live inference, including model-driven
MCP/skills execution, remains unverified. These changes improve compatible API
handling without establishing compatibility with any exact checkpoint.

Validation: all 53 model tests and 66 selected CLI tests passed, including the
new 128-history property with no counterexample. The CLI run covers its library,
`cli_stream`, `model_messages` and `streaming` integration targets. Clippy passed
for both packages with all targets and warnings denied; workspace formatting
checks passed. The entire workspace test suite was not rerun for this change.

### Chat Completions cache usage normalization

The shared JSON/SSE usage decoder accepts null optional cache/reasoning counters
as unknown, preserves explicit zeroes, and retains explicit nested
`cache_write_tokens`. DeepSeek's `prompt_cache_hit_tokens` aliases nested
`cached_tokens`. If both are supplied, they must match. Supplied hit/miss
counters must individually fit the input count; when a read count and a miss
count are known, their checked sum must equal the prompt count. Cache misses
never imply cache writes or a missing cache-read count. Normalized reports pass
`ModelUsage::try_new` before reaching observers or responses. The independent
provider-neutral usage buckets retain their existing domain contract.

These wire rules follow the optional counters in the official OpenAI
[usage types](https://github.com/openai/openai-python/blob/main/src/openai/types/completion_usage.py)
and DeepSeek's
[Chat Completions usage contract](https://api-docs.deepseek.com/api/create-chat-completion/).
This is a contract comparison, not an executed differential test against either
SDK or service. Required token counts still reject malformed values, and a
supplied `total_tokens: null` remains invalid.

Regression tests first reproduced dropped DeepSeek cache reads and acceptance
of malformed cache counters. Additional cases cover nullable details. A 128-case
property compares three wire representations with independently generated logical token
counts and rejects a mutated inconsistent partition. This is a single-value
property, not a stateful or concurrency test. Boundary examples cover unknown
versus zero, null alias fallback, missing-hit non-inference, malformed optional
counters, conflicting aliases and checked `u64` partition arithmetic.

Loopback HTTP regressions cover JSON, usage attached to the final content chunk,
and separate SSE usage trailers with byte-wise body fragmentation and Unicode.
They check final normalized responses and usage observations, accept repeated
equivalent reports with different alias spellings, and reject invalid or changed
reports without publishing their usage. A previously observed valid report may
remain visible when a later conflicting report aborts completion. These fixtures
do not establish live Gemma 4 31B or DeepSeek-V4-Flash-0731 compatibility.

Validation: all 60 model tests and 66 selected CLI tests passed. The CLI run
covers its library, `cli_stream`, `model_messages` and `streaming` targets. The
new 128-case usage property found no counterexample. Clippy passed for both
packages with all targets and warnings denied; workspace formatting checks
passed. The entire workspace test suite was not rerun for this change.

### Model admission and usage consistency review (2026-10-28)

Review baseline: `bb65fe6ee9fa5da50a9eb31b1943d91bbe262f1c`. The review covers
model configuration and response boundaries, with adjacent inspection of MCP
connection admission and filesystem skill selection. No new MCP or skills defect
was established in this pass.

The initial pass found these concrete model issues:

- Medium: Chat Completions admitted empty or malformed authentication headers.
  Failure was deferred to request execution and classified as a transient
  transport error. Construction now resolves and validates the header, marks it
  sensitive, and reports a redacted configuration error before any request.
  Child-process tests isolate environment fixtures; valid credentials are also
  checked through actual JSON and SSE HTTP requests.
- Medium: Chat Completions admitted control-containing or over-256-byte model
  identifiers that the Messages adapter already rejected. Both protocols now
  enforce the same identifier bounds at construction.
- Medium: explicit `reasoning_effort: "none"` failed deserialization. The enum now
  retains this value across configuration round trips and both HTTP paths;
  omitted or null effort still omits the request field. Endpoint-specific
  support and mapping of other effort values remain the caller's responsibility.

The admission regressions first failed on the old implementation (three failed,
one passed), then all four passed after the fixes. Missing, empty, whitespace,
CR/LF and DEL credential fixtures are rejected by both public constructors.
The explicit `none` value follows DeepSeek's official
[Chat Completions contract](https://api-docs.deepseek.com/api/create-chat-completion/).
These tests use local HTTP fixtures and do not establish live inference support
for Gemma 4 31B or the exact DeepSeek-V4-Flash-0731 checkpoint.

The next pass found a medium-severity usage admission defect: Chat Completions
accepted known cache/reasoning counts larger than their documented containing
counts and totals inconsistent with prompt plus completion. The shared JSON/SSE
decoder now validates those relations with checked addition before constructing
`ModelUsage`. Reads and writes are not assumed disjoint. Omitted totals remain
unknown even if adding the independent required counts would overflow. The
provider-neutral domain and Messages usage semantics remain unchanged.

A deterministic regression first failed on an inconsistent supplied total.
Additional examples cover each optional bound, exact boundaries, overflowing
explicit totals, maximum valid totals and omitted-total non-inference. The
128-case single-value property now generates bounded logical counts and checks
four invalid mutations as well as cache partitions. Loopback regressions cover
each malformed relation across JSON, final-content SSE usage and usage-only SSE
trailers, checking that invalid reports never reach usage observers. The rules
follow the official OpenAI
[usage field definitions](https://github.com/openai/openai-python/blob/main/src/openai/types/completion_usage.py);
this remains a specification comparison rather than a live SDK differential test.

Workspace validation exposed two further portability findings:

- Medium: `SqliteProgramJournal::try_new` passed ancestor aliases directly to
  SQLite's `NOFOLLOW` open. This rejected ordinary macOS temporary paths through
  `/var` and prevented journal initialization. The constructor now canonicalizes
  the existing parent directory before private-file validation and opening,
  while retaining terminal-file symlink rejection and SQLite `NOFOLLOW`.
  The host must still trust the parent directory. A new Unix regression creates
  an explicit parent alias, opens and reopens the database, and rejects a linked
  database filename. It failed before the fix and passed afterward.
- Low: spill cleanup tests compared canonical artifact locators with unresolved
  fixture paths. macOS aliases caused `strip_prefix` and directory-set assertions
  to fail despite correct storage behavior. The fixture root is now canonicalized;
  the independent age/content model and after-every-command assertions remain.
  The saved regression seed replays the minimal history `Save(0, "", 0)`.
  The property exercises save, touch, sweep, reopen and permission changes over
  48 histories of 1–24 commands through real filesystem storage.

Both affected crate suites passed after the portability fixes: 61 tests, including
the journal persistence/racing tests and spill cleanup property. The first full
workspace attempt also exposed an omitted local `KIRIN_TEST_NODE` setting;
the documented Node executable was supplied and that exact subprocess test passed.

Final verification on macOS, after the last Rust/test change:

- `cargo test --locked --offline --workspace --no-fail-fast` passed with
  `KIRIN_TEST_NODE` set to Node 24.19.0: 1,977 tests reported by result summaries
  plus six successful stdio lifecycle cases in the custom harness, zero failures,
  across 225 test/doc-test targets. One environment helper is intentionally
  ignored by the ordinary runner and invoked by its parent subprocess test.
  This final run includes all 65 model tests, the 128-case usage property and
  the 48-history spill cleanup property with its saved regression seed.
- `cargo clippy --locked --offline --workspace --all-targets -- -D warnings`
  passed, and `cargo fmt --all --check` passed.
- A fresh review of the complete updated diff, including new tests, the saved
  seed and documentation, found no additional actionable issue in this scope.
  `git diff --check` passed and the working-tree changes were inspected.

Linux CI and live Gemma 4 31B / exact DeepSeek-V4-Flash-0731 inference, including
model-driven MCP and skill use, were not run locally. This review establishes
the tested boundary and portability fixes, not complete migration parity or
the absence of possible improvements elsewhere.

## Persistent ClawHub catalog metadata (2026-10-29)

The pinned Hermes `skills_hub_clawhub.py` method `_load_catalog_index` reads and
writes the shared `clawhub_catalog_v1` key through `_cached_metas`/`_cache_metas`.
The cache facade in `skills_hub.py` uses a one-hour TTL. Kirin intentionally
retains its existing six-hour catalog TTL and admits only cursor-exhausted
snapshots; Hermes also treats its page-cap result as non-partial. This is a
reviewed design comparison with commit
`dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734`, not a claim of identical storage or
freshness policy.

`CachedClawHubCatalog` has private fields and checked construction/deserialization.
It rejects partial catalogs and timestamps outside SQLite's nonnegative signed
integer range. The optional `ClawHubCatalogCache` adapter persists metadata;
`SqliteClawHubCache::try_new` checks database identity, version and exact schema.
The adapter uses a separate database, endpoint-scoped versioned digest keys,
atomic timestamp/payload upserts, at most 64 rows and 64 MiB of serialized
payloads, and oldest-observation eviction. Concurrent writes use last-committer
semantics; no monotonic freshness ordering between writers is promised.
Ancestor path aliases are resolved before SQLite `NOFOLLOW` opening, while a
terminal symlink is rejected. The parent directory remains host-trusted.

The source rejects stale or future observations, preserves the original age
when populating memory, and treats malformed rows or adapter failures as misses.
Only exhausted walks are saved. Optional cache reads and writes share the
source's deadline and cancellation. An already-started SQLite blocking worker
may finish a metadata transaction after its awaiting future is dropped.
`search-clawhub` and `catalog-clawhub` accept `--catalog-cache PATH`; invalid
database setup is an explicit command error. Per-query caches, hub configuration
wiring, persistent enriched snapshots and executable-bundle caches are not added.

Adversarial review found that taking the memory timestamp after a slow persistent
write extended its TTL by the write latency. A public catalog regression first
failed with the stale `remote` snapshot instead of the new `next` snapshot; the
timestamp is now captured before persistence. Separate regressions cover
original-age expiry, future/stale/error fallback, partial-write exclusion,
deadline/cancellation, checked deserialization and endpoint isolation. Real
SQLite tests exercise reopen, corrupt rows and timestamp mismatches, schema
rejection, row and serialized-byte eviction, ancestor/final symlinks and
concurrent independent connections observing whole timestamp/catalog pairs.
The byte-bound regression includes JSON NUL escaping and verifies that an
oversized replacement leaves the previous snapshot intact.
A stateful property runs 48 shrinkable histories of
1–24 save/read/corrupt/reopen commands over four keys. An independent model
checks every key's slug and observation time after every command. Freshness is
tested separately through the HTTP source with virtual time. A CLI subprocess
test reuses one prepopulated database across both discovery commands without
model credentials and asserts that the saved entry is returned. The source
integration test separately asserts zero HTTP requests on a warm cache.

Local verification passed all 1,989 tests reported by the standard summaries
and six additional stdio lifecycle cases, with no failures. One controlled
environment subprocess helper is intentionally ignored by the parent runner.
Workspace all-target Clippy with warnings denied also passed. The hash-pinned
Hermes comparison passed eight cache TTL/encoding cases, thirteen identifiers,
six acquisition cases and seven discovery cases. These are bounded comparisons,
not complete harness conformance or live model inference.

The preceding Linux CI run failed while linking a test binary with
`ld terminated with signal 7 [Bus error]`; formatting and Clippy had passed.
The root cause was not established. CI now limits parallel compilation to two
jobs, disables incremental compilation and debug information, and reports disk
and target sizes on failure to reduce resource pressure and improve diagnostics.
Actual Linux verification and live Gemma 4 31B / exact DeepSeek-V4-Flash-0731
model-driven MCP/skills execution remain separate acceptance work.

### Shared ClawHub cache in composed discovery (2026-10-29)

The `search-hub` configuration now accepts `clawhub_catalog_cache` alongside
`clawhub: true`. Existing boolean source settings remain compatible. This uses
the same checked HTTP/SQLite adapters and endpoint cache key as the standalone
discovery commands; freshness and completeness rules do not change.

The path is admitted through `try_new` and checked deserialization. Missing
filenames, control characters and paths over 4096 bytes are rejected before
cache I/O. A cache setting with ClawHub disabled also fails configuration
validation. Preparation performs no cache I/O. Composed discovery opens the
cache only when ClawHub is selected and there is no provider filter, because
ClawHub has no checked provider labels. An unusable selected cache fails setup;
the same path does not prevent a search explicitly selecting another source.
Setup shares the existing outer search deadline. As with standalone discovery,
an already-started SQLite blocking worker can finish after its awaiting future
is dropped.

Four new tests first failed against the unsupported configuration field, then
passed after wiring the adapter. They cover pre-I/O validation, reuse through
the config-file search entry point, filtered cache exclusion and selected cache
setup failure. The existing CLI subprocess regression now also runs `search-hub`
against the same saved catalog, checking its source and identifier separately.
CLI validation passed 332 distinct cases: 322 in the unchanged test targets
and all ten HTTP/registry CLI cases after correcting the new subprocess
assertion's identifier expectation. Workspace all-target Clippy passed with
warnings denied. The complete diff was reviewed again after the correction.
Per-query result caches and persistent enriched snapshots remain separate work.

### Owner-timeout test clock origin (2026-10-29)

Linux run `40719867234` reached the HTTP tests and exposed a test measurement
defect: the owner retry test measured the timeout from the server's first
observation, although the client starts its twenty-second timeout before
transport setup. The measured interval was 21.767 seconds instead of the asserted
22–23 seconds. This was not the earlier linker failure.

The regression now delays the first server observation by one virtual second.
With the old measurement it failed locally at 20.777 seconds. The test now
anchors the interval at the beginning of the enrichment operation, retaining
the 22–23-second assertion, two-request count and successful replacement owner.
No production timeout or retry policy changed. All 106 HTTP library tests,
including the injected-delay regression and stateful properties, passed locally
after the fix. Linux run `40723440952` subsequently passed formatting, workspace
all-target Clippy and the full workspace tests at commit `6534779`.

### Persistent ClawHub query results (2026-10-29)

Catalog and listing search results now have separate persistent query keys scoped
to endpoint, trimmed query, requested limit and a format version. Catalog-result
hits reuse finalized metadata; listing-result hits repeat finalization and can
observe current exact-match details. Multiword direct lookup still runs first.
An empty catalog-result hit skips the catalog walk and falls through to listing
search. The optional adapter's new methods default to misses/no-op writes so
existing catalog-only implementations remain compatible. Search snapshots use
Kirin's existing six-hour lifetime rather than the reference's one-hour lifetime;
cache errors remain best effort and reading never renews observation time.

`CachedClawHubSearch` requires checked construction and deserialization: timestamps
fit signed SQLite integers, at most 100 entries are admitted, and case-folded slug
identities are unique. SQLite schema two stores query rows separately from
complete catalogs while enforcing one combined 64-row / 64-MiB serialized budget.
The version-one migration checks the original schema before changing it and
publishes the new table/version atomically. Existing catalogs survive migration;
older binaries reject the upgraded file. Malformed rows and mismatched indexed
and payload timestamps are misses. Executable bundles and enrichment snapshots
remain outside this cache.

The first query-cache HTTP tests failed when reads/writes were ignored; the
SQLite tests then failed while search persistence was still absent. The minimized
PBT counterexample was one search save followed by observation; its regression
seed is retained. The independent 48-history model exercises mixed catalog/query
save, corruption, read and real close/reopen, checking all eight identities after
every command. Separate tests exercise migration rollback, mixed-table row and
serialized-byte eviction (including JSON escaping), malformed rows and concurrent
independent SQLite connections. HTTP tests cover exact-lookup precedence, cache
expiry/future rejection, endpoint/limit/kind key isolation, empty cached catalog
results and listing re-finalization.

Three shared query-cache histories now execute the hash-pinned Hermes adapter's
actual search implementation with controlled HTTP/cache boundaries. The same
fixture runs against Kirin and compares returned metadata and HTTP paths across
five searches, including a reopened source. This adds bounded discovery evidence;
it does not execute the reference's filesystem cache backend. The executable
regression seeds only a checked SQLite query row and launches both standalone
and composed search commands as fresh processes without model credentials.

Diff review found JSON restoration had moved outside the SQLite blocking worker
in this refactor. JSON serialization and checked deserialization now run within
the worker with database access, keeping large conversions off the async executor.
An already-started blocking worker can still finish after its awaiting future is
dropped, as documented for the optional cache. Persistent enriched snapshots,
broader harness comparisons and credentialed live model acceptance remain open.

### skills.sh bundle encoding and live acquisition follow-up (2026-10-29)

A read-only live acquisition repeated the previously failed scoped-tool case:
`kirin skills fetch-skills-sh --identifier skills-sh/apollographql/skills/rust-best-practices`.
The checked bundle retained GitHub origin
`apollographql/skills/skills/rust-best-practices`, revision
`ff4534868e089580c2e09563c20f86a410179628`, ten files and 103,288 raw bytes.
The actual `skills inspect` command reloaded it and produced package digest
`db603ce128eb635e2dbe0c4b5a365a4affbe52cdbcc06f57c6bc4ecb9c6bb208`.
The manifest includes `Bash(cargo:*)`, `Bash(rustc:*)`, `Bash(rustfmt:*)` and
`Bash(clippy:*)`. This closes that acquisition/reload smoke-test gap; it does not
prove tool-scope enforcement, instruction execution or live model compatibility.

Inspection of that output exposed a separate encoding omission:
`fetch-skills-sh` still pretty-printed byte arrays although other acquisition
commands used compact JSON. An accepted package containing a 1,000,000-byte
binary file could therefore exceed the 8,100,000-byte bundle reader limit.
A regression first reproduced the failed bounded reload with the command's real
output formatter. The fetch command now selects compact JSON, and an exhaustive
command match makes each newly added command choose an output format explicitly.
The regression restores the exact binary bytes, immutable revision and digest
through the checked bundle reader. Existing executable pack/inspect boundary
coverage exercises the shared output writer. This focused boundary test is not a
stateful or remote-network property.

The README's obsolete statement that catalog/query persistence was still pending
has also been corrected. Persistent enriched snapshots remain optional future
work; the pinned reference enrichment method itself does not persist them.

A second live fetch using the corrected executable emitted one compact JSON line
(368,804 bytes instead of 1,091,965 pretty-printed bytes). The actual `inspect`
command accepted it; origin, revision, digest, instructions and every file hash
matched the initial inspection exactly.

Validation: all 334 CLI package tests passed. The earlier focused run passed 63
tests, including the initially failing boundary regression and executable
pack/inspect coverage. Workspace/all-target Clippy with warnings denied and the
workspace formatting check passed. A fresh review of this increment found no
further actionable issue. The predecessor's Linux workspace CI exposed an
independent concurrent scoped-registration capacity failure; that failure remains
under investigation and is not counted as a passing workspace run.

### Atomic scope reservation publication follow-up (2026-10-29)

The predecessor's [Linux CI run](https://github.com/bokuweb/kirin/actions/runs/40730792592)
failed `concurrent_equal_appends_respect_capacity_and_exact_receipts`: only one
of two registrations was accepted despite both registry and owner capacity being
two. A successful publication inserted its record under the owner lock, but its
reservation remained pending until the ticket's later destructor. A concurrent
admission could count the same registration twice. Before-close hook publication
had the same gap.

Both paths now transfer the reservation to its published record or hook under
the same lock. Published tickets no longer release that reservation again;
unpublished tickets still join rollback and closing cleanup. No adapter callback
or provider destructor has moved under the owner lock.

The value race now covers 160 simultaneous-start rounds across five combinations
of registry and owner capacity, retaining exact receipt disposal and topology
revision checks. Another 96 rounds mix hooks and values competing for one owner,
then check accepted capacity, hook execution and disposal. These are concurrent
regressions, not exhaustive scheduling proofs. The existing independent stateful
properties also ran: 96 anonymous-value histories, 64 ownership histories and 64
effect histories, each with up to 80 operations.

Validation: all 166 runtime package tests passed, with no failures or ignored
tests. Workspace/all-target Clippy with warnings denied and workspace formatting
passed. A fresh review of the complete increment found no further actionable
issue. The Linux failure has been fixed locally; CI on the new commit still needs
to confirm it on Linux. The earlier 334-test CLI run predates this runtime fix
and is not represented as a full workspace run on the new commit.

### Adapter presentation preservation during pruning (2026-10-29)

Review of context pruning found that successful older read results with long text
were reconstructed as plain `ToolResult::text`, even when the result carried an
explicit model projection, host metadata or annotated text blocks. A concise
projection could disappear from the next model request, and metadata disappeared
from the newly committed checkpoint. Existing guards protected native values,
structured content and separate contexts, but did not cover these presentations.

Pruning now excludes results with `model_text` or `meta`, and text blocks with
fields other than `type` and `text`. Presence matters: an empty projection and
explicit null metadata remain intentional checked values. Plain older text can
still be shortened under the existing aggregate reclaim gate. This conservative
optimization does not change whole-history semantic compaction or the retention
of previous FileStore revisions.

Both a direct transform regression and an Engine/FileStore regression failed
before the fix. The direct test mixes seven protected presentation cases with a
prunable Unicode result, checking unchanged canonical content, process-local
identity, model projection, exact reclaimed character count, repeated pruning and
valid request/result pairing. The integration test seeds a real FileStore, resumes
through Engine, observes the next model request, and reopens the store to check
that protected presentation and shortened plain text were committed together.
These are focused regression cases, not upstream shared conformance or a new
stateful property. Broader context assembly and long-running comparison remain
open.

### Repeated context maintenance across disk reopen (2026-10-29)

The `context_history` integration property exercises the actual Engine and
FileStore over 32 generated command histories. Each history has a mandatory
three-command prefix and up to sixteen generated commands (nineteen total):
run one to four read or mutation calls, with successful or unavailable summary
generation, or close and reopen the store. The prefix forces ordinary-text
pruning, at least two semantic compactions, the failed-summary fallback and a
disk reopen, so a passing history cannot omit the context-maintenance paths.

The independent oracle tracks only the requested external dispatch trace and
the last written value. It predicts a read-back inspection after every mutation,
checks both after every command and scans model-visible and settled persisted
messages for complete request/result batches without using the production
validator. After each run, pending calls and verification obligations must be
empty, revisions must advance, and the immutable revision must match the head.
Reopening must preserve the entire last checkpoint and revision without another
dispatch. Summary requests must exclude the canonical-only payload supplied by
tools with an explicit model projection. A fixed session-goal marker must remain
visible to normal and summary model requests across both successful summaries
and the fallback path; this does not assess free-form summary quality.

The first run of the property passed; this increment adds mixed-history
validation rather than claiming a newly discovered production defect. It does
not compare an upstream context assembler, prove summary factual quality or
token/cache accounting, exercise cancellation during compaction, or establish
concurrent-writer conformance. Those acceptance areas remain open.

## Explicit context-overflow recovery (2026-10-29)

The pinned DeepSeek [compaction contract](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/docs/subsystems/compaction.md)
uses both pressure and context overflow as automatic triggers and requires
replacement progress before retrying a rejected request. Kirin now follows that
behavior with an explicit `ContextLengthExceeded` model error and a smaller
serialized model-facing history as its progress guard. This measures bytes, not
provider tokens or the upstream session generation.

Five local adapter tests cover HTTP JSON errors for Chat Completions and Messages
in both delivery modes, SSE error frames, unrelated statuses/messages, oversized
fixed/chunked bodies, malformed JSON, read deadlines and cancellation. Recognition
uses an exact Chat error code or the documented Messages error type and prompt
length prefix; generic HTTP 413 payload rejection does not authorize recovery.
Provider error text is not returned. Format references are the official
[OpenAI error guide](https://developers.openai.com/api/docs/guides/agents-api/errors)
and [Messages context-window guide](https://platform.claude.com/docs/en/build-with-claude/context-windows).
These are local protocol fixtures, not live model acceptance.

Nine engine/FileStore tests cover successful and unavailable summaries, disk
reopen and immutable revision agreement, no replay of a verified mutation,
unreducible prompts, repeated overflow, cancellation during summarization,
unrelated errors, failed checkpoint publication and exhausted model budgets.
They also reject a summary that is larger than the tool's explicit model
projection even when host-only evidence is huge. The retry observes the committed
summary, and failed/successful model steps remain paired in the durable journal.

Regression tests exposed two recovery edge cases during implementation: recovery
started after the model-turn budget was spent, and removing a skill catalog
appeared to shrink history even though the next turn republished it. Budget
admission now precedes recovery and forced compaction retains the latest catalog.
Both tests failed before those corrections. Smaller-history rejection leaves the
original checkpoint messages intact. Shared execution against an upstream
context assembler and live provider token/cache behavior remain unverified.

An additional independent 32-history property exercises the real Engine and
FileStore across recovery success, unavailable summaries, unrelated model errors,
cancellation during recovery and disk reopen. Each history has a five-command
prefix covering all outcomes and reopen, followed by one to eight shrinkable
commands (at most thirteen total). After every command, it checks exact mutation
and verification traces, retained goals, unique/settled tool-call pairs, published
revision progress, immutable-head agreement and reopen equality. Successful
recovery must make the captured model input smaller. The oracle predicts public
run outcomes and side effects without calling production transition or message
validation helpers. This extends mixed-history coverage; it did not reveal a new
production defect and does not prove concurrent-writer or live provider behavior.

### Bounded MCP HTTP POST bodies (2026-10-29)

Transport review found that ordinary JSON replies and non-success HTTP bodies
were buffered in full before the resource/result budget could reject them. A
2,000,001-byte JSON reply was accepted, and an unknown-length oversized body
remained pending until EOF. Both regression tests failed before the correction.
POST now applies an inclusive 2,000,000-byte bound before JSON parsing, rejecting
declared oversized bodies before reading and checking every received chunk.
Oversize errors contain no remote body and remain request-local; the POST is
never replayed. Existing notification, discovery and status semantics are kept
for admitted bodies; transport cancellation still interrupts body acquisition.

Five local raw-HTTP regressions cover JSON/RPC errors at the exact byte boundary,
oversized JSON/plain/missing-content-type errors, request/notification/discovery
messages, declared oversize without body bytes, chunked oversize before EOF and
cancellation while a body remains open. This is a defensive transport bound, not
new shared execution evidence against the pinned upstream SDK. SSE keeps its
separate per-event bound; DELETE behavior is outside this change.

### Shared context pairing cuts (2026-10-29)

Eight [shared histories](../crates/kirin-core/tests/fixtures/tool_pairing.json)
now run through the actual pinned DeepSeek compaction `tool-pairing.ts` functions.
The [reference executor](../scripts/check_tool_pairing_reference.mjs) checks the
source SHA-256 before evaluating it, supplies only the session surface/event lookup
boundary, and rejects runtime imports. Its 662 before/after cut observations cover
single and parallel batches, reversed result order, adjacent batches, text/summary
sections, pending calls, incremental appends, same-size generation rewrites, shorter
surfaces, removed membership and appending after a rewrite.

Kirin checks the same stored cut expectations after every appended message through
its public history validator, then checks every target from zero through two beyond
the original length through `compact_messages`, including repeated compaction. The
expected retained suffix starts at the first shared balanced cut satisfying the
requested bound; a pending batch remains unchanged under Kirin's stricter admission
rule. These comparisons succeeded without a production correction. They establish
the pairing boundary for these histories, not the upstream compaction cut policy,
full Session implementation, summary quality, provider overflow recovery, token/cache
accounting or persistent event-log conformance. The reference counts outstanding
calls; all shared identities are valid, so this does not compare ID correlation.
The existing Engine/FileStore PBT continues to cover persistence separately.

### Nested model configuration admission (2026-10-29)

Protocol selection previously buffered nested settings through ordinary JSON
values. This rejected duplicate top-level fields but silently kept the last
`thinking.type` or `thinking.budget_tokens`, allowing an invalid or contradictory
earlier setting to disappear before checked model construction. Configuration
buffering now rejects duplicate object keys recursively before selecting the
protocol; escaped spellings of the same decoded key are also duplicates.

The public configuration regressions first reproduced the overwrite, then check
legacy and explicit Chat Completions selection, Messages selection after the
nested value, identical duplicates and escaped keys. Positive cases preserve
null thinking, enabled/disabled modes, numeric budgets, beta arrays and stream
settings through serialization and `ConfiguredModel::try_new`. This changes
local configuration admission only; it adds no live-provider acceptance evidence.

### MCP notification events after responses (2026-10-29)

An unexpected JSON-RPC result or error on a notification GET previously ended
the SSE reader immediately. A later `notifications/tools/list_changed` in that
same stream was lost, leaving the published tool catalog stale. Both a raw HTTP
client regression and the public `McpTools` shared-server history failed before
the correction. Receiving a response now suppresses reconnect at EOF/disconnect
while allowing subsequent events in the current stream to reach the SDK.

Two additional shared histories send a result or an error, then a list-change
notification, then EOF on a resumed cursorless GET. Each runs with JSON and SSE
POST replies against Kirin and the actual pinned DeepSeek supervisor/SDK 2.2.0.
All four new comparisons pass, including exactly one catalog refresh, unchanged
GET cursor traces, a successful later tool call in the same session, and quiet
disposal. The full HTTP recovery reference run now covers 306 histories, with
26 standalone notification histories. The raw-client regression also checks
that EOF does not trigger another GET and transport cancellation ends the idle
stream. This establishes tolerance of these irregular result/error events; it
does not expand live-provider acceptance or cover all concurrent notification,
control-request, retry-preference or network-disconnect interleavings.

### Tool-result presentation depth admission (2026-10-29)

`ToolResult::try_new` and checked deserialization now enforce the existing
64-level JSON nesting limit on each content block and on structured content.
Native values and metadata already had this limit; the legacy presentation paths
could admit deeper JSON than a durable checkpoint could later deserialize.
The check happens before a validated result is created and uses bounded recursion
without allocating a traversal stack proportional to the payload's width.

Regression tests failed first for constructor and deserialization admission.
They now reject object/array nesting at depths 65, 128 and 256 through construction,
reject depth 65 through checked deserialization, and save/reopen real FileStore
checkpoints at the inclusive depth-64 boundary. Large text and structured text
above 2 MB remain accepted for existing output processing and spill behavior;
this correction adds a depth bound, not a new legacy presentation byte limit.
This covers result presentation payloads only, not every JSON-bearing domain type.

### Durable domain JSON depth admission (2026-10-29)

The same depth-64 admission guard now also covers tool-call arguments, verification
arguments and expected values, pending-verification arguments and results, input
and output schemas, and individual checkpoint/run-result extension values. These
checks run before serialization, recursive binding validation or schema compilation.
The bounded-depth walker is shared with result presentation admission; native
result values and metadata retain their existing depth and byte budgets.

Constructor and checked-deserialization regressions failed first for all nine
payload locations. They now reject object/array payloads at depths 65, 128 and 256
through constructors and depth 65 through deserialization. Depth 64 round-trips
through each domain type; a real FileStore checkpoint also reopens with boundary
tool arguments, verification arguments/expectations/results and extension values.
Recursive schema keywords and raw argument validation have explicit boundary tests.
Shallow legacy payloads above 2 MB remain accepted where they were previously
accepted, and tool-call arguments retain their existing 1,000,000-byte limit.

Verification reference expansion accounts for the insertion path: a depth-64 source
cannot be inserted one level below the binding root. A rejected expansion leaves
the mutation's verification obligation pending. An engine regression saves and
reopens this state, reports NoProgress and neither dispatches the oversized
read-back nor replays the already-executed mutation. Unused sources do not affect
literal binding results. This is an admission/persistence correction, not a claim
of broader upstream or live-model parity.

### Bounded native JSON admission memory (2026-10-29)

Native tool values, metadata and producer context blocks retain their depth-64
and encoded 2,000,000-byte limits. Their admission walker now visits children
without collecting every sibling into a heap stack. Traversal keeps the existing
lower-bound byte budget and stops on excessive depth or size before serialization;
the bounded serializer still checks the exact encoded size, including escapes.
Auxiliary traversal space depends on the bounded depth rather than array/object
width. This does not bound the memory used to construct an adapter's input value.

The public-constructor wide-array regression was added before the optimization.
In a single local macOS run of the same one-million-null array test, measured with
`/usr/bin/time -l`, maximum RSS changed from 51,101,696 to 35,094,528 bytes and peak
memory footprint from 49,578,416 to 33,587,656 bytes. These are local observations,
not portable performance thresholds. Functional boundary tests exercise strings,
arrays and escaped-key objects at 1,999,999, 2,000,000 and 2,000,001 encoded bytes
for both native values and metadata, through construction and deserialization.
A 96-case property test compares admission with independently counted depth and
serialized size across mixed containers, scalar values and escaped Unicode text,
and checks round trips for accepted values. This changes admission resource use,
not the legacy presentation byte policy or upstream/live-provider coverage.

### Unambiguous model response JSON (2026-10-29)

Chat Completions and Messages previously decoded response JSON and completed
tool arguments with last-key-wins object semantics. Duplicate argument keys
could silently replace an earlier value before checked ToolCall construction;
duplicate terminal reasons could replace a truncation reason with tool execution.
Public HTTP regressions reproduced acceptance of twelve ambiguous argument
cases across JSON/SSE and both protocols before the correction.

Both adapters now use a shared recursive JSON decoder that rejects duplicate
decoded object keys before inserting a second value. This applies to whole
HTTP response bodies, individual SSE events and completed argument strings,
including Messages initial tool input and assembled input_json_delta fragments.
Decoded escape aliases and identical repeated values are duplicates. Errors
contain neither rejected keys nor argument values. Existing transport size,
domain size and nesting guards remain in force; no unchecked domain instance
is introduced. Public decoders receiving an already-built JSON Value cannot
recover duplicates that an external caller has already discarded.

Actual loopback HTTP tests cover twelve duplicate argument cases, four conflicting
terminal-reason cases and initial Messages stream input. Positive cases preserve
nested objects, repeated keys in separate objects, Unicode, escaped strings,
integer extremes and distinct Unicode spellings. Depth 64 is accepted and depth
65 rejected across all four routes. Character-fragmented streaming arguments
cross the real adapters. Truncated argument strings still produce
MaxTokens without calls; nonstreaming Messages input belongs to the outer JSON
and must itself be unambiguous. Two 128-case properties exercise public Chat
decoding against standard JSON meaning for unique values and reject generated
nested duplicate keys with escaped aliases. This is stricter local admission,
not evidence of new upstream parity or live Gemma/DeepSeek compatibility.

Validation: all 80 model-adapter tests passed, including the eight new regression
and property tests. Workspace all-target Clippy passed with warnings denied;
formatting and diff checks passed. The workspace test suite is delegated to CI;
the local run above covers the complete changed adapter package.

### Allocation-bounded argument and replay admission (2026-10-29)

ToolCall construction formerly serialized the complete argument object into a
temporary Vec before checking its one-million-byte limit. Rejected oversized
input therefore caused another allocation proportional to its encoded size.
The checked constructor now counts actual JSON bytes through a bounded writer,
shared with native tool-result and context admission. It does not allocate an
encoded copy. Argument shape, depth 64 and the inclusive 1,000,000-byte limit
remain unchanged, including escaped control characters and multibyte text.
Validated deserialization uses the same check; rejected data never produces a
ToolCall instance. This does not bound the caller's original Value allocation.

Tests were added before the correction to pin existing admission behavior.
Forty-five boundary combinations cover 999,999, 1,000,000 and 1,000,001 bytes,
plain/escaped/Unicode text, nested arrays and escaped object keys, through both
construction and deserialization. A 96-case property compares admission with
ordinary JSON encoding, including generated nested payloads and padding around
the byte limit, and round-trips accepted calls. A separate 32-MiB string case
exercises rejection through the public constructor. Running that exact test
before and after the correction with macOS /usr/bin/time -l changed maximum RSS
from 103,858,176 to 70,238,208 bytes and peak memory footprint from 102,269,408 to
68,698,568 bytes. These local measurements include input construction and are
not portable performance thresholds or claims about CPU-time improvements.

AssistantReplay admission uses the same bounded writer for its complete
4,000,000-byte envelope, including format, model, block tags, signatures and
embedded checked calls. It formerly built a complete temporary encoded copy
before rejecting oversized data. The existing nonempty/block-count/identity
checks are unchanged. Sixty boundary combinations cover 3,999,999, 4,000,000
and 4,000,001 bytes across text, reasoning text, signatures and redacted data,
with the same escaped and Unicode units as the argument tests. A 48-case
property combines those blocks with an embedded call and padding near the byte
limit, compares constructor and deserializer admission to ordinary JSON size,
and checks accepted serialized round-trips. These tests and a public 32-MiB
rejection case passed against the old implementation before changing admission.

The first local default-parallel workspace test attempt hit the existing
ten-second child-process deadline in
`executable_discovers_ranked_defaults_from_a_nested_worktree_cwd`. Its isolated
rerun passed in 2.69 seconds. Local workspace verification therefore uses
`RUST_TEST_THREADS=2`; application limits and the test deadline are unchanged.

For the replay rejection case, rebuilding the same core-only test configuration
and running the same exact test with macOS /usr/bin/time -l changed maximum RSS
from 69,877,760 to 36,372,480 bytes and peak memory footprint from 68,567,496 to
34,963,888 bytes. The same local-measurement limitations apply.

Workspace verification with the two-thread setting completed with 2,072 passed,
zero failed and one ignored subprocess helper; its controlled child-process
invocation is exercised by its parent test. The SDK regression was reproduced
before correcting fixture admission; its package then passed all 12 tests, and
passed again in the complete workspace run. The pinned actual Python reference
runner also passed all 38 schema projections and ten upstream prompts, including
CPython 3.12 parse/compile checks; the two inadmissible Rust ToolSpecs remain
rejected.

Workspace all-target Clippy passed with warnings denied. The final admission
diff was reviewed for inclusive limits, escaped wire size, checked restoration
and compatibility with existing native tool-result/context checks. No additional
actionable issue was found in this increment; broader open parity and live-model
verification items remain as recorded above.

### Borrowed tool-result presentation and bounded dispatch checks (2026-10-29)

ToolResult::model_content formerly cloned its complete checked data, including
separate host contexts, before removing contexts and serializing the model
projection. It now serializes a private borrowed view of the same checked
fields. Explicit model_text still returns its literal projection; native null,
metadata and all other existing wire fields retain their previous meaning.
Model projection still omits the turn-conclusion signal and separate contexts.
No unchecked domain constructor or new dependency is introduced.

Engine dispatch formerly cloned the complete result and allocated an encoded
Vec only to test the presentation budget. It now streams the borrowed view
through the shared bounded JSON writer. The budget still counts every serialized
presentation field, including model_text and the conclusion flag, and excludes
separate contexts. Accepted results retain their process identity. Rejected
results move their checked contexts into the existing size-error result; they
cannot conclude the turn. This avoids the intermediate deep copies and encoded
budget buffer, while the caller's input and returned model string still allocate.

Three tests were added and passed before changing production code. A 128-case
property compares model projection with the complete legacy DTO wire contract
across optional fields, errors, conclusions, native null and arbitrary Unicode,
and checks that the original data and identity survive. A public Engine test
covers 45 combinations at 8,191, 8,192 and 8,193 encoded bytes, using ASCII,
escaped control characters and multibyte text with normal, explicit-model and
concluding results. It verifies admission, retained identity, rejection and
exactly-once separate context commitment even when the context alone exceeds
the presentation budget. A third test projects a public 32-MiB result.

For that exact large-result test, macOS /usr/bin/time -l reported maximum RSS
of 105,152,512 bytes before and 105,005,056 bytes after, and peak memory footprint
of 102,564,368 and 102,547,960 bytes respectively. These process-wide measurements
do not establish a meaningful RSS reduction; no portable memory or CPU speedup
is claimed. They include input construction and the returned model string.

The initial focused run passed all 32 tests across contracts, tool conclusions,
separate contexts, presentation and native result budgets. The complete core and
model package run then passed 264 tests across 55 suites, including both model wire
formats, context-overflow recovery, disk-reopen histories and compile-fail
construction checks, with no failures or ignored tests. It used the same
two-thread local setting recorded above. Open reference parity and live-model
verification items remain unchanged.

Workspace all-target Clippy passed with warnings denied after simplifying a
test-only optional-null expression; all three presentation tests passed again.
Formatting and diff checks passed. The final complete diff, including the new
test file, was reviewed for wire parity, byte boundaries, immutable identity,
context ownership and checked construction. No additional actionable issue was
found in this increment.

### Streaming model-history size measurement (2026-10-29)

The forced context-overflow progress check formerly cloned the entire message
history, including host-only tool evidence, before replacing tool results with
their model projections. It also buffered the complete encoded history just to
measure its length. A private engine module now serializes borrowed messages to
a checked byte counter, constructing one checked projected tool result at a
time. It reuses the existing Message serializer and retains every other field,
including assistant replay, reasoning, catalogs and separately committed tool
contexts. The count remains an exact encoded-byte progress guard, not a provider
token estimate. No unchecked domain constructor or public API is added.

Three tests passed before the production change and after it. They compare
against ordinary complete JSON encoding over 1,024 fixed combinations and a
128-case property covering all six message variants, optional tool fields,
Unicode, escapes, assistant replay and reasoning. The property also checks that
the input wire data and tool-result identities remain unchanged. A separate
test retains 32 MiB of host evidence while counting its short model projection.

For that exact test, macOS /usr/bin/time -l measured maximum RSS of 69,943,296
bytes before and 36,454,400 bytes after; peak memory footprint was 68,551,112
and 34,996,656 bytes respectively. This is one local process-wide experiment,
not a portable memory bound or a CPU benchmark. Input construction and each
returned tool projection still allocate.

Public recovery, disk-reopen history and presentation regressions passed all
14 tests, including the existing mixed-failure recovery and history-maintenance
properties, with no failures or ignored tests. Together with the three new
unit tests, 17 relevant tests passed with the two-thread setting above. These
checks exercise actual recovery and persistence; they add no live-model or
upstream-conformance evidence.

Workspace all-target Clippy passed with warnings denied. Formatting and diff
checks passed. The final complete diff, including new private modules and tests,
was reviewed for exact Message serialization, checked size arithmetic, immutable
input and unchanged forced-recovery behavior. No additional actionable issue was
found in this increment.

### Selective atomic read-result pruning (2026-10-29)

Read-result pruning formerly cloned the entire message history even when every
result was protected or no useful savings could be committed. It now borrows the
history while collecting only checked shortened-result candidates, and replaces
those results together after reaching the existing minimum-reclaim threshold.
The four most recent messages, mutations, errors, adapter presentations, native
values, metadata, rich/annotated content, separate contexts and conclusions retain
the same exclusion rules. A failed savings threshold leaves original data and
process identities unchanged. Text joining, Unicode character limits, the omission
marker and the reported reclaimed character count retain their existing meaning.

A 96-case command-sequence property exercises appending checked call/result
batches, pruning with changing checked budgets and restoring through JSON, over
sequences of up to 39 commands. Its independent model stores only text blocks and
the input admission category. After every command it checks text, message validity
and count; each pruning call also checks exact savings, unchanged wire data and
retained identities outside the replacement set. Ordinary eligible reads receive
higher generator weight, while nine protected categories and mutation results
remain reachable. This is a sequential public-API property with a serialization
round trip, not a concurrent-writer or disk-durability proof.

A fixed test checks minimum-reclaim minus one, exact equality and plus one with
multibyte text, including no partial update below the threshold. Another test
retains a protected 32-MiB result when pruning cannot change anything. The initial
property failed because its new fixture omitted the required context source kind;
the fixture was corrected and its saved seed replayed successfully before the
production change. All three new tests passed on both implementations.

For the exact protected-result test, macOS /usr/bin/time -l measured maximum RSS
of 70,254,592 bytes before and 36,651,008 bytes after; peak memory footprint was
68,551,112 and 34,980,272 bytes. This local process-wide measurement establishes
no portable bound or CPU claim. Eligible results still allocate joined text and
checked replacement data.

The new tests plus existing contract and separate-context suites passed all
20 tests with no failures or ignored tests using the two-thread setting above.
Broader harness parity and live Gemma/DeepSeek inference remain open.

The complete core test run passed 190 tests across 36 suites with no failures
or ignored tests, using two test threads. The public function-pointer signature
is retained and checked explicitly by the threshold-boundary test.

Workspace all-target Clippy passed with warnings denied. Formatting and diff
checks passed. A fresh complete-diff review checked exclusion rules, atomic
thresholds, checked replacements, retained identities and public API compatibility;
no additional actionable finding remains in this increment.

### Shared model and summary history projections (2026-10-29)

Summary preparation formerly cloned the complete history, then discarded host-only
tool evidence and assistant reasoning/replay. The private history projection
module now writes one projected message at a time to either the encoded-size
counter or the summary JSON buffer. Model-size accounting retains native replay
and reasoning; summary preparation omits both while retaining assistant text and
calls. Both modes preserve ordinary Message serialization and checked tool-result
presentation. Other message variants are borrowed. At this increment, summary JSON was still
fully buffered before character truncation. The bounded-prefix follow-up below
removes that complete encoding buffer; semantic assistant fields and projected
tool content still allocate, so neither increment establishes zero allocation.

Before optimizing, the unchanged summary algorithm was extracted and the three
history projection tests were expanded to cover both projections. They passed on
that baseline and again after the change. The fixed comparison covers empty
history and 1,024 combinations of escaped/multibyte text and result/replay flags.
The 128-case property compares complete output against separately materialized
ordinary Message projections, and checks original history wire data and retained
tool identities after both operations. Its generated histories include all six
message variants, checked tool contexts, catalogs, reasoning and signed/opaque
replay. This is a serialization property, not an independent state-machine or
live-provider conformance claim. Existing Engine coverage separately exercises
summary preparation and checks that private payload, reasoning, signature and
opaque replay data do not enter summary requests.

The same isolated 32-MiB host-evidence test passed before and after the change.
macOS /usr/bin/time -l measured maximum RSS of 69,992,448 bytes before and
36,470,784 bytes after; peak memory footprint was 68,551,112 and 34,963,888 bytes.
The fixture moves its payload into checked data without an initial payload clone.
These process-wide local measurements establish no portable memory or CPU bound.
Broader upstream harness parity and live Gemma/DeepSeek acceptance remain open.

The complete core test run passed 190 tests across 36 suites, with no failures
or ignored tests, using two threads and the configured Node runtime. This includes
the Engine summary privacy test, mixed-failure/disk-reopen recovery properties,
separate-context retention, pruning and checked construction/deserialization.

Workspace all-target Clippy passed with warnings denied; formatting and diff
checks passed. A fresh complete-diff review checked both projection modes, exact
Message encoding, private replay exclusion, checked UTF-8 conversion and unchanged
recovery/commit behavior. No additional actionable finding remains in this increment.


### Bounded summary JSON prefix (2026-10-29)

Summary preparation now retains only the configured number of JSON characters,
instead of buffering the complete encoding and then truncating it. The private
writer counts UTF-8 leading bytes and keeps continuation bytes across write
boundaries, including when the last retained character spans several writes.
The result remains exactly the ordinary summary JSON followed by character
truncation, including truncation inside JSON escapes. Serialization continues
after the prefix fills, preserving error propagation from later messages.
Model-size accounting, public APIs, checked domain construction, original history
and summary privacy rules are unchanged.

The character-limit parameter was first introduced with the original full-buffer
implementation. The expanded five history tests passed on that baseline before
optimizing. A new large-history fixture initially expected the wrong Message tag
(`kind` instead of the established `role`); its expectation was corrected and the
baseline rerun passed before the production optimization. Fixed coverage checks
every character limit through a complete escaped/multibyte history, empty history
at limits zero/one/two, and an unlimited limit. The existing 128-case history
serialization property now also compares random limits against materialized
ordinary JSON followed by `chars().take(limit)`, while retaining input-wire and
tool-identity checks. A separate 128-case writer property splits arbitrary Unicode
text into byte chunks and checks the same character-prefix oracle. Fixed writer
coverage includes empty writes, one-byte writes and all chunk sizes for text with
one-, two-, three- and four-byte characters. These are serialization properties,
not state-machine or live-provider conformance proofs.

The same isolated test retains 128 characters from a 14-MiB semantic context and
checks that the original context is intact. macOS /usr/bin/time -l measured maximum
RSS of 32,210,944 bytes before and 17,612,800 bytes after; peak memory footprint
was 30,818,736 and 16,073,112 bytes. These are local process-wide measurements,
not portable bounds or CPU claims. The encoded prefix buffer grows with the
character limit rather than the complete history; semantic assistant projections
and tool model-content preparation can still allocate, and serialization still
visits the complete history. Broader upstream parity and live Gemma/DeepSeek
acceptance remain open.


The complete core test run passed 194 tests across 36 suites, with no failures
or ignored tests, using two threads and the configured Node runtime. This includes
the new prefix properties, Engine summary privacy, context-overflow and disk-reopen
recovery, skills publication and checked construction/deserialization.


Review found that `write_all(&[])` need not call the underlying writer, so the
fixed test was strengthened to call `write(&[])` directly before and between
chunks, including after saturation. Production code was unchanged after the
complete core run. All seven projection tests passed again after this test-only
change, with no failures or ignored tests.


After that test-only change, workspace all-target Clippy passed with warnings
denied. Formatting and diff checks also passed. Review covers UTF-8 boundaries,
continued serialization, privacy projections, unchanged public APIs and retained
history; live-model acceptance remains unverified.


### Copy only the retained compaction suffix (2026-10-29)

Engine compaction now builds its candidate from the summary and retained suffix,
instead of cloning the entire checkpoint history before discarding its prefix.
The public in-place function and internal candidate builder share the existing
validated batch-boundary selection. Pending or invalid histories remain unchanged;
a non-shrinking forced candidate is still rejected before checkpoint replacement.
Catalog restoration, persistence, public signatures and summary text are unchanged.
The no-op candidate path still clones its input, and validation still scans it.

The candidate helper was first wired with the previous clone-then-compact behavior.
Four new tests passed on that baseline before optimizing. A 96-case stateful
property mixes singleton appends, complete batches of one to three tool calls,
compaction and JSON restore, with up to 39 commands. Its independent reference
model retains whole groups that fit the suffix capacity; it stores observable
roles, text and call IDs rather than production Message objects or boundary
indices. Every operation checks observations and history validity. Compaction
also checks the borrowed source wire and result identities, equivalence with the
public in-place API, and retained result identities. Fixed tests cover zero,
one, batch-interior boundaries, history length, usize::MAX and pending batches.
This is sequential compaction/serialization coverage, not a disk durability proof.

The same isolated 32-MiB discarded-context test passed before and after the
optimization. macOS /usr/bin/time -l measured maximum RSS of 70,139,904 bytes
before and 36,503,552 after; peak memory footprint was 68,567,496 and 34,963,888
bytes. These are local process-wide measurements, not portable memory bounds.
All eleven core unit tests passed after optimizing. Engine-level disk reopen,
overflow recovery and summary privacy are exercised by the broader core suite.
Broader harness parity and live Gemma/DeepSeek acceptance remain open.


The complete core run passed 198 tests across 36 suites, with zero failures or
ignored tests. This includes Engine summary privacy, context maintenance and
overflow recovery across FileStore reopen, catalog restoration, skills and checked
construction/deserialization. Production code and tests were unchanged after this
run. The new property supplements those integration tests; it does not establish
live-provider compatibility or complete upstream harness parity.


### Proactive compaction under token pressure

Previously, reported input usage at the context threshold could trigger a summary
while a short history remained below the fixed retention target. The candidate
then kept the original messages, but usage was reset and compaction was counted.
Token-triggered compaction now chooses a target from the actual history length,
using the same projected-size reduction guard as overflow recovery. The current
skill catalog is restored before comparison because it would be republished on
the next request. Rejected candidates retain history and reported usage; a lone
prompt is protected. Count-triggered maintenance below the token threshold keeps
its existing behavior. Eligible result pruning may already provide the reduction.

Engine regressions cover usage immediately below, at and above the inclusive
threshold, oversized summaries, catalog restoration on both rejection and success,
and a resumed single prompt. They compare the persisted checkpoint with the next
model request and reopen FileStore after completion, validating stored history and
checking that the tool executes once. Three initial regressions failed against the
previous implementation before the fix. Projected JSON bytes are a reduction
measure, not a provider tokenizer or a guarantee that the next request fits.
Broader harness parity and live-provider acceptance remain open.

The complete core run passed 203 tests across 37 suites, with no failures or
ignored tests, after the final production and test edits. This includes the five
new Engine regressions, existing history/recovery properties across disk reopen,
skill lifecycle tests and compile-fail construction invariants. This increment
adds deterministic boundary scenarios; it does not add a new property model.


### Bounded, lazy fallback summaries

Failed summarization now builds only the requested Unicode-character prefix of
its fallback instead of formatting the entire original request first. The first
User or Context selection, prefix, suffix and truncation text are unchanged. The
Engine builds this fallback only when the summarizer fails, times out, returns no
text or proposes tools. Successful summaries skip fallback construction; cancellation
still wins before history replacement. The helper is private and borrows checkpoint
history without changing it.

Four tests passed with the legacy format-then-truncate helper before optimization.
They cover every boundary around multibyte text, empty input, missing User/Context,
an empty first match, later requests, usize::MAX, an immutable source history and
128 randomized Unicode-prefix comparisons with the legacy construction. All
fifteen core unit tests passed after optimization. The same isolated 32-MiB input /
128-character fallback test measured maximum RSS of 70,074,368 bytes before and
36,470,784 after, and peak memory footprint of 68,583,880 and 34,980,272 bytes with
macOS /usr/bin/time -l. These are process-wide local observations, not portable
memory bounds. Engine overflow fixtures additionally exercise failed, empty and
tool-proposing summaries with exact fallback text, mutation/read-back ordering,
no execution of summary-proposed tools and FileStore reopen. The complete core
run passed 207 tests across 37 suites, with no failures or ignored tests. Broader
harness parity and live-provider acceptance remain open.


### Unambiguous context-recovery error bodies

HTTP 400 error bodies now use the same recursive unique-key JSON admission as
successful model responses and SSE frames. Previously, last-key-wins decoding
could classify an ambiguous error as context overflow and authorize history
compaction. The existing 64-KiB body bound, deadline, cancellation and generic
status-only fallback remain unchanged; provider error text is never returned.

A test-first HTTP regression reproduced 36 ambiguous-body acceptances across
Chat Completions / Messages, streaming configuration on / off, and fixed /
byte-fragmented bodies. It covers duplicate root errors, conflicting and identical
control values, escaped duplicate keys and nested unrelated metadata. All are
now rejected as generic status errors. Four valid escaped-key / byte-fragmented
counterexamples retain typed overflow, including multibyte text and repeated keys
in separate objects. The seven focused overflow tests and all 82 model-adapter tests
across 20 suites pass without failures or ignored tests. This improves error
admission; broader shared overflow-recovery and live-provider acceptance remain
open.


### Consistent Messages streaming terminal reasons

The first non-null Messages `stop_reason` now fixes the completion outcome.
A later conflicting reason fails admission before its usage update is observed.
This prevents a `max_tokens` result from becoming an executable tool turn and
prevents a completed tool turn from being reclassified as truncated output.
Identical reason retransmissions and later null/absent-reason usage updates
remain supported.

Test-first HTTP coverage reproduced all 12 ordered conflicting reason pairs,
with whole-body and one-byte body chunks (24 cases). An engine regression also
reproduced `max_tokens` followed by `tool_use` reaching local handoff. After the
fix, both orderings fail without local pending work, tool dispatch or retries;
reopening the file store and inspecting every saved revision confirms that the
tentative text, calls and replay never enter durable assistant history. Eight
positive HTTP cases retain all four supported outcomes, including tool arguments,
safe truncated text and cumulative token usage. This is a local protocol
regression, not live-provider or complete shared-streaming acceptance. All 85
model-adapter tests across 21 suites pass without failures or ignored tests.


### Messages fragment accumulation without repeated full copies

Messages text, thinking and opaque signature deltas now append to the existing
string allocation. Previously each fragment copied the full accumulated field;
many fragments therefore incurred quadratic copying. Signature absence and an
explicit empty signature remain distinct, and final publication still waits for
`message_stop` and checked response construction.

A 128-case property interleaves arbitrary Unicode fragments across thinking and
text blocks with nonconsecutive wire indices and byte transport partitions. It
checks text/reasoning observations after every fragment and settled replay after
completion. Nine deterministic signature cases cover absent, empty and initial
values, empty deltas, combining characters and controls. A long-output regression
checks 7,200 deltas with 768,000 appended bytes per field. In one local debug-build
comparison, its decode phase took about 390 ms before and 218 ms after; these are
diagnostic observations, not a timing assertion or live-provider benchmark. All
88 model-adapter tests across 21 suites pass without failures or ignored tests.
Broader shared-streaming and live-provider acceptance remain open.

### Checked message instances

`Message` now follows the same validated-instance boundary as requests, responses
and checkpoints. `MessageData` holds untrusted variant fields; construction and
JSON decoding produce a read-only `Message` only after local validation. This
rejects inconsistent assistant replay, duplicate or excessive assistant calls,
invalid tool-result identities and unknown message fields before history admission.
The Rust construction/pattern API changes; valid persisted JSON shapes are stable.
Aggregate history ordering and tool-result pairing checks remain in place.

Constructor/decoder regressions cover replay edits, pending batches, the 128-call
boundary and existing wire shapes. A Unicode property checks tool identities
against an independent byte-length/control-character oracle, checks matching
constructor/decoder admission for calls and results, and settles accepted calls
into valid histories. Review caught and fixed a call/result admission mismatch:
control characters must be rejected at call admission, before dispatch can reach
result settlement. Compile-fail examples ensure unchecked construction and direct
mutation remain unavailable. Broader reference parity and live-provider acceptance
remain open.

### History admission without rescanning settled calls

Checkpoint admission now obtains its unresolved calls from the same ordered scan
that checks history pairing. It retains references to checked calls and IDs,
instead of cloning every historical call and searching the full history again for
each result. Pending calls still require exact key, ID, tool name and argument
agreement; their comparison uses the DTO's structural equality without encoding
temporary JSON values. Local message/replay invariants remain enforced at checked
construction and decoding, so aggregate scans do not repeat replay projection.

An independent 128-case command property runs up to 96 operations per history:
user/context/assistant appends, out-of-order results, pending replacement/removal,
JSON reload and interrupted-tool repair. Each step checks admission and exact
errors, pending arguments/states, rejection preservation, settled-history status
and a checked JSON round trip. This exercises the constructor/serialization
boundary; it is not a concurrent persistence or live-provider test. Deterministic
cases cover a 128-call batch with mismatched keys/IDs/names/nested arguments and
an 8,192-call settled prefix with a partially pending tail. One local debug-build
diagnostic measured the latter's admission at about 513 ms before and 8.7 ms after
the scan change; this is an observation, not a timing assertion. Broader reference
parity and live-provider acceptance remain open.
