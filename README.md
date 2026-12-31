# Kirin

A document-independent Rust agent harness. Models, tools, persistence and skills
are adapters. The core is independent of document formats, organizations and
deployment environments.

Kirin runs a bounded tool loop with durable checkpoints, scoped approvals, mutation
read-back, cancellation, resumable local tools, task plans and context compaction.
It consumes MCP tools over stdio or Streamable HTTP and exposes the agent itself as
an MCP stdio server. Agent Skills load progressively from `SKILL.md` packages.

Rust hosts construct messages with `Message::try_new(MessageData::User { text })`
(or another `MessageData` variant) and inspect variants through `message.as_ref()`.
`MessageData` is an untrusted DTO; `Message` exposes read-only data and validates
both construction and JSON decoding. Assistant replay must agree with text,
reasoning and calls; each assistant has at most 128 calls with unique IDs. Tool
call and result IDs must be nonempty, at most 256 UTF-8 bytes and contain no
control characters. Unknown message fields are rejected. Existing valid JSON
message shapes are unchanged. History ordering, cross-message IDs and tool-result pairing
remain checked by `ModelRequest` and `Checkpoint` admission. To edit a message,
use `to_data()` or `into_data()` and pass the result through `Message::try_new`.

Configured MCP servers also expose `list_mcp_resources`,
`list_mcp_resource_templates` and `read_mcp_resource`. Each requires an explicit
`server`; reading requires a `uri`. Omit `cursor` to collect list pages or pass a
returned `nextCursor` unchanged to fetch one page. Resources load only on request.
Binary payloads stay in canonical results; model prompts receive descriptions.
All three resource operations expose their raw JSON as `ToolResult.value`, so
Python program bindings can consume it directly. Resource results no longer use
the legacy `structured_content` field (`structuredContent` in JSON); `data()` and
model projections are unchanged.
Canonical values also enforce the core's maximum JSON depth of 64.
Lists and reads bypass result caches. Adapter limits are 64 pages, 2048 list items
and 2 MB per result; the host's tool-result budget can impose a lower limit.
HTTP POST JSON responses and error bodies have an inclusive 2,000,000-byte wire
limit enforced while reading, including unknown-length bodies. Oversized bodies
fail the request without replaying its POST; SSE retains its per-event limit.
Server instructions are literal, labeled guidance subordinate to host policy,
limited to 32,768 UTF-8 bytes including attribution per server and 190 KB combined.
Connected server bodies use `### MCP server: NAME`, a blank line and the literal
text. Trailing ECMAScript whitespace is removed before admission; leading and
internal whitespace is preserved. This trims trailing BOM but retains NEL.
Missing or entirely trimmed text contributes no body. Oversized bodies are
rejected before tool discovery, and published bodies retain their validated type.
The MCP prompt contribution uses the reference heading, UTF-16 server-name/body
order and blank-line section separators; template-like text remains literal.
Seven shared lifecycle histories compare 190 exact rendered MCP snapshots against
the actual pinned reference runtime. Other sections of the full agent prompt have
separate comparison coverage described in [the parity ledger](docs/parity.md).
The complete guidance, including the escaped server-name list, is limited to
200,000 bytes and validated before publishing an attachment.

Rust hosts can use `ScopedMcpResources::try_new(capacity)` to register resource
providers globally or under a validated `McpResourceScope` path. Bind a caller's
`ScopedMcpResourceView` as its `Toolbox`. With default prefix ancestry, a child
inherits its ancestors and can shadow a server name; siblings cannot see one
another. Keep each returned
registration handle alive: disposal or drop removes that exact provider and
restores an ancestor when present. The last visible removal withdraws all three
resource tools. Guidance lists only visible server names; model arguments cannot
change the bound scope. `McpTools` and `ReloadableMcpTools` implement the provider
trait, and host adapters can implement `McpResourceProvider` directly.
Registration changes advance the toolbox cache epoch, including changes to a
shadowed provider. Accepted requests retain their selected provider after removal,
replacement or registry close; provider errors propagate without ancestor retries.
Scopes admit at most 32 literal components of 128 UTF-8 bytes each, and registry
capacity is 1 through 256. Scopes inherit path prefixes by default. A host can
call `bind_parent(scope, parent)` once and retain the returned
`McpResourceParentBinding` to change that scope's parent later. Existing views
and descendants follow the new ancestry; cycles are rejected atomically and
same-parent rebinding preserves the epoch. Dropping the binding does not undo
its link or reopen binding authority. At most 256 parent links are retained,
independently of provider capacity. The host must honor the blank-session
contract: do not resume a session carrying old-parent context under a new
parent. These library APIs do not expose scope selection or parent changes to
model arguments or CLI configuration.

Hosts that compose MCP resources and skills together can construct one checked
`kirin_core::ScopeTopology::try_new(binding_capacity)` and pass clones to
`ScopedMcpResources::try_with_topology(capacity, topology)` and
`SkillLayers::try_with_topology(cache_max_entries, topology)`. Equal literal
paths then identify the same scope. Bind its parent once through either adapter
or the host topology; existing views in both adapters follow later changes.
Binding authority and the configured link limit are shared. Provider registrations
retain their original owner: moving a caller never moves or disposes providers,
and disposing a skill does not remove that owner's MCP resources.

All mutations in a shared topology advance one publication epoch. This
conservatively invalidates skills selections and cached catalogs even when the
change only affects MCP resources, and advances MCP toolbox epochs for skills
changes. A refresh cannot publish an old ancestry after a concurrent parent
change. An already accepted MCP request still completes with its selected
provider. Closing one MCP registry retains ancestry needed by other adapters.
The default `try_new` constructors keep independent topologies. Shared ancestry
does not enforce the host's blank-session precondition or provide automatic
session lifecycle management.

The complete transport configuration is validated before launching any subprocess
or contacting a server: invalid identities, duplicate namespaces, excessive server
counts, invalid process arguments/environment bindings and invalid HTTP settings
reject startup before transport I/O. Bearer values are captured from the named
environment variable during this admission step.

MCP tool discovery fetches a fresh, bounded set of pages before publishing it.
`McpTools::connect` processes tool-list change notifications automatically;
`refresh(server)` also supports explicit refresh, including clients supplied through
`attach`. Attached clients retain their caller-owned notification handler.
A failed fetch, invalid schema, name collision or broken verification dependency
preserves the complete previous generation. A server without the tools capability
connects with an empty tool set. Remote tools still require explicit host policies.
Configured connections recover automatically with bounded exponential backoff:
500 ms initially, a 30 s ceiling and 10 attempts per outage. Brief connections keep
the same attempt budget; 30 s of stable uptime resets it. The last complete catalog
and guidance remain visible while down, but requests fail. A fresh handshake and
complete discovery atomically replace the tools, route and guidance. Recovery never
replays a request, including a mutation whose outcome is uncertain. Exhaustion
withdraws the server's tools and guidance until a new hub is created.

`McpTools::connect_with_policy` accepts a validated `ReconnectPolicy::try_new`
policy; `connect` uses the defaults. `connect_with_reconnect_policies` accepts
namespace-specific overrides, with defaults for unspecified servers. Unknown
namespaces reject the entire configuration before transport I/O.
The CLI accepts the same overrides in the optional root `mcp_reconnect` object:

```json
{
  "mcp_reconnect": {
    "local": {"enabled": false},
    "remote": {
      "initial_delay_ms": 1000,
      "max_delay_ms": 60000,
      "max_attempts": 5
    }
  }
}
```

Each key must exactly match a configured MCP server's `name`. Omitted policy
fields retain their defaults. Delays and attempt counts must be positive;
initial delay cannot exceed the ceiling, which is at most 2,147,483,647 ms.
These bounds also apply when recovery is disabled.
Disabling recovery preserves failing tools.
Closing cancels backoff, initialization and discovery, and waits for transport
cleanup. Unconfirmed cleanup stops recovery rather than overlapping transports.
Clients supplied through `attach` have no transport factory and do not reconnect.
Initial startup defaults to `required`: handshake or discovery failure rejects
startup. `McpConfiguration::try_with_startup(connections, reconnect, startup)`
admits namespace-specific `McpStartup` modes before I/O. `optional` awaits its
first attempt, tolerates failure and then uses the bounded recovery policy.
`background` returns without awaiting the first attempt. Pending or initially
failed servers expose no tools, resources or guidance until their first complete
valid discovery, including every allowlisted tool. Disabling recovery still
permits the first attempt. Failed transport cleanup stops further attempts.

The CLI accepts the same modes in `mcp_startup`; omitted namespaces remain required:

```json
{
  "mcp_startup": {
    "local": "required",
    "remote": "optional",
    "slow": "background"
  }
}
```

Names must match configured servers. Optional first attempts retain the normal
initialization/discovery deadlines; choose `background` to avoid awaiting them.
HTTP status errors, invalid replies and unresumable response stream endings fail
the individual request while retaining the current connection, tools and guidance.
SSE responses with event IDs resume using GET and `Last-Event-ID`; the original
tool POST is never replayed. Resumption allows at most two consecutive GET
failures, honors the latest server retry delay shared within that transport
(including zero; otherwise 1 second, then 1.5 seconds), and stops on HTTP 405.
The preference survives completed responses and resets on a fresh connection.
POST response and GET streams accept repeated `id`/`event` fields (the last
value wins), ignore unknown fields and invalid `retry` values, and apply valid
retry directives as soon as their line ends. Only blocks containing `data` dispatch an event.
The incremental decoder handles split UTF-8 and CR/LF boundaries under a raw
event budget; exceeding it stops that stream without starting another GET.
An omitted response session header retains the
request session. A response ending before any event ID fails without resuming.
A successful GET starts a new cursor scope: if that stream ends without a new
event ID, the next GET omits `Last-Event-ID`. IDs on ignored event types still
advance the cursor. Completed responses stop resumption. A POST HTTP 404 fails
that request while retaining the current session, catalog and guidance; it does
not start recovery or replay the uncertain call. This applies regardless of the
response body and whether recovery is enabled.
Recovery does not replay tool calls. Exhausted or disabled initial recovery needs
an explicit full reload or an effective entry change to start again.

Request deadlines default to 60 seconds. Set `mcp_request_timeout_ms` by exact
server namespace to override tools and resource operations:

```json
{
  "mcp_request_timeout_ms": {
    "local": 5000,
    "remote": 120000
  }
}
```

Values must be integer milliseconds from 1 through 2,147,483,647. Unknown server
names reject configuration before any transport opens. A resource list's deadline
covers all pages together. Initialization, discovery and reconnect delays keep
their separate bounds. Timeout cancels the request and does not replay it.
Library callers use `McpRequestTimeout::try_new`,
`McpConfiguration::try_with_timeouts` or `McpTools::attach_with_timeout`.
With `--watch-mcp`, a deadline change reconnects only the changed server; accepted
calls retain their original connection and deadline. Explicit and omitted default
deadlines are equivalent.

Lifecycle negotiation defaults to `auto`, matching the reference harness. Choose
`legacy` to skip discovery or require `modern` per server with `mcp_protocols`:

```json
{
  "mcp_protocols": {"local": "auto", "remote": "modern"}
}
```

`modern` requires MCP 2026-07-28 discovery and sends self-contained request
metadata. Stdio `auto` and `modern` probe a disposable sibling process, discard
its stderr and confirm its cleanup before starting the actual session. Modern
discovery is retained for the session without a second discovery request. In
`auto`, a closed or timed-out probe, a legacy RPC error, malformed discovery or
a discovery result without a mutually supported modern version selects legacy
initialization on the new process. An explicit unsupported-version error offering
only incompatible modern revisions fails; a mutual revision permits one
corrective discovery. `modern` never falls back to legacy. Cancellation or
unconfirmed sibling cleanup never permits a session to start. Each discovery
request, over either stdio or HTTP, has a 60-second bound; a corrective request gets
a fresh deadline. Legacy initialization has its own 60-second bound, with separate
cleanup bounds.
HTTP `auto` keeps the same transport after a legacy RPC error, a malformed discovery
result or a result without a mutually supported modern version. Unsupported-version
errors follow the same corrective/rejection rules as stdio. HTTP discovery timeouts,
connection failures, invalid JSON, authentication failures and HTTP 5xx errors fail
without attempting legacy initialization. Other HTTP 4xx responses permit fallback;
structured RPC errors in their bodies retain their negotiation meaning. `modern`
never falls back. Probe request IDs cannot overlap subsequent session request IDs.
Unknown namespaces and unsupported mode names reject admission.
Library callers apply `McpConfiguration::try_with_protocols` to an admitted
configuration. `--watch-mcp` reconnects only entries whose admitted mode changed;
explicit `auto` and the omitted default are equivalent. Changing an existing
configuration to explicit `legacy` reconnects that entry without a discovery probe.

Hosts can explicitly replace the complete configuration while sharing a
`ReloadableMcpTools` as an `Arc<dyn Toolbox>` with the engine:

```rust
use std::{collections::BTreeMap, sync::Arc};
use kirin_core::{Result, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, ReloadableMcpTools};
use tokio_util::sync::CancellationToken;

async fn configure(initial: Vec<Connection>, replacement: Vec<Connection>) -> Result<()> {
    let configuration = McpConfiguration::try_new(initial, BTreeMap::new())?;
    let tools = Arc::new(ReloadableMcpTools::connect(
        configuration, CancellationToken::new(),
    ).await?);
    let _engine_tools: Arc<dyn Toolbox> = tools.clone();
    // Supply _engine_tools to your host's engine/runtime.
    let configuration = McpConfiguration::try_new(replacement, BTreeMap::new())?;
    let revision = tools.reload(configuration, CancellationToken::new()).await?;
    assert_eq!(revision, 1);
    tools.close()?;
    Ok(())
}
```

`McpConfiguration::try_new` admits the whole set before transport I/O, including
namespace-specific recovery overrides in its second argument. Its fields are
private; bearer environment values are captured at admission. Construct a new
configuration to pick up changed credentials.
`reload` opens a complete replacement set, including unchanged entries, while
the current set remains usable. All required initial handshakes and discovery
must succeed before publication; optional/background entries use their startup
modes. Failure, cancellation or dropping a pending reload preserves the current
configuration and revision. Concurrent reloads serialize; successful
publication increments the revision, including an identical or empty replacement.
Each toolbox operation retains its selected hub until completion, so in-flight
tool and resource requests finish on their original connections. Subsequent calls
use the replacement. The published revision also scopes engine read caches, even
when the tool definitions are unchanged. Retired hubs begin transport teardown
when their final operation releases them. `close()` permanently stops new operations
and reloads; it allows accepted calls to finish and does not await transport teardown.
`shutdown().await` additionally joins current, retired and partially initialized
connections, including their supervisors and SDK transport close operations.
Accepted requests retain their selected provider until completion. Cancelling a
shutdown waiter leaves cleanup owned; concurrent or repeated callers can join it
again. Failed or executor-interrupted cleanup records a stable `Error::Integrity`.
Keep the original Tokio executor alive until shutdown finishes.
Use `reload_changed(configuration, cancel)` for atomic per-server differential
updates. Entries with identical admitted transports, captured credentials,
allowlists, recovery/startup policies, request deadlines and protocol modes keep
their connections and supervisors.
Only added or changed entries perform initialization/discovery. Removal retires the
old entry after its generation's operations finish. An identical set, including
reordered entries or explicit default recovery/startup settings, preserves the revision
and cache epoch. Failed or cancelled preparation preserves the complete prior set.
An unchanged unavailable entry keeps its existing recovery state; use `reload`
to explicitly replace it. Both update methods share the same publication queue.
Cross-server mutation verification is validated against the composed catalog.
A list-change notification that would break those references preserves the last
valid composed view. The CLI uses differential updates through `--watch-mcp`,
described below.

The engine refreshes tools and literal adapter guidance before each model step and
invalidates read caches when the catalog changes. MCP dispatch compares the complete
canonical definition, including schemas and policy, while selecting its route.
A changed or removed definition returns `TOOL_DEFINITION_CHANGED` without sending
the request; the model must request a new call. Dynamic `Toolbox` implementations
must override `execute_checked` to provide the same atomic selection guarantee.
They must also advance `Toolbox::cache_epoch` when the configured data source changes
without a definition change; epochs must never be reused during the adapter lifetime.

The [comparison ledger](docs/parity.md) records implemented behavior and remaining
work against the reference harnesses. Complete feature parity is not yet verified.

## Run

Rust 1.97 or later is required. The offline workflow needs no API key or MCP service:

```sh
cargo run --locked -p kirin-cli -- demo --state-dir .kirin/demo
```

The demo creates a plan, suspends for approval, writes an in-memory counter, reads
it back without a cache, completes the plan and returns `Verified value: 42` with a
structured UI extension. All checkpoints are written to disk. Only this synthetic
demo approves its own mutation; normal runs return the intent for a caller to approve.

Install the executable and configure a model endpoint:

```sh
cargo install --locked --path crates/kirin-cli
kirin run --config examples/config.json --input examples/invocation.json
```

Edit `model.endpoint` and `model.model` for your gateway. If authentication is needed,
add `"api_key_env": "MODEL_API_KEY"` and set that environment variable. The adapter
supports text and function tools through Chat Completions by default
(`model.protocol: "chat_completions"`). Set `model.stream` to
`true` for SSE responses; `stream_idle_timeout_ms` defaults to 300000 and accepts
1 through 3600000 milliseconds. Each wait for headers or the next body chunk has
this timeout, while the engine's run deadline still bounds the whole request.
Paths are relative to the process working directory.

Model compatibility depends on the serving API, not the model name. Gemma 4 31B
and DeepSeek-V4-Flash-0731 have not been verified with live inference in Kirin.
An OpenAI-compatible server must expose `/chat/completions`, translate native
tool syntax into `tool_calls` and return any reasoning as `reasoning_content`.
Kirin does not parse native Gemma control tokens or load model weights. Gemma's
[prompt and thought-history rules](https://ai.google.dev/gemma/docs/core/prompt-formatting-gemma4)
must be handled by the serving integration. The adapter's JSON/SSE, tool-call and
reasoning-replay tests use local HTTP fixtures; they establish wire behavior,
not model-specific inference quality or end-to-end compatibility.

Chat Completions accepts `tool_calls: null` as no calls. SSE also accepts
nullable role and function metadata while accumulating a call; the completed
call still requires a valid ID, name and JSON object arguments. Explicit
`stop`/`tool_calls` finish reasons must agree with the completed calls. A
`length` finish discards every call. Non-null legacy `function_call` responses
are rejected because this adapter uses the modern `tools` protocol.

Both model protocols reject duplicate JSON object keys in response bodies,
SSE events and completed tool arguments, including nested and escaped spellings
of the same key. Ambiguous control fields or arguments cannot become an
executable response. Truncated argument strings remain tentative and are discarded.

Use the complete Chat Completions URL in `model.endpoint`, for example
`https://api.deepseek.com/chat/completions` for the official DeepSeek API or
`http://127.0.0.1:8000/v1/chat/completions` for a local compatible server.
As of 2026-10-28, DeepSeek's [API documentation](https://api-docs.deepseek.com/quick_start/agent_integrations/)
states that retired V4 Flash model aliases route to V4.1 Flash. Testing that API
does not establish compatibility with the exact 0731 checkpoint; use a serving
endpoint pinned to that checkpoint when that distinction matters.

For DeepSeek thinking mode, optional `model.thinking` accepts
`{"type":"enabled"}` or `{"type":"disabled"}` and `model.reasoning_effort` accepts
`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` or `ultra`. Explicit
`"none"` is sent as configured; omitted or null effort leaves the field absent.
`thinking` is also omitted unless configured. Support and effort mapping depend
on the endpoint. Textual `reasoning_content` is validated separately from answer text, saved with each
assistant message and replayed verbatim on subsequent requests, including after
tool suspension and host restart. This follows DeepSeek's
[thinking/tool replay contract](https://api-docs.deepseek.com/guides/thinking_mode/).
Older assistant messages without reasoning retain their existing serialized form.
Compaction excludes reasoning from the summary prompt; retained assistant/tool
pairs keep their original reasoning. Final output contains answer text only.

Older read-result pruning only shortens plain text without an explicit
`model_text`, result `meta` or extra text-block fields such as annotations.
Those adapter-authored presentations remain intact in retained history, including
an explicitly empty projection or null metadata. Whole-history compaction can
still replace older messages with a summary; FileStore retains prior revisions.

When the input token limit is reached or a provider rejects an oversized
request, Kirin first looks for repeated plain-text reads served from the
current run's cache. For example, if two calls read the same large record,
Kirin can replace the earlier result with a short notice and keep the latest
copy in full. Both call IDs stay in history. This uses `prune_threshold` and
`prune_min_reclaim` and leaves the cache available under the usual freshness
and permission checks. Independent reads with identical text are ineligible
for this step.

Before an ordinary model request, Kirin summarizes only the part of history
it will replace. User messages after the last assistant response stay verbatim
and in order, along with any following catalog updates. This also applies when
a session resumes or the model rejects an oversized request. If only unanswered
input remains, Kirin stops overflow recovery without asking the summarizer to
rewrite the request.

History compaction keeps tool calls, their results and any attached notices
together. When only the message count triggers compaction, Kirin normally
targets half of `history_messages`. It can keep the latest successful read
batch beyond that target if the summary, batch, unanswered follow-ups and
catalog updates still leave room for another call and result. For example,
when a session resumes with a request for just the total, the model can use
the saved figures and any attached caveats. Older read-result pruning still
applies. Token pressure or an oversized request can move the whole batch
into the summary.

If the projected history exceeds `tool_result_chars`, the summarizer can
receive the beginning and the most recent messages with an explicit gap.
For example, a long earlier search can be omitted so a corrected request and
its follow-up read fit together. Tool calls, results and attached contexts stay
together when selecting these excerpts. If two large results hide the latest
user correction, Kirin can include it between two gap markers, shortening
the trailing excerpt if necessary. If the opening brief takes more than
half the budget but the latest correction is still visible, Kirin can
keep everything through that correction and skip older material after
it to fit a recent read.

When those groups cannot fit and a prefix would cut off the latest request,
Kirin can send the opening request or prior context and the latest
correction, with gaps for omitted history. If the user sends “Domestic
records only” followed by “Just the total”, Kirin prioritizes the latest
message and includes consecutive earlier updates that fit in full, in
their original order. If space remains after those corrections, Kirin
includes the newest complete tool batches that follow them. A verified
total can therefore stay with its tool call and attached notices even
when the original brief is long. For long requests and corrections,
labeled excerpts preserve both ends, including final qualifications. Even
without a follow-up, if the opening request or a prior summary alone
exceeds the budget, Kirin keeps both ends and includes recent complete
tool batches that fit. The limit includes JSON escaping. If even the
excerpts cannot fit, Kirin uses the bounded prefix.

These choices draw on [Pi's tool call boundaries](https://github.com/earendil-works/pi/blob/d5c6ac060b2949b62a0ff274da7e27fb10ed0cbb/packages/coding-agent/src/core/compaction/compaction.ts#L469-L481)
and [Codex's priority for recent user messages](https://github.com/openai/codex/blob/cfbdbdcc4a6308425c91e70d30fca332f1bdd530/codex-rs/core/src/compact.rs#L785-L839).

If the summarizer fails, reaches its output token limit, requests tools or
leaves only whitespace within `summary_chars`, Kirin discards that response.
The local fallback reuses prior context without nesting summary headers or
making another model request. After work begins, it preserves both ends of
an oversized request or prior summary when space permits. For example,
if a saved summary ends with “domestic only” and the user adds “totals
only”, the fallback can retain both constraints. Recent user updates use
at most half of `summary_chars`, prioritizing both ends of the latest one. The fallback
keeps the beginning of the original context first so successive corrections
cannot consume the entire budget. Keep critical authorization and
verification requirements in host policy. A summary can still omit details.

An explicit model context-window rejection triggers bounded history recovery.
Chat Completions recognizes `context_length_exceeded`; Messages recognizes
`invalid_request_error` with a `prompt is too long` message. Both HTTP 400
responses and SSE error events are supported. Other errors retain their normal
failure behavior. HTTP error-body inspection is capped at 64 KiB and two seconds
(or the configured idle timeout, if shorter), and error text is never exposed.
Recovery retries only after a smaller serialized model-facing history has been
saved. If a generated summary would leave a rejected input as large or larger,
Kirin checks the local fallback against the same size limit before giving up.
Proactive compaction keeps the history in this case. Recovery preserves
complete tool batches and the latest skill catalog and never replays completed tools.
Host-only tool evidence does not count toward these savings. This byte-size
check establishes progress, not exact provider token usage. Cancellation wins;
unreducible input stops, and exhausted execution budgets prevent recovery work.

For the Messages protocol, use [messages-config.json](examples/messages-config.json)
and set `model.protocol` to `"messages"`. `endpoint` is the complete Messages URL;
Kirin does not append a path. Both model protocols reject blank, control-containing
or over-256-byte model identifiers at construction. Configured API keys must be
nonblank and valid for their authentication header; invalid credentials fail
`try_new` with a redacted configuration error before any request.
Optional `auth` selects `api_key` (the default, `x-api-key`) or `bearer` (`Authorization`); `api_key_env` names the credential
variable. Requests include `anthropic-version: 2023-06-01`; optional `beta` lists
header tokens. `thinking` accepts `{"type":"enabled"}`, optionally with
`budget_tokens`, `{"type":"disabled"}` or `{"type":"adaptive"}`. Optional `effort`
accepts `low`, `medium`, `high` or `max`. Explicit thinking budgets must be at
least 1024 and smaller than the request's output budget. Availability depends on
the configured model; Kirin does not infer capabilities from model names.

Messages JSON and SSE preserve ordered text, tool calls, signed thinking and
opaque redacted-thinking blocks in validated assistant replay. Checkpoints retain
the original blocks across tool suspension and process restart; answer output
contains text only, and summary prompts exclude private replay. On a different
model or protocol, the request retains semantic text, reasoning and tool calls,
but omits model-bound signatures and opaque redacted thinking. Messages preserves
the original block order when replay is available; Chat Completions uses its
text/reasoning/tool fields. Durable metadata stays intact, so returning to the
original Messages model restores its exact replay. Invalid semantic projections
still fail validation. Rich content and provider-specific system updates remain
outside this adapter. Unsupported content, including nonempty
citation metadata, is rejected rather than lost during replay.
See the [comparison ledger](docs/parity.md).

Rust hosts receive validated reasoning, text, tool-argument and usage observations through
`Model::complete_streaming` / `ModelObserver`, or the engine's `EventSink`.
Engine events group each attempt by `(revision, model_turns, model_attempt)`:
`model_attempt_started`, zero or more `model_delta` events, then
`model_attempt_completed`, `model_attempt_failed` or `model_attempt_cancelled`.
When a model request or a read times out, Kirin signals its cancellation
token before dropping the request. This includes summaries, tool-free partial
answers and verification reads. Adapters should stop background work on that
signal. Each retry gets a fresh token. Verification still runs independently
of user cancellation, and a timeout leaves the verification pending.
Model and read retries share the run's work deadline. If the retry delay
ends at or after that deadline, Kirin leaves the reserved time for a
tool-free partial answer. A read that uses the last tool call skips the
delay and keeps its failure message. Only retries that start count toward
`progress.retries`.

During an admitted turn, an ordinary tool catalog refresh can also be
interrupted by cancellation. If the work deadline expires during that
refresh, the reserved time remains available for a tool-free partial
answer, subject to host review. A refresh needed to settle pending work
or verify a write still waits for current tool definitions.

Kirin checks cancellation and the work deadline again after saving the
dispatch checkpoint. If either stops the run before `tool_started`, the
pending tool gets `TOOL_NOT_STARTED` and consumes no call or mutation
budget. A write already in flight may still finish and be verified within
the overall deadline.

Observers should enqueue events without blocking. Reasoning, text and tool
deltas are tentative previews; discard a failed/cancelled attempt's previews
when retrying. Executable tool calls settle only after a validated complete
response, a successful finish reason and `[DONE]` (Chat Completions) or
`message_stop` (Messages). By default, explicit output limits save partial text/reasoning
after the terminal marker and return `model_output_limit` without dispatching tools.
Rust hosts can opt into [one read-only recovery](#recovering-from-output-limits-and-missing-answers).
By default, a reasoning-only completion saves the assistant once and returns an empty
answer without another model request, subject to pending task/verification guards
and any [host completion gate](#host-completion-gates).
Reasoning stays separate from answer text; a completely empty response remains
retryable or subject to the no-progress bound.
Usage reports can arrive before completion, including
on failed attempts. Missing usage remains unknown; an explicit zero is preserved.
Existing `Model`
implementations remain compatible through a default method that emits no deltas.
The HTTP host additionally exposes live SSE through `/invocations/stream`, and
Rust hosts can use `Runtime::try_stream` or `Runtime::invoke_with_events`. MCP
clients can request coalesced progress as described below. CLI users can select
JSON Lines with `run --stream`. Rich content and other provider replay formats
remain open.
Other provider protocols can implement the `Model` trait.

For live CLI output:

```sh
kirin run --config examples/config.json --input examples/invocation.json --stream
```

Stdout contains compact JSON Lines, flushed after every record. Records use the
same tagged representation as `InvocationStreamItem`: `{"type":"event","event":...}`
followed by one `{"type":"result","result":...}` or
`{"type":"error","code":"event_lagged"}` (also `cancelled` or `runtime_error`).
Set `model.stream: true` for live model fragments; models without streaming still
produce lifecycle events and a final result. Attempt previews remain tentative.
The ordinary command without `--stream` keeps its single, pretty-printed result.
The flag also works with direct `--session` / `--skill-command` invocations.

For a committed headless projection, use `--json` instead:

```sh
kirin run --config examples/config.json --input examples/invocation.json --json
```

For a one-shot text task with a fresh session, use `task`:

```sh
kirin task --config examples/config.json --json 'Investigate the failure'
printf 'Continue the investigation\n' | kirin task --config examples/config.json --json -
kirin task --config examples/config.json --json --session-id session-UUID 'Continue'
```

The positional task is literal text; omitted text or `-` reads UTF-8 stdin verbatim.
Empty/blank or over-1,000,000-byte input is rejected. Omitted `--session-id` creates
a fresh random UUID identity. An explicit ID must exactly match an existing task
session in this host's principal/tenant scope. Resume requires the same resolved
process working directory and system-instruction profile. The versioned profile is
SHA-256 of the JSON tuple `["kirin-task-v1", host.system]`; model settings, credentials
and live MCP/skill catalogs are outside that identity. No ID or path is trimmed.
The full-run lease protects identity checks and execution. Unknown IDs, live
owners, cwd/profile mismatches and legacy sessions without a binding fail before
skill preprocessing, model/tool execution or checkpoint writes. A bound session
also rejects ordinary `run` invocations lacking this admission context.
Legacy unbound `run` sessions retain their existing behavior. The task command
uses the configured MCP/skill adapters and supports `--watch-mcp`/`--watch-skills`.

Task JSON uses the same committed projection below, with the opening `session`
record deferred until durable admission succeeds. Admission rejection produces
only one redacted error. Without `--json`, `task` prints the final answer and a
newline; use JSON when the generated identity is needed for resume. Rust hosts
can call `Runtime::invoke_task` or `Runtime::invoke_task_json` with `TaskData`.
Hosts supply a resolved UTF-8 cwd; the portable core treats it as an opaque identity.

Inspect a saved checkpoint without starting a runtime or loading configuration:

```sh
kirin session show --state-dir .kirin/state --principal local --tenant workspace \
  --session-id session-UUID
kirin session show --state-dir .kirin/state --principal local --tenant workspace \
  --session-id session-UUID --revision 1 > checkpoint.json
kirin session list --state-dir .kirin/state --principal local --tenant workspace \
  --limit 20
kirin session list --state-dir .kirin/state --principal local --tenant workspace \
  --cwd /absolute/project --min-turn 1 --order session-id --after session-UUID
```

Use the same state directory, principal and tenant as the host that saved the
session. `session show` outputs one JSON object with `scope` and a validated `checkpoint`.
Omitting `--revision` selects one atomically published head; a positive revision
selects that immutable checkpoint. Reads work while a run owns the session and
include only committed state. Unfinished calls retain their original state;
reading never repairs them, acquires a run lease, creates lock files or changes
directory permissions. A missing root is never created. Missing sessions/revisions,
corruption and limit failures exit nonzero before writing stdout.

The read limit is 64,000,000 physical bytes per revision envelope. Override it with
`--max-snapshot-bytes` (1 through 1,000,000,000); the observed current head is also
validated when selecting an older revision. Rust hosts can use the portable
`SessionReader` trait with `FileStoreReader::try_new` / `try_with_limit` and validated
`SessionQuery` / `SessionSnapshot` values. These are scoped trusted-host reads;
filesystem permissions control local access. A checkpoint export includes pending
calls, reasoning and canonical tool results. It is a snapshot of retained state;
complete event-log/attachment archives and branching remain separate work.

Page through saved revisions, including content retained before compaction:

```sh
kirin session history --state-dir .kirin/state --principal local --tenant workspace \
  --session-id session-UUID --from-revision 1 --limit 20
```

The JSON result contains `cut`, `from_revision`, ordered `snapshots` and nullable
`next_cursor`. The first page captures the committed head, capped by optional
`--through-revision`. Continue with `--cursor '<JSON>'`, keeping the original range
and limit. Later commits stay outside that cut, including after reader restarts.
A range starting after the captured head returns an empty page. A missing session,
missing committed revision, corrupt current head or changed boundary fails before
stdout. Reads require no runtime, provider credentials or writer lease.

Rust hosts use `SessionHistoryReader` with checked `SessionHistoryQuery`, cut,
cursor and page types. The page limit is 1 through 100 (default 20). Each revision
is bounded by `--max-snapshot-bytes`; the sum of physical revision envelopes returned
in one page also cannot exceed the smaller of that limit and 64,000,000 bytes.
Current-head and boundary validation require additional bounded reads. Use a smaller
page size if the aggregate exceeds this bound. Interior revisions use the existing
checked envelopes; the boundary cursor additionally pins its exact physical digest.
These are saved checkpoint revisions, with no invented event times or repairs;
complete semantic event logs and attachment archives remain separate work.

`session list` returns `sessions` (scope, revision, turn, nullable cwd and
`created_at_ms`), `order`, and the nullable `next_after` / `next_after_created_at_ms`
cursor. The default CLI order is `created-newest`: descending known Unix millisecond
creation time, ascending UTF-8 session ID for ties, followed by unknown creation
times. To continue, pass `next_after` as `--after` and its non-null timestamp as
`--after-created-at-ms`, keeping the same order and filters. When the timestamp is
null, omit that flag. `--order session-id` selects the previous ascending ID order
and requires only `--after`. Rust queries that omit `order` retain ID ordering.

Repeat `--session-id` or `--cwd` to match any listed value; different filter fields
are ANDed. `--unbound` includes sessions without a persisted cwd in the cwd filter.
Turn bounds and `--created-from-ms` / `--created-to-ms` are inclusive. Creation-time
bounds exclude sessions whose creation time is unknown. The page limit is 1 through
1000 (default 100). The Rust `SessionCatalog` trait accepts checked `SessionListQuery`
values; optional empty filter lists match nothing. `SessionSummary` and `SessionPage`
also validate before construction or deserialization.

`session search` ranks literal phrases in current durable checkpoint messages,
without provider credentials or runtime startup:

```sh
kirin session search --state-dir .kirin/state --principal local --tenant workspace \
  --text 'cache invalidation' --limit 20 --snippet-chars 240
kirin session search --state-dir .kirin/state --principal local --tenant workspace \
  --text 'cache invalidation' --kind user --kind assistant --cwd /absolute/project
```

Search uses SQLite FTS5 `unicode61`, with the entire normalized query escaped as
one literal phrase. Search operators are ordinary tokens. A session contributes
its strongest message: descending highlighted match count, shorter document, then
latest message index. Cross-session ties use ascending UTF-8 session ID. Checkpoints
have no per-event timestamps. Excerpts collapse ECMAScript whitespace and count
Unicode scalar values; `--snippet-chars` accepts 1..=2000 (default 240).

The JSON result contains `hits` (session summary, `message_index`, `kind`, `snippet`,
`match_count`, `document_chars`) and nullable `next_cursor`. Pass that whole cursor
object as `--cursor '<JSON>'`, preserving the phrase, filters, page size and excerpt
limit. Cursors work across process restarts; changed search conditions are rejected,
and changed durable heads in the principal/tenant return a conflict. Restart from
the first page after a conflict. Observations are per-session head cuts, not a global
transaction. Session ID/cwd/turn/creation filters match `session list`; `--kind`
accepts user, assistant, tool, context or skill-catalog, and can be repeated.

To enumerate every matching message in one exact session, use:

```sh
kirin session search-messages --state-dir .kirin/state --principal local --tenant workspace \
  --session-id example --text 'cache invalidation' --limit 20 --kind user
```

This returns `session`, ranked `hits` and nullable `next_cursor`. It uses the same
phrase, kind, excerpt and pagination rules, retaining all matching message indices.
Only that session's checked head is read: unrelated updates or corrupt sessions do
not affect the query. Continuation binds the exact scope and target head; changing
the target returns a conflict, including changes that leave its visible text equal.
These cursors cannot be reused with `session search`. A missing target is an error
with empty stdout; an existing target without matches returns an empty page.
Rust hosts use `SessionMessageSearch` and validated `SessionMessageSearchQuery` /
`SessionMessageSearchPage`; the adapter returns `None` for a missing scope. Legacy
checkpoints without embedded scope remain readable by exact identity.

Search indexes visible message text, assistant tool names/arguments, canonical
text tool-result blocks, context messages and rendered skill catalogs. It excludes
reasoning, provider replay metadata, opaque/binary tool payloads, structured result
fields and model-only tool projections. It searches retained current messages;
use `session history` to retrieve saved older revisions, including pre-compaction
content. History is not indexed by this search. There is no live-preferred event-log
projection or attachment search.

Rust hosts use `SessionSearch` with `FileStoreReader` and checked
`SessionSearchQuery`, cursor, hit and page types. The query's `sessions` supplies
catalog metadata filters and page size, with ID order and no catalog cursor. An
empty optional filter list matches nothing. By default, search creates an in-memory
disposable index. Search never takes a checkpoint writer lease or changes the state
directory. It applies the same checked head traversal and per-file bounds as listing,
plus limits of 250,000
indexed documents and 64,000,000 indexed text bytes. Exceeding a bound or encountering
corruption fails the whole request before stdout; there are no partial pages.

An optional derived SQLite cache reuses unchanged committed search documents. Set
`"session_search_cache": "./session-search.sqlite"` in the runtime JSON config to
use it for MCP searches. Its parent directory must already exist and the cache must
be outside `state_dir`. This setting is read at startup. The standalone `session`
subcommands keep their default in-memory behavior.

Rust hosts construct `kirin_search::PreparedSearchCache::try_new(path)`, then pass
clones of that handle to `FileStoreReader::try_with_prepared_search` and
`Runtime::try_with_prepared_search` before sharing or registering the runtime.
Construction validates the path without creating a file. The first search creates
the cache (mode `0600` on Unix). Searches sharing a handle serialize; independently
opened handles reject a concurrent writer. Running blocking jobs retain the cache
permit until their connection closes, including after caller cancellation.

The cache contains committed text from the last selected corpus and message kinds;
changing those selections can prune or rebuild entries. Live text stays in a
separate in-memory FTS table. Every search still reads and validates authoritative
checkpoint cuts, compares cached documents with their expected projection, and
binds cursors to source content. Cache updates and stale-entry removal commit
atomically after successful match traversal; errors before that point roll them back.
This avoids repeated FTS insertion, rather than avoiding authoritative reads.
Unrelated or corrupt cache files fail closed. To rebuild, close all users and
remove only the derived cache file. Bounds are 10,000 sessions, 250,000 documents,
64,000,000 text bytes and a 512,000,000-byte cache file.

Engine-created and durably prepared sessions capture creation time once before
their first checkpoint is committed,
including durable host preparation. Both stores reject changing/removing it, or
adding a guessed timestamp to already committed legacy data. Legacy creation times
remain unknown; file modification times are never used as creation times.

New engine checkpoints include a validated logical scope. Stores reject saving
it under another key, changing it, or removing it after binding. Legacy snapshots
without this identity remain readable by exact ID and become discoverable after
their next committed engine invocation. Listing skips legacy and unpublished
state; it never infers identity from a hashed directory. Each session has its own
committed head cut; the whole catalog and subsequent pages are not one transaction
and can reflect concurrent updates. Listing validates every encountered head,
including legacy and other scopes, before returning output. It fails without
partial stdout on corruption, per-file read limits or more than 10,000 root
entries. It reads no live host state and does not establish live-preferred corpus parity
or full upstream session-query parity.

`run --json` flushes an opening `session` record (`sessionId`, `cwd`), then `status`,
`thinking`, `text`, `tool_call` and `tool_result` records from immutable committed
checkpoints. Only newly appended messages appear; resumed history, pruning and
compaction replacements are not replayed. Reasoning precedes text and calls;
tool results concatenate canonical text blocks. Attempt previews never enter this
projection. Each normal settlement ends with one `{"type":"final","text":...}`.
Only `final_response` exits zero; cancelled, suspended and other unfinished tasks
exit nonzero even when they have a final record. Check `status.phase: "turn_end"`
and its `reason` to distinguish those outcomes. Messages `max_tokens` and
Chat Completions `length` produce `model_output_limit`: the final record contains
the retained partial text. If that text is empty or only whitespace, the
final record reports the output limit instead. The checkpoint preserves the
accepted text and reasoning, including native Messages signatures. Every tool
call is discarded, and a later invocation can continue from that saved history.
By default, no retry or finalizer request runs for this outcome.

Nonterminal strings and keys are capped at 8 KiB of UTF-8, container depth at 64,
and each complete line including its newline at 32 KiB. Truncation adds
`truncated: true`; oversized lines discard structured fields, then fall back to
`type` and `truncated`. The terminal final answer is lossless and exempt from those
caps. Checkpoint statuses use `phase: "checkpoint_committed"` and `revision`.
Core lifecycle statuses use `turn_start`, `step_start`, `step_end` and `turn_end`.
The positive `turn` counter is saved under the session lease; each invocation
resets its positive `step` counter. A step includes the model and tool-result
commits, with retries inside the same step. Finalization uses a separate step.
`step_end.usage` adds the final usage sample from each attempt, preferring a
successful response's explicit `usage`. Missing reports or required-counter
overflow omit the whole total. Optional `totalTokens`, `cacheReadTokens`,
`cacheWriteTokens` and `reasoningTokens` survive only when every attempt reports
that bucket and its sum fits `u64`. Required fields are `inputTokens` and
`outputTokens`; unknown buckets are never inferred. Existing model adapters with
only legacy budget counters continue to work, with unknown aggregate usage.
Summary/compaction model requests are outside these step usage records.
Chat Completions accepts nullable optional usage details as unknown. DeepSeek's
`prompt_cache_hit_tokens` maps to `cacheReadTokens`; supplied hit/miss counts
must agree with the prompt total and any nested `cached_tokens` alias.
`cacheWriteTokens` comes only from explicit `cache_write_tokens`, never cache
misses. Known cache read/write counts cannot exceed prompt tokens; known reasoning
counts cannot exceed completion tokens. A supplied `total_tokens` must equal the
checked prompt-plus-completion sum. These Chat Completions wire rules do not
infer unknown buckets or change other protocols' independent usage semantics.
Equivalent repeated SSE reports may use either cache-read spelling;
contradictory reports fail before publishing the conflicting usage sample.
The latest turn's checked `run_journal` is saved with checkpoint state. A step
start must commit before its model request; a successful result commits its step
and turn ends together. Durable adoption closes an interrupted journal before
setup, after repairing uncertain tool results. Missing step usage stays unknown;
the recovered turn ends with `interrupted`. Direct invocation retains that repair
in a separate revision before admitting the next turn. Repeated recovery is a
no-op, and old checkpoints without a journal remain readable. The journal retains
at most 10,001 steps (including finalization); older turns remain in immutable
checkpoint revisions. This is bounded latest-turn recovery, not a general event
log or an attachment/branch export API.
Returned adapter/store errors close any started step/turn before returning the
original error. Their end reason is `fatal_error`, or `cancelled` when cancellation
is observed. End statuses describe execution; only `checkpoint_committed`
acknowledges a saved revision. A failed answer save emits no final or uncommitted
answer. Rejections before admission emit no lifecycle statuses. End delivery is not
guaranteed on panic, dropped futures or process termination.
Old checkpoints default to turn zero and start at turn one on their next run.

`--json` and `--stream` are mutually exclusive. In JSON mode, invalid arguments,
configuration, input and runtime failures produce one bounded `error` record with
a fixed redacted `code`, no final record, and a nonzero exit. Diagnostics go to
stderr. An I/O failure may leave a partial line; the writer is not used again.
Delivery failure waits for durable run settlement before returning. Rust hosts can
use `Runtime::invoke_headless_json` and map its returned `Termination` to their
exit policy. Broader session lifecycle and shared executable conformance remain
comparison work in the [ledger](docs/parity.md).

For `--stream`, the following delivery rules apply.

Invalid requests fail before writing any record. Runtime error records contain
fixed codes; diagnostics go to stderr. Delivery uses the same 64-event / 1,048,576-byte
observer queue as Rust and HTTP. Overflow writes one `event_lagged` error and stops
delivery, with no subsequent result record. Broken pipes and overflow do not
cancel or replay the run: the CLI waits for its durable completion, then exits
nonzero. Inspect saved state before resuming. Ctrl-C explicitly cancels model work
while preserving the mutation/read-back owner; an ordinarily settled cancellation
returns a result with `termination: "cancelled"`. A blocked stdout can delay process
exit while the detached runtime continues. Rust hosts can use
`Runtime::invoke_json_lines(invocation, cancel, writer)` for the same behavior with
an asynchronous writer; caller-owned writer buffering is additional to the queue.

## Configuration and invocation

[examples/config.json](examples/config.json) is a minimal model-only configuration.
Identity and policy belong to the host configuration, while invocation JSON contains
only a session, optional user input, skill selection and resume data. A request cannot override the
host's principal, tenant, model, system instructions or execution budget.

```json
{"session":"research-1","prompt":"Investigate this issue using available evidence.","skills":["generic-research"]}
```

Use `skill_command` instead of `prompt` for an explicit `/name` invocation:

```json
{"session":"research-1","skill_command":"/generic-research Investigate this issue."}
```

The same command can run directly from the terminal:

```sh
kirin run --config examples/config.json --session research-1 \
  --skill-command '/generic-research Investigate this issue.'
```

CLI JSON, authenticated HTTP and the `kirin_run` MCP tool share this boundary.
`skill_command` selects up to five leading known skill commands with user invocation
permission, alongside any names in `skills`. Command names accept Unicode case aliases
and `_` for `-`: `/RESEARCH /write_notes Summarize this issue.` selects `research`
and `write-notes`. Resolution uses the refreshed catalog inside the engine, under
the run's existing deadline and cancellation boundary.

An unknown or forbidden first command is rejected. Unknown, forbidden or repeated
extra commands end the stack and leave the rest as the instruction. A repeat of the
first command can consume one extra slot, but each skill body is selected once.
Selection/deactivation conflicts and simultaneous `prompt` input are rejected before
session storage is accessed. The original command is stored verbatim as the user
message, including extra slash tokens, quotes, paths and shell expressions. A bare
`/name` is valid. Ordinary `prompt` values, including `/name` text, stay literal
unless `invoke_skill_gestures` is enabled.
`--skill-command` requires `--session` and conflicts with `--input`; approval and
local-tool resumes continue to use invocation JSON without a new prompt or command.
User arguments remain literal instruction text; they are not interpolated into skill bodies.

Library hosts can construct `kirin_core::SkillCommand::try_new` (also re-exported
from `kirin_skills`) and supply it through `RunInputData.skill_command`. Its private
fields admit only commands within 1,000,000 bytes with a valid command slug;
deserialization uses the same validation. `resolve` returns a read-only selection
and remaining instruction without loading bodies or running helpers. The engine
reuses the user-origin activation path to verify policy and package identity.

To recognize canonical skill names inside a direct prompt, opt in through the
same library, CLI JSON, HTTP or MCP input:

```json
{"session":"research-1","prompt":"Please use /generic-research for this issue.","invoke_skill_gestures":true}
```

Gestures match exact lowercase canonical names bounded by ECMAScript whitespace
anywhere in this prompt. They accept no display-name/case/underscore aliases and
have no five-command limit. Unknown or user-disabled names stay prose; permitted
names merge with `skills` and each package is selected once. The flag requires a
direct `prompt`; stored messages, context and tool output cannot trigger it. Raw
input remains unchanged. Selected skills retain user origin and stay active until
deactivated, using the same per-step policy and digest checks as explicit commands.
Kirin places their instructions in its active-skill system context. The pinned
DeepSeek listener instead appends instruction messages after the pre-step catalog;
this option shares gesture selection, not that complete message lifecycle.

A skill may add `display-name: 調査 手順` in frontmatter, or `display_name` in
library `SkillInfoData`, while retaining a canonical `name: research`. Both
`/調査_手順` and `/research` then select the same package. Display aliases lowercase
Unicode letters, turn spaces/underscores into hyphens, remove other punctuation
and combining marks, and collapse repeated hyphens. Display names must produce a nonempty
slug of at most 64 Unicode scalars; display metadata is limited to 256 scalars and
rejects control characters. Construction and deserialization validate both bounds.
No Unicode normalization or transliteration is applied.

Canonical IDs are reserved even when user invocation is disabled. Colliding display
aliases are unavailable; catalog order cannot change the selected body. Alias
selection still checks user policy, stores canonical IDs and keeps the original
command text. CLI, HTTP and MCP use the same resolver. Legacy metadata without a
display name keeps its serialized representation and identifiers.

Active skill bodies can use `${KIRIN_SKILL_DIR}` and `${KIRIN_SESSION_ID}`;
`${HERMES_SKILL_DIR}` and `${HERMES_SESSION_ID}` are equivalent aliases. The directory
is the verified canonical bundle directory, or the containing directory for a direct
`.md` file. The session comes from the current validated scope, including on resume
and budget finalization. For example, `Read ${KIRIN_SKILL_DIR}/references/guide.md`
renders the resource base when the skill is activated. Expansion provides text to
the model; it does not read a reference or execute a script.

Substitution runs once over the original body. Unknown tokens, unavailable directory
values and user arguments remain literal. Shell snippets remain literal unless the host
explicitly enables the separate adapter below. Replacement values are
never rescanned. The source body and original user message are preserved. Library
sources can set `ActiveSkillData.resource_directory` to a validated absolute path,
or leave it `None`; filesystem sources verify it before loading. Construction and
deserialization bound the directory to 32,768 bytes and the rendered body to
1,000,000 bytes for any valid session. Moving a filesystem package that uses a
directory token changes its identity, so an active checkpoint cannot silently adopt
a different resource base.

Unix hosts can opt into inline shell preprocessing with validated configuration:

```json
"skill_inline_shell": {
  "trusted_roots": ["/opt/kirin/trusted-skills"],
  "timeout_ms": 10000,
  "max_output_chars": 4000,
  "max_commands": 32
}
```

Each trusted root must already be a directory. Omission or `null` disables the
adapter. `run`, `serve` and `mcp` use the same source wrapper. Library hosts can use
`kirin_skill_shell::InlineShellSource::try_new` with an existing `SkillSource` and
`InlineShellOptions::try_new`; both configuration deserialization and construction
validate the options. Shell execution currently requires Unix process groups.

The adapter replaces single-line `` !`command` `` spans after directory/session
substitution, using `bash -c` with the verified skill directory as cwd and closed
stdin. Empty spans containing whitespace become empty text; command output is not
rescanned. stdout wins after trailing LF removal; stderr is the fallback. Nonzero
exit without output and timeouts produce inline markers. Each pipe is drained with
bounded retained memory; Unicode output is limited per command and receives an
explicit truncation marker. Limits admit 1–120,000 ms, 1–16,000 output characters and
1–128 commands. Excessive command counts are rejected before any command runs.
When a rendered body contains helpers, referenced session/directory template values
must contain only ASCII letters, digits and `_./:-`; other values reject the
render before any helper executes. Literal substitution is not shell escaping.
Use `pwd` to obtain paths containing spaces or other characters inside a helper.

Only canonical resource directories below an explicitly trusted root execute;
missing or untrusted directories retain literal snippets. Helpers have the host's
permissions and environment. The allowlist is not a sandbox or package provenance
check. Use roots containing only packages whose commands the host authorizes.
Cancellation, engine deadlines and dropped futures kill the helper's process group;
normal shell exit also terminates remaining group members. Detached descendants
that deliberately leave the group require an external sandbox.

The engine validates selections and invocation state before preprocessing, and
prepares each activation once per run. Later model turns and budget finalization
reuse that result. A new run, including resume, prepares active skills again.
A resume that only closes an [already settled tool conclusion](#when-a-tool-ends-the-turn)
keeps the saved selections without running their helpers. Model `activate_skill`
calls prepare again. Helpers should tolerate repeated runs.
Expanded instructions are transient: package hashes, source bodies and the original
user message remain unchanged. `RenderedSkillInstructions::try_new` and validated
deserialization enforce the 1,000,000-byte instruction bound. Other sources can
override the asynchronous renderer without putting process execution in the core.

`RunResult.termination` distinguishes `final_response`, `approval_pending`,
`local_tool_pending`, `budget_exhausted`, `no_progress`, `cancelled` and `fatal_error`.
The result includes progress, pending calls, outstanding verification obligations,
task state, extensions and the committed revision. A final response cannot contain
pending calls, an unfinished plan or unverified mutations.

For an approval, review `pending[].call` and submit its `state.intent` in a resume
request with the same session and **without** a new prompt:

```json
{"session":"research-1","approved":["<64-character intent returned by Kirin>"]}
```

Use `rejected` instead to reject it. The digest binds identity, session, call ID,
arguments, schema and policy. A rejection of the saved intent still closes that
proposal if the tool changes while waiting. If the current definition still
requires approval, Kirin checks the current intent before dispatch. If the
approval requirement disappears, Kirin returns `TOOL_DEFINITION_CHANGED` for
the pending call and the model must propose a new call under the current policy.
An approval is not authentication: the host must authorize the caller that submits it.

Local tools are an embedding API capability: set `ToolSpecData.local = true` in a
custom `Toolbox`. Resume with `local_result` containing the exact `call_id`, returned
`token`, and a MCP-shaped `result`, for example `{"content":[{"type":"text","text":"ok"}]}`.
The token is scoped to that pending call and revision; duplicate submissions fail.
Mutating local tools still require a hosted read tool for verification.
Kirin saves the verification rule before handing off a local mutation. On
resume it validates the result against the current output schema and binds
`$result` to the saved rule, even if the tool is now read-only. The call ID
stays reserved while verification is pending, including after history compaction.

## Clarifying a running request

Rust hosts can attach a `Steering` inbox to one running session. Share the
inbox with the authenticated input handler. For example, a user may narrow a
report to totals while the model is preparing a longer answer.

```rust
use kirin_core::{Engine, EngineOptions, Result, RunInput, RunResult, Steering};
use tokio_util::sync::CancellationToken;

async fn run_report(
    options: EngineOptions<'_>,
    input: RunInput,
    inbox: &Steering,
    cancel: CancellationToken,
) -> Result<RunResult> {
    Engine::try_new(options)?.with_steering(inbox).run(input, cancel).await
}

// Share the inbox with an authenticated input handler through Arc<Steering>.
fn report_inbox(input: &RunInput) -> Result<Steering> {
    Ok(Steering::try_with_capacity(input.scope.clone(), 4)?.with_batch_interruption())
}

fn narrow_report(inbox: &Steering) -> Result<()> {
    inbox.try_submit("Show only the total for each region.")
}

// Use this for a session where users can update the source records mid-run.
fn live_report_inbox(input: &RunInput) -> Steering {
    Steering::new(input.scope.clone()).with_read_cache_invalidation()
}
```

Rust hosts using `kirin_cli::Runtime` can pass the same inbox to a single
invocation. Keep an `Arc` in the authenticated input handler. Both entry
points validate the inbox against the runtime's principal, tenant and the
requested session before starting work. The inbox stays out of HTTP and
serialized invocation data.

```rust
use kirin_cli::{InvocationData, InvocationStream, Runtime};
use kirin_core::{Result, Steering};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn stream_report(
    runtime: &Runtime,
    data: InvocationData,
    inbox: &Arc<Steering>,
    cancel: CancellationToken,
) -> Result<InvocationStream> {
    runtime.try_stream_with_steering(data, cancel, Arc::clone(inbox))
}
```

For a single result, call
`runtime.invoke_with_steering(data, cancel, events, Arc::clone(&inbox)).await`.
Use `Arc::new(kirin_core::NoEvents)` if the host needs no event sink.
Dropping the stream or waiter leaves the admitted run active.

* `Steering::new(scope)` accepts one pending message. Use
  `Steering::try_with_capacity(scope, count)` for a queue of 1 to 10,000
  nonblank messages. All pending text together can use up to 1,000,000
  UTF-8 bytes. A full inbox rejects the next message and keeps earlier ones.
* Only one run can consume an inbox at a time. Scope must match the
  principal, tenant and session, including for `run_admitted`. The host
  authenticates each sender.
* An update interrupts ordinary response generation (including a partial
  answer) or its retry wait. History summarization runs independently.
  Kirin signals the adapter's cancellation token
  and emits `model_attempt_cancelled` for an interrupted attempt. Discard
  streamed previews on `model_response_superseded`. The draft and its
  proposed calls are discarded even if the update arrives as the attempt
  returns. Kirin checks again after host review. If the user changes the
  request during review, Kirin discards the obsolete answer and any new
  retry instruction. Earlier corrections stay pending and the discarded
  retry consumes neither a correction nor a no-progress step. The model
  turn and usage still count. An explicit rejection, invalid feedback or
  exhausted correction limit still stops the run. After a stop the update
  stays in the inbox and Kirin discards any stale finalizer draft.
  Provider billing may differ.
* After settling pending work, Kirin saves the queued messages as separate
  user entries in one checkpoint. It removes only the saved messages,
  calls `CompletionCheck::observe_steering` for each in submission order
  and emits one `steering_applied` event for the batch. The text cannot
  approve actions or activate skill gestures. Correction and tool limits
  still apply.
* By default, clarifications preserve cached reads. For a live report,
  `with_read_cache_invalidation()` drops all engine read cache entries
  after each saved batch, before the next guidance check. A model request
  for the same records can then fetch a new result and cache it again.
  Delivery itself runs no tools. Permissions, call limits, history and
  adapter caches are unchanged. Use `observe_steering` to retire outdated
  evidence held by your completion policy. For selective refreshes, use
  `requires_fresh_read` instead.
* Kirin checks for new messages after saving the updates and again after
  saving the step and emitting `model_started`. If a clarification arrives
  during preparation, Kirin rebuilds the messages and host guidance in the
  same step before the first attempt. Delivery is limited to two batches
  total per turn. Continuous input can still exhaust the turn budget.
* By default Kirin finishes a batch of tool calls before applying an update.
  With `with_batch_interruption()` as above, Kirin checks the inbox between
  calls, during preflight and after saving the dispatch checkpoint. For
  example, if the user narrows a report during the save for the first read
  or during a host check for reusing cached data, Kirin skips the entire
  batch. If that read has already started, it can finish. Kirin saves
  `TOOL_NOT_STARTED` results for the remaining calls in
  proposal order and emits `tool_batch_superseded`. Skipped calls use no
  tool or read budget and trigger no approval requests.
  If input arrives during submission review, the same rules for discarding
  a retry apply to skipped calls. An explicit rejection still stops the run.
  If steering skips every call, pending host feedback remains available
  for `retain_feedback_after_steering`. For example, a request to cite a
  source can still guide the next answer when the user narrows the scope
  before the first lookup. The outdated draft is dropped. If the first
  lookup already returned a result, the usual progress checks apply.
  A queued update also interrupts a slow tool definition check while the
  remaining batch is still unstarted. Cancellation takes priority. Kirin
  rechecks cancellation and the work deadline after policy, definition and
  cache scope checks, before changing task state, requesting approval or
  handing off a local call. A stop at this point settles unstarted calls
  without charging the tool budget. Existing approvals and local handoffs
  remain pending.
  If an update arrives during a read retry delay, Kirin records the failed
  attempt and skips the retry. The failure still counts toward read limits.
* An update cannot revoke a dispatch, an existing approval request or a local
  handoff. Started writes still require verification. A concluding tool that
  has already started can finish the run before the update is delivered.
  Use cancellation and tool policy to stop work.
* Check `inbox.pending_messages()` when the run ends, including on errors.
  `inbox.pending()` returns just the oldest message. Late input, budget
  exhaustion or a failed save can leave messages queued. The inbox lives
  in memory. Hosts that need crash recovery should persist input separately
  and reconcile it with the saved conversation.

The [integration tests](crates/kirin-core/tests/engine/steering.rs) exercise
delivery, rejection, cancellation, approvals and partial answers.

## Host completion gates

Rust hosts can require evidence before accepting an assistant answer. For
example, an application that expects a record to be read can allow clarification
when search returns multiple matches and require a read when exactly one matches.
The [executable example](crates/kirin-core/tests/engine/completion_gate.rs)
tracks each unique match until the read arguments and returned data both
match its ID. Later ambiguous searches leave earlier obligations intact.
The example assumes immutable records for one run. For mutable data, invalidate
observations after writes or track the relevant version.

For a simpler workflow where the host already knows the required ID, install a
check on an engine dedicated to that workflow. This host starts with a trusted
non-local `read` and requires a fresh result if its definition or data source
changes. It treats every clarification as a request to recheck the same ID.
If the read disappears or becomes incompatible, it stops accepting
answers for this run.

```rust
use kirin_core::{CompletionCheck, CompletionDecision, CompletionGate, GuidanceContext,
    PartialResponse, ToolCall, ToolResult, ToolSpec};

struct RequiredRead {
    id: String,
    seen: bool,
    read_lost: bool,
}

impl CompletionCheck for RequiredRead {
    fn observe_steering(&mut self, _text: &str) {
        // Retire the previous observation without restoring lost access.
        self.seen = false;
    }

    fn invalidate_after_mutation(&mut self, _call: &ToolCall) {
        // Conservatively require a fresh read after any possible write.
        self.seen = false;
    }

    fn invalidate_read_scope(&mut self) {
        // The same ID may refer to a different record on the new source.
        self.seen = false;
    }

    fn invalidate_read_definition(&mut self, previous: &ToolSpec, current: Option<&ToolSpec>) {
        if previous.name == "read" {
            self.seen = false;
            let args = serde_json::json!({"id": self.id});
            self.read_lost |= current.is_none_or(|tool| {
                tool.local || !tool.policy.read_only()
                    || kirin_core::validate_arguments(tool, &args).is_err()
            });
        }
    }

    fn requires_fresh_read(&self, call: &ToolCall) -> bool {
        // A prior response may have omitted the requested record.
        !self.read_lost && !self.seen && call.name == "read" && call.arguments["id"] == self.id
    }

    fn observe(&mut self, call: &ToolCall, result: &ToolResult) {
        if !self.read_lost && call.name == "read"
            && call.arguments["id"] == self.id
            && result.data()["id"] == self.id
        {
            self.seen = true;
        }
    }

    fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
        let args = serde_json::json!({"id": self.id});
        (!self.read_lost && !self.seen && context.is_read_candidate("read", &args))
            .then(|| "Read the requested record before answering.".into())
    }

    fn has_correction_progress(&self) -> bool {
        self.seen
    }

    fn allow_partial_response(&self) -> bool {
        // Skip tool-free generation if the record is still unread.
        self.seen
    }

    fn accept_partial_response(&self, partial: PartialResponse<'_>) -> bool {
        // Also cover a model output limit during a regular turn.
        self.seen && partial.message_text == partial.output
    }

    fn check(&self, _answer: &str, _corrections: u8) -> CompletionDecision {
        if self.read_lost {
            CompletionDecision::Reject
        } else if self.seen {
            CompletionDecision::Accept
        } else {
            CompletionDecision::Retry("Read the requested record before answering.".into())
        }
    }
}

let gate = CompletionGate::new(1, move |_| RequiredRead {
    id: required_id.clone(),
    seen: false,
    read_lost: false,
})
.with_cache_epoch_tracking();
let engine = engine.with_completion_gate(&gate);
```

For `kirin_cli::Runtime`, use `runtime.try_with_completion_gate(gate)?` before
sharing it. The gate is optional and host-only. Its factory receives the admitted
`RunInput` once per run, including resumes. Seed it from scoped application state
if evidence must survive a resume. Keep callbacks short and nonblocking.

* `invalidate_after_mutation` lets the host discard stale evidence after a
  non-local write may have run. Kirin calls it once after committing the
  outcome, before `observe` or admission of the next call in the batch.
  A lost response, an error result or an oversized output can still follow a
  write. Guaranteed non-dispatch, including a policy denial, skips the hook.
  Invalidate only affected records if the host knows the write's scope.
  The callback never authorizes a retry. For local handoffs and resumed runs,
  check the current version when initializing the gate.
* Use `invalidate_after_verification` when a write can take time to become
  visible. A normal read while verification is pending can still return
  the old record. After each committed automatic read-back, the host can
  use the resolved tool name and arguments to discard evidence for that
  record and require a new read before answering or submitting. This hook
  also runs on mismatches and failed reads. It receives no result and grants
  no evidence. Checks skipped before a read do not trigger it. The default
  leaves host state unchanged. The [example and tests](crates/kirin-core/tests/engine/completion_gate/task_progress.rs)
  cover both assistant answers and a concluding `finish` tool.
* `invalidate_read_definition` runs once for each non-local read that changed
  or disappeared between consecutive validated catalogs in this run. The
  replacement is `None` on removal and can be a write or a local tool.
  Additions and unchanged definitions leave existing evidence alone.
  The [refresh tests](crates/kirin-core/tests/engine/completion_gate.rs)
  show how the same evidence can gate both answers and read-only submissions.
  The hook uses existing refresh points and spends no corrections. It cannot
  detect changes within a batch or data changes behind an unchanged definition.
  A rejected call can also trigger `observe_read_mismatch` before the next
  refresh, so make invalidation idempotent.
* Pair `with_cache_epoch_tracking()` with `invalidate_read_scope` when the
  data source can change behind the same tool name and arguments. The example
  clears the read flag and keeps any previous loss of access in effect.
  Tracking is off by default. When enabled, Kirin samples `Toolbox::cache_epoch`
  at run start (unless a saved tool conclusion leaves no answer to review)
  and before guidance, correction progress checks, answer and
  partial response reviews, and eligible read-only submissions. For a tracked
  read, Kirin checks again after the host reviews cache freshness or after
  saving the dispatch checkpoint. If the scope changed, Kirin discards the
  proposed cache hit and marks the read and remaining unstarted calls
  `TOOL_NOT_STARTED` in proposal order. The model can request fresh data
  without spending tool calls on the obsolete batch. Already dispatched work
  stays settled. Each observed change triggers the hook once for the whole
  toolbox. If the final sample before a cache hit or dispatch fails, Kirin
  closes the unstarted calls before propagating the error.
  Before automatically retrying a failed read, Kirin checks the epoch again
  after the retry delay. If the scope changed or is unavailable, Kirin keeps
  the original failure and spends no retry or additional tool call. The next
  normal scope refresh handles invalidation. For example, a failed read-only
  `finish` cannot reuse a previous account's admission for an automatic retry
  on a newly detected account. The model can request fresh evidence and
  submit again under the usual checks and limits.
  If a clarification arrives while Kirin refreshes the scope, Kirin discards
  the outdated answer before host review. This includes partial answers.
  With `with_batch_interruption()`, Kirin also skips unstarted submissions
  before they can consume a correction. For example, if a report changes
  accounts while the model proposes `finish`, the next turn can address
  the user's clarification without reviewing the old account's submission.
  The usual turn limits apply and an existing host rejection remains final.
  The [scope tests](crates/kirin-core/tests/engine/completion_gate/read_scope.rs)
  cover route changes within a batch, during cache review, during the dispatch
  save and before an automatic retry. They also check that a skipped write leaves no
  pending approval or verification.
  This check cannot detect updates within an epoch or prevent a change after
  sampling. Keep authorization and route selection in the adapter.
* `observe` receives successful toolbox executions after checkpoint commit, in
  dispatch order. Errors, cache hits, controls, local handoffs and automatic
  verification reads do not count as fresh observations. The check survives
  history pruning and compaction. Treat tool data as untrusted and keep secrets
  and tool-supplied instructions out of feedback.
* `requires_fresh_read` defaults to false. When the model requests a read
  with an eligible engine cache entry, return true to discard that entry and
  run the requested read through the normal adapter. This is useful when the
  previous result lacked a required field or the host needs a second sample.
  A failed refresh leaves the old entry evicted. Other entries remain usable.
  The hook runs after permission, submission and budget checks. It cannot
  schedule calls, repeat writes, override adapter caches or guarantee that
  the underlying data changed. Validate the returned evidence in `observe`.
* `observe_read_denial` receives a committed `Error::ToolDenied` for a
  non-local toolbox read at admission or dispatch. A tool returning error text
  such as `TOOL_DENIED` cannot trigger it. The [access check example](crates/kirin-core/tests/engine/completion_gate.rs)
  uses the denial to suggest a blocker report and accepts only a structured
  blocked status. Scope denials to the required operation and record. Keep
  private policy reasons out of model guidance. Denials never count as reads.
* `observe_read_mismatch` reports a known non-local read rejected for invalid
  arguments or a changed tool definition. It runs after checkpoint commit.
  The hook receives only the catalog name and a typed reason because schema
  validation precedes permission checks. A definition change can be detected
  during preflight or by the adapter's final check. Kirin evicts cached reads
  for that tool across all arguments, even if the original definition returns
  before the next catalog refresh. Other tools keep their cache entries.
  For example, if a second record lookup detects a definition change, clear
  evidence from the first lookup in this callback. The agent can request that
  record again under the usual limits and permissions. No call is replayed.
  A definition change during an automatic verification read triggers this
  callback before `invalidate_after_verification`. Invalid arguments and tool
  error text cannot evict cached reads through this mechanism. Unknown tools,
  writes, controls and local calls are excluded.
* `observe_read_failure` reports a failed non-local read once after retries
  and checkpoint commit. `ReadFailure::ToolError` means the tool returned an
  error, `AdapterError` includes transport and output validation failures,
  and `OutputTooLarge` means Kirin replaced an otherwise successful result.
  These categories come from execution, independent of model-facing error
  text. Pre-dispatch checks, denials, cancellations, controls, local handoffs
  and verification reads do not trigger this callback. A failure never
  satisfies a pending correction. The [pagination example](crates/kirin-core/tests/engine/completion_gate.rs)
  uses `OutputTooLarge` to suggest a smaller read and checks the returned
  record before accepting a submission.
* `observe_read_limit` reports a requested non-local read that Kirin stopped
  before dispatch. The hook runs after checkpoint commit. `ReadLimit::SameCall`
  signals the repetition limit and `RepeatedError` signals repeated failures
  with the same arguments. For `PerTool` or `AdapterErrors`, changing arguments
  alone cannot help. If both kinds of limits apply, the host receives the
  tool-wide reason even when the model sees `SAME_CALL_LIMIT`.
  The [routing example](crates/kirin-core/tests/engine/completion_gate.rs)
  uses the typed reason to suggest an authorized alternative and verifies
  its result. A tool returning text such as `READ_GUARD` cannot produce this
  signal. Limits still count toward no progress, consume no correction and
  never satisfy outstanding evidence requirements.
* `guidance` receives the visible tool catalog after compaction and refresh,
  before each ordinary model step. Return a short, trusted next step while an
  obligation remains. Kirin drops blank hints and hints over 4096 bytes.
  Hints stay out of checkpoints, summaries and tool results and spend no
  corrections. A hint alone cannot enforce a requirement.
  While a valid hint or a correction is pending, budget warnings report the
  remaining model turns including the current request and ask the model to
  address host requirements before concluding. Even without a host gate,
  warnings prioritize unfinished task steps and pending verification. If
  any of these obligations remain, the last ordinary model turn carries a
  warning even for short runs. All execution limits still apply.
* `guidance_with_context` lets the host check limits **before** suggesting
  another read. Its default calls `guidance(context.tools)`. The context
  reports the remaining ordinary model turns (including this request) and
  global tool calls. Both counts are upper bounds. The same hint length
  and persistence rules apply.
  Use `context.task_incomplete` and `context.pending_verifications` to
  address outstanding work before the model attempts to submit. These
  reflect the current checkpoint, including after a local handoff. A
  verification can remain pending after a successful write. Suggest
  inspecting the outcome without repeating the write.
* `context.correction` distinguishes active feedback (`Answer` or
  `Submission`) from `AwaitingProgress`. The latter means the model
  requested tools or the host retired obsolete feedback after a
  clarification. By default any fresh success delivered to `observe`
  clears that wait.
  `context.remaining_corrections` counts further retries available across
  both paths. A hint spends none and cannot extend a budget.
* `remaining_no_progress()` and `remaining_consecutive_errors()` include
  the event that reaches the stop threshold. With one no-progress charge
  left, another rejected answer or submission cannot receive a correction,
  even if the gate has retries left. With one consecutive error left, a
  failed tool execution can end the run at the next batch boundary.
  Internal retries count as one failure if they all fail. A fresh toolbox
  success resets both counters. A cache hit leaves both unchanged.
* `check` sees public answer text (empty for reasoning-only responses) after
  built-in task and verification checks pass. It cannot grant permissions or
  override tool conclusions, pending calls, cancellation or output limits.
  Streaming deltas remain tentative.
* `allow_partial_response` controls the optional tool-free generation on budget
  or no-progress stops. It defaults to true. Returning false keeps the stop reason
  and records the fixed unfinished-work message. Use it when a partial answer
  without required evidence would be misleading. It never enables more work.
  When a plan has open steps, the partial-answer request includes the saved
  plan even if a summary omitted the original updates. Kirin asks the model
  to identify remaining work and support progress claims with evidence.
  The extra context stays out of saved history.
* `accept_partial_response` reviews the generated text before Kirin returns it
  or saves it. It also covers a regular turn cut short by a model output limit,
  even during a correction. It defaults to true.
* For assistant answers, `Retry` emits `completion_retry` and supplies the draft
  and feedback until an answer reaches host review or a tool call settles.
  A clarification drops the outdated draft and preserves the feedback by default.
  Neither enters checkpoint history. Empty responses and answers blocked by
  unfinished tasks or pending verification still consume a model turn and
  count toward `no_progress`. They cannot clear a pending correction or
  unlock an unchecked partial answer.
* If a clarification changes the target of a correction, return false from
  `retain_feedback_after_steering`. Kirin asks once after `observe_steering`
  has received the entire saved batch, only for active answer or submission
  feedback. It stops repeating that instruction, including after compaction.
  Existing tool errors stay in their original place in history. The correction
  still counts and partial generation stays blocked while awaiting progress.
  If the host supplies no new guidance, optional task and empty-response
  reminders can resume during this wait. For example, after the user
  changes the target and the model returns an empty response, the next
  request asks for an authorized step or a blocker report. The budget
  warning still identifies the outstanding host requirements.
  The [replacement record example](crates/kirin-core/tests/engine/completion_gate.rs)
  uses `guidance_with_context` to request the new record and checks the
  result before accepting an answer or dispatching a submission.
* The first settled call retires the previous feedback, including when
  the call fails or is denied. A batch skipped entirely by steering
  preserves the feedback as described above.
  Override `has_correction_progress` to keep the correction pending when
  the requested read fails but an unrelated read succeeds. Kirin checks
  once after dispatch if the batch supplied a fresh success and no new
  submission correction superseded the wait. A later write in the same
  batch can therefore invalidate an earlier read before this decision.
  Kirin skips this check when the batch has already ended the turn.
  A false result keeps partial generation blocked without repeating any
  calls or spending another correction. Denied, failed, unknown and cached
  calls alone never unlock partial generation. Ordinary responses still
  go through `check`, so a host can accept a verified blocker report.
  Use `allow_partial_response` to skip generation even after a correction
  has cleared.
  Normal tool admission and execution budgets apply. Corrections count toward
  `no_progress`. Successful tools can reset that counter, but the per-run
  correction count never resets. `progress.retries` still tracks transport retries.
* `Reject`, exhausted corrections (including a zero limit), blank feedback or
  feedback over 4096 bytes stop with `completion_rejected` and `no_progress`
  without an extra model call. Cancellation and exhausted execution budgets
  take precedence. If a budget expires while a correction is pending, Kirin
  skips the extra tool-free partial-answer request.

### Reviewing partial answers

If a workflow requires a reviewed answer or an admitted submission, disable
partial responses when installing the gate.

```rust
let gate = gate.without_partial_responses();
let engine = engine.with_completion_gate(&gate);
```

Kirin skips the extra tool-free model call on budget or no-progress stops.
If a regular response hits the output limit, any configured
[output recovery](#recovering-from-output-limits-and-missing-answers) runs first.
If recovery is unavailable or the next draft is also truncated, Kirin emits
`completion_partial_rejected` and saves only the fixed stop message for that
response. This applies even before the first correction. Neither partial
response hook runs. Normal answer checks and submission guards still apply.

For a workflow that permits a specific blocker report while the record is
unread, keep partial responses enabled, leave `allow_partial_response` at
its default and use this method in `RequiredRead`.

```rust
fn accept_partial_response(&self, partial: PartialResponse<'_>) -> bool {
    partial.finish == kirin_core::ModelFinish::Complete
        && partial.message_text == partial.output
        && (self.seen || partial.output == "The requested record remains unread.")
}
```

The tool-free request can return up to 16,000 characters in `output` while
the checkpoint retains the full `message_text`. A regular turn stopped by
the model output limit passes the same text in both fields. The host can
also inspect the original `termination`, any pending `correction`,
`task_incomplete` and the number of `pending_verifications`.

Returning false emits `completion_partial_rejected` and substitutes the
fixed stop message in the result and checkpoint. Kirin discards the draft,
its reasoning and provider replay. The stop reason and usage stay intact.
No retry or tool dispatch follows. Observers may already have received
streamed deltas, so wait for the final result before publishing text.

### Recovering from a malformed read

After a rejected answer or submission, the model might try the right read
with the wrong argument shape. For a host that knows the target ID, track
the mismatch in a per-run `needs_hint` flag and check the current schema
before suggesting a correction. Replace `guidance_with_context` in the
example above and add the mismatch callback.

```rust
fn observe_read_mismatch(&mut self, tool: &str, reason: kirin_core::ReadMismatch) {
    if tool == "read" {
        self.needs_hint = matches!(reason, kirin_core::ReadMismatch::InvalidArguments);
    }
}

fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
    if self.read_lost || self.seen || !self.needs_hint {
        return None;
    }
    let args = serde_json::json!({"id": self.id});
    context.is_read_candidate("read", &args)
        .then(|| "Pass the requested record ID in the id field of read.".into())
}
```

Clear the flag when the target changes or a matching read succeeds.
For `DefinitionChanged`, reassess the refreshed catalog before suggesting
another call. The mismatch cannot establish which record was requested,
clear a pending correction or authorize a retry. The [recovery test](crates/kirin-core/tests/engine/completion_gate.rs)
covers both exit paths with no corrections left.

### Avoiding a blocked read

If two authorized indexes can supply the same evidence, a host can suggest
the second when the first reaches a limit or returns an incomplete record.
Repeating the same call can consume a turn and return the cached record
without giving `observe` new evidence. A host that checks both indexes in
`observe` can steer the model before it spends that turn.

```rust
fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
    if self.seen || self.access_denied {
        return None;
    }
    if context.remaining_model_turns() < 2 || context.remaining_tool_calls() < 2 {
        return None;
    }
    if matches!(context.correction, Some(CorrectionStatus::Answer | CorrectionStatus::Submission)) {
        return None; // The model already has feedback for this attempt.
    }
    let args = serde_json::json!({"id": self.id});
    let last_correction = context.correction == Some(CorrectionStatus::AwaitingProgress)
        && context.remaining_corrections == 0;
    let stalled = self.primary_read_failed
        && (last_correction
            || context.remaining_no_progress() == 1
            || context.remaining_consecutive_errors() == 1);
    if !stalled && context.is_uncached_read_candidate("read", &args) {
        return Some("Read the requested record.".into());
    }
    context.is_uncached_read_candidate("lookup", &args)
        .then(|| "Use lookup for the requested record.".into())
}
```

This example leaves room for a separate answer after the read. After a
failed read it suggests the alternate index on the last correction or
when one more error or rejected submission could end the run.
Track `primary_read_failed` in `observe_read_failure` for the
requested record, clearing it on success or a change of target. Set
`access_denied` in `observe_read_denial` when policy denies access to this
record, so the host stops suggesting either index. Never infer from an
outstanding correction that a write should run again.

Both `is_read_candidate` and `is_uncached_read_candidate` check that the
current catalog lists a non-local, read-only toolbox operation, its schema
accepts the arguments and the read and repetition limits allow the request.
Use `read_limit` to inspect a specific call. Before choosing arguments,
`context.tool_read_limit("read")` tells you whether the entire tool is
blocked by its read allowance (`PerTool`) or repeated adapter failures
(`AdapterErrors`). In either case, changing the query cannot help. The
[routing example](crates/kirin-core/tests/engine/completion_gate.rs)
uses this check to choose between revising a query and switching tools.
Both methods return `None` for missing or ineligible tools as well as
for reads without a known limit at the requested scope.

`is_uncached_read_candidate` also skips matching entries in Kirin's cache.
With `with_cache_epoch_tracking()`, it ignores entries from older epochs.
Without tracking, it skips any matching entry. For an intentional refresh,
use `is_read_candidate` and request a fresh read in `requires_fresh_read`.
Kirin consults that hook at dispatch, so it does not affect the preview.

These previews use the current snapshot without calling the toolbox or
spending budget. They cannot establish permission or guarantee fresh data.
Only suggest alternatives the host already trusts for this task. Kirin
still checks each actual request, including changes earlier in the batch.
See the [three-turn recovery test](crates/kirin-core/tests/engine/completion_gate.rs)
for an example that verifies the alternate result before accepting an answer.

### When a tool ends the turn

A successful `ToolResult.concludes_turn` can end a turn without an assistant
answer. Once the whole batch has settled and no verification remains,
Kirin skips the next catalog refresh and the check for correction progress.
For example, a corrected submission can close the connection even with
`with_cache_epoch_tracking()` enabled. If the route is unavailable before
submission review, Kirin still stops before dispatch.

If the process stops after saving the submission but before recording the
end of the turn, resume without a new prompt. Once all calls and verifications
have settled, this resume can return `ToolConcluded` without reconnecting
to the toolbox or preparing active skills again. An outstanding write
still needs a current catalog and a checked readback. The completion gate
factory runs on resume, but neither case needs to sample the submission's
cache epoch. A new prompt starts ordinary work with the usual checks.

If a submission succeeds but a later call in the same batch exceeds
the budget, the run still reports `BudgetExhausted`. The checkpoint
retains the submission and marks unstarted calls with `TOOL_NOT_STARTED`.
Kirin skips the correction progress check and does not ask the model
for a second answer. Required mutation verification still applies.
See the [interrupted batch test](crates/kirin-core/tests/engine/completion_gate/read_scope.rs).

Use `CompletionCheck::check_submission` to review a read-only submission
**before dispatch** with the same evidence and correction limit as an ordinary
answer. The [ReadUnique example](crates/kirin-core/tests/engine/completion_gate.rs)
uses the following method inside its `CompletionCheck` implementation.

```rust
fn check_submission(&self, call: &ToolCall, corrections: u8) -> CompletionDecision {
    if call.name == "submit" {
        self.check(call.arguments["answer"].as_str().unwrap_or_default(), corrections)
    } else {
        CompletionDecision::Accept
    }
}
```

The host chooses the tool name and argument schema. Kirin consults the hook
once per eligible call after toolbox admission and definition checks, before
cache lookup or dispatch. It skips mutations, local handoffs, harness controls
and automatic verification. The default accepts all calls, leaving normal
execution rules in force.

To discourage early submissions, a host can suggest the next step while
the task or a verification is outstanding.

```rust
fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
    if context.pending_verifications > 0 {
        return Some("Check the outcome without repeating the action.".into());
    }
    if context.task_incomplete {
        return Some("Complete the remaining steps before submitting.".into());
    }
    self.guidance(context.tools)
}
```

Hints are advisory. Recheck the state at submission because the model can
ignore a hint and earlier calls in the batch can change the checkpoint.
To require a separate submission after the model has seen the results of
earlier work, override `check_submission_with_context`. By default it delegates
to `check_submission`. An override can reuse the existing evidence check as
shown here.

```rust
fn check_submission_with_context(
    &self,
    call: &ToolCall,
    context: SubmissionContext,
) -> CompletionDecision {
    let decision = self.check_submission(call, context.corrections);
    if call.name == "submit" && matches!(decision, CompletionDecision::Accept) {
        if context.pending_verifications > 0 {
            return CompletionDecision::Reject;
        }
        if context.task_incomplete {
            return CompletionDecision::Retry("Complete the remaining task steps first.".into());
        }
        if context.batch_size > 1 {
            return CompletionDecision::Retry(
                "Review the results and submit separately. Do not repeat completed actions.".into()
            );
        }
    }
    decision
}
```

`batch_size` includes the current call and earlier calls in this dispatch
batch. Use `remaining_calls > 0` instead if a submission may follow other
calls but must be last. Neither count establishes that a read succeeded.
Task and verification state reflect the checkpoint at review time.
The [engine examples](crates/kirin-core/tests/engine/completion_gate.rs)
cover submission before and after a write, unfinished tasks and failed
verification after a local handoff. A retry blocks only the submission.
Other calls still go through normal admission and execution limits.

On `Retry`, the model receives a `COMPLETION_RETRY` tool error and can issue a
new call. This feedback is part of the saved tool history and subject to tool
output limits. Keep it short and free of secrets. If compaction removes the
pending batch, Kirin combines distinct submission errors into one temporary
reminder until the model responds. It keeps the newest messages that fit
in 4096 bytes, always preserving the latest bounded error including its
prefix. It omits rejected arguments and never restores text discarded by
the tool output limit.

If the model submits the same draft twice in one read-only batch, it has
had no opportunity to act on the first correction. Kirin checks both calls.
When the tool name, arguments and retry instruction all match, it charges one
correction and one no-progress step. Each duplicate gets a
`COMPLETION_DUPLICATE` tool error without repeating the instruction. A changed
decision still applies, including an explicit rejection. Sharing ends at the
batch boundary and is disabled for batches containing writes, local calls,
controls or unknown tools.

A terminal rejection records
`COMPLETION_REJECTED`, settles any unstarted calls and stops with `no_progress`.
Neither decision executes the rejected call or replays previous operations.

### Independent toolbox policy

For access rules, keep using `Toolbox::check_call`. The
[SubmissionTools example](crates/kirin-core/tests/engine/completion_gate.rs)
creates a toolbox and a gate for one run. They share a flag that the gate sets
after a successful explicit read and clears whenever a write may have run,
even if the response was lost. Both exit paths consult the same predicate.
The example also suppresses tool-free partial answers until the read succeeds.

```rust
// Inside the host's Toolbox implementation, using its existing policy first.
fn check_call(&self, call: &ToolCall) -> Result<()> {
    self.records.check_call(call)?;
    if call.name == "finish" && let Some(reason) = self.evidence.missing() {
        return Err(Error::ToolDenied(ToolDenial::try_new(reason)?));
    }
    Ok(())
}
```

Here `finish` is the host's tool name. Kirin returns `TOOL_DENIED` with the
reason to the model, which can gather evidence and submit a new call. A denial
uses the normal model-turn budget, independently of the assistant correction
limit. Keep `check_call` side-effect-free because admission can run repeatedly.
Keep evidence isolated per run, and enforce the same guard in any custom
`execute_checked`. Avoid replaying a batch or retrying a completed mutation to
correct a submission. The example tests a write and a premature submission
in one batch and verifies that the write executes once.

### Optional task reminders

For a long investigation, the host can ask Kirin to flag an unchanged
plan after a chosen number of ordinary model responses. For example,
use `engine.with_task_reminders(std::num::NonZeroU32::new(4).unwrap())`
or `runtime.try_with_task_reminders(std::num::NonZeroU32::new(4).unwrap())?`
to check in after four responses. This is off by default.

The next eligible request points to the in-progress step or the first
pending step in the attached plan. Kirin defers the reminder while the
task control is hidden or host guidance or active correction feedback
takes priority.
The hint stays out of saved history and tool-free partial answers.

The interval restarts on each run, a changed plan, new user steering or
a delivered reminder. Replacing the plan with an identical copy does
not restart it. Retries, summaries and drafts discarded for repetition
or truncation do not advance it. If the model saw a reminder before its
draft was discarded, the retry skips that reminder. If the input was
too long, the reminder remains due after compaction. The reminder
never changes task status, grants permissions or extends a budget.
This draws on [DeepSeek Harness task reminders](https://github.com/deepseek-ai/deepseek-harness/blob/c66d0951286d8351e85186dc50d660ae2703ba4c/packages/todo/tool-todo/README.md).

### Recovering from output limits and missing answers

For tasks such as reporting results after a verified update, enable
`engine.with_output_limit_recovery()` or
`runtime.try_with_output_limit_recovery()?` before sharing the runtime.
Clients cannot enable this through invocation JSON.

On the first explicit `MaxTokens` during ordinary work, Kirin can discard
the entire draft and ask for a shorter response using committed history.
If another turn cannot fit,
or a second response hits the limit, the usual partial-answer review and
`model_output_limit` behavior apply. Summaries and tool-free finalizers
never trigger this recovery. The output token cap stays the same.
If the first 16,000 characters of a finalizer response contain only
whitespace, Kirin keeps the built-in stop message and discards the draft
and its replay data.

For models that sometimes stop after reasoning alone, enable
`engine.with_empty_answer_recovery()` or
`runtime.try_with_empty_answer_recovery()?`. When a reasoning-only draft
would otherwise end the run successfully, Kirin asks for a public answer or
the required submission tool. Host corrections, rejections, unfinished tasks
and pending verification take precedence. A successful `finish` call can
still conclude a turn without any answer text. A completely blank response
with no reasoning follows the normal no-progress path.

Both options are off by default and share **one recovery per run**.
The recovery costs a model turn and a no-progress step. If no recovery
is available for a missing answer, Kirin emits `model_empty_answer_rejected`
and stops with `no_progress` or `budget_exhausted` without a finalizer.
For example, a Rust host can enable both for one engine:

```rust
let engine = engine.with_output_limit_recovery().with_empty_answer_recovery();
```

* Discard streamed previews on `model_output_retry` or
  `model_empty_answer_rejected`. Usage still counts.
  The abandoned text, reasoning and replay are excluded from history
  and from the next request. The next work request explains what went
  wrong with the draft. If the model rejects the input for length, Kirin
  repeats that advice after compaction. A model response or new user
  steering clears the draft advice.
* For the rest of this run, even after new steering, the model can only
  request non-local reads and visible harness controls. Each work request
  still explains this restriction. A proposed batch
  containing any other tool is discarded before saving or dispatch.
  Kirin emits `model_output_retry_rejected` and stops with `no_progress`.
* If a clarification or repetition guard discards a completed response
  marked `MaxTokens`, the same read-only restriction applies. Kirin keeps
  the clarification or repetition guidance and grants no extra recovery.
  An interrupted stream with no reported finish reason does not trigger
  this restriction.
* A read-only submission tool such as `finish` remains available under
  its existing checks. Recovery preserves outstanding host corrections
  and does not increase any budget. A new invocation starts normally.

Inspired by [Hermes Agent's handling of truncated responses](https://github.com/NousResearch/hermes-agent/blob/cae6b4b9f841fe3b7309a45c36e93176ca43a0ab/agent/turn_truncation.py#L492-L521)
and [empty responses](https://github.com/NousResearch/hermes-agent/blob/cae6b4b9f841fe3b7309a45c36e93176ca43a0ab/agent/turn_empty_response.py#L331-L370).

### Optional protection against repetitive model output

For models that sometimes repeat a phrase until the output limit, use
`engine.with_repetition_guard()` or `runtime.try_with_repetition_guard()?`
before sharing the runtime. This is off by default. Leave it off for tasks
that intentionally produce long exact repetitions.

Kirin checks generated text and reasoning separately. A 2,048-character
window must consist of exact repetitions of a pattern at most 256 Unicode
scalar values long, allowing an incomplete last copy. This requires at
least eight copies. Stream checks advance by 512 characters and use bounded
memory. A settled response is checked at the end of each channel, including
on output limit. Tool arguments, user input and tool results are excluded.

* An interrupted stream receives cancellation. The reported usage still
  counts. Discard previews on `model_repetition_detected`, which can also
  follow a completed attempt when Kirin rejects the settled output.
* Kirin discards the draft and its proposed calls before admission. The
  turn counts against the model and no-progress limits. If work can continue,
  Kirin asks for a different approach without saving the hint to history.
  Pending host corrections, approvals and verification rules still apply.
* A repetitive tool-free finalizer falls back to the built-in stop message.
  History summaries are checked when they return. A repetitive summary
  triggers the built-in fallback without another model call or tool replay.

This draws on the [Hermes Agent stream guard](https://github.com/NousResearch/hermes-agent/blob/b0f071ddd9998a78116cf9cadaceb3826ee70388/agent/repetition_guard.py).
See the [engine tests](crates/kirin-core/tests/engine/repetition.rs) for
interrupted streams, rejected proposals and verified writes.

### Optional read-loop reminders

Call `engine.with_loop_reminders()` or `runtime.try_with_loop_reminders()?`
before sharing the runtime. This works independently of completion gates.
When tools are available and only one or two calls remain, each work
request shows the remaining allowance. Spending the last call leaves
no further ordinary model turn, even if the model turn budget is larger.
Conversely, the last work request with tools available warns that the
model cannot act on new results in another work turn, even with spare
tool calls. This also applies to runs with just one or two model turns.
For example, a host can still require a read followed by a submission
with two calls and two work turns left. A submission rejected by the
completion gate before dispatch costs no tool call. The reminder does not reserve calls or
change any checks. See the [submission test](crates/kirin-core/tests/engine/completion_gate.rs).

If a tool execution has failed and one more error could stop the run,
the tool budget warning also asks the model to review the failure and
avoid repeating side effects. This can happen after the first failure
with `consecutive_errors: 2`. The warning reflects the entire batch.
A later successful execution clears it, even in the same batch. A
cached result leaves it in place. The warning stays out of saved history.

The same reminder tracks the independent `no_progress` limit. For example,
with `no_progress: 2`, after a rejected answer or submission the next
rejection can stop the run even if the host allows more corrections.
A blank reply or a call blocked by a repeat or read limit also counts.
The warning appears after a stall when one step remains, including in
runs without tools. With a limit of one, the first stall can stop the
run before any warning. A successful tool execution clears the warning.
A cache hit leaves it in place.

The next normal request receives one advisory message after three identical
reads, three identical read batches or two laps of a cycle of two to four
reads or batches. A cycle can span responses. For example, a search followed
by a batch of read and search, then another read, can trigger the same hint
as four separate calls. When each lap is one identical batch, the original
three-batch threshold applies. Changing course before the response ends
clears the pending read hint. Continuing the same cycle does not repeat it.
For example, if a batch starts with a search and ends with two passes over
the same two records, repeating the entire batch or continuing to read
just those records in the same order produces no extra reminder.

If the last read came from the engine cache, the cycle reminder explains
that it provides no independent confirmation. For example, three identical
account lookups can represent one observation and two cache hits. Forcing
a fresh final lookup with `requires_fresh_read` removes the cache warning
even when the returned balance is unchanged.

If the cycle ends at a read limit, the same reminder explains whether
the last call is blocked with those arguments or the entire tool has
reached its limit. For example, with `same_call: 3`, the third identical
lookup can use the cache and exhaust the repeat allowance. A fourth
identical lookup would be blocked. A successful lookup reaching a limit
outside a cycle adds no reminder.

Reads with attached `ToolContext` notices still count toward cycles and
failure streaks. A change to a notice counts as a change to the result,
even if the main text stays the same. These reads remain uncached.

When `Toolbox::cache_epoch()` changes, identical results from the previous
data source no longer count toward a cycle. If the source changes mid-batch,
reads from the new source can start a fresh cycle in that same batch.
Reminders reuse the epoch sampled at dispatch. A completion gate with
`with_cache_epoch_tracking()` also checks the scope before the next model
request and drops stale cycle advice. No extra lookups are needed.
Failure streaks, dispatch limits and advice about blocked retries still apply.

When a read batch ends in an error, Kirin checks whether the dispatch guard
would block the last read. The hint distinguishes a limit on those arguments
from a limit on the entire tool. For example, if `read(A)` fails, `read(B)`
succeeds and `read(A)` fails again, the model learns that repeating `read(A)`
is blocked before it spends another turn trying. Two adapter failures can
block the entire tool. Returning similar error text cannot impersonate an
adapter failure. A low configured limit can trigger advice on the first
failure. Successful reads reaching a limit alone do not trigger this advice.

The ordinary failure streak also counts settled errors such as policy
refusals. It triggers advice after two consecutive failures with the same
arguments or three consecutive failures on one tool. A success or a different
tool resets the streak. Kirin sends one failure hint per streak, with one
possible update if the entire tool becomes blocked later. For example, if
two calls with the same arguments fail and two subsequent calls exhaust
the tool's allowance, the update tells the model that changing arguments
can no longer help. A single batch gets at most one hint.

Blank responses and discarded drafts preserve read cycles and failure
streaks. This includes retries after truncation, repetitive output or
reasoning without a public answer. For example, if the model sees a hint
after three identical reads and its answer gets cut off, the retry gets
the recovery instructions without a second copy of the hint. If the model
rejects the input for length, the hint remains available after compaction.
The usual no-progress and tool limits apply.

When the model returns no text, reasoning or calls, the existing retry
gets one reminder to use available evidence and avoid repeating completed
actions. If a task is open or a change still needs verification, the
reminder points to that work before suggesting an answer. For example,
after a failed read-back it asks the model to check the outcome without
repeating the change. Consecutive blanks do not repeat this reminder. Host guidance,
corrections, task reminders and fresh output recovery advice take priority.
For example, if a retry after truncation returns a blank response, the
next request can address the blank while keeping the read-only restriction.
This adds no model calls. See [Hermes Agent's empty response handling](https://github.com/NousResearch/hermes-agent/blob/cae6b4b9f841fe3b7309a45c36e93176ca43a0ab/agent/turn_empty_response.py#L331-L370).

With loop reminders enabled, work requests and partial answers also get a
short status for checks still open in this run. For example, a lost receipt
can leave a required field unavailable. A read that returns an older value
instead reports a mismatch. Neither observation proves the change failed,
so the reminder cautions against repeating it. An unusable read request,
an unavailable read result and an expected value exceeding the limits
have separate explanations. Kirin shows each cause once per request,
updates it on the next check and drops it on success. The status contains
no tool payloads or call IDs and stays out of checkpoint history.

A host correction to an answer or a tool submission clears the read cycle
and failure hints. A tool returning similar error text cannot reset the
detector this way. The correction leaves the execution counters unchanged,
so the tool budget warning can still appear alongside the correction.

The per-run windows hold at most eight read digests and eight batch digests.
They cover ordered tool names, arguments and complete results, including
cache hits and read errors.
Call IDs and assistant prose are ignored. A poll, mutation, control, local
handoff, steering update, toolbox definition change or answer breaks
the sequence. Tracking can restart within the same batch. For example,
after a poll followed by two identical reads, one more identical read in
the next batch triggers a reminder. Reads before the poll do not count
toward that cycle. Dispatch limits still apply across the entire run.
A changed result changes the digest. No arguments are copied into the reminder.
Reminders never force a stop, repeat a tool, alter permissions, change hard
limits or enter persisted history. See the [engine tests](crates/kirin-core/tests/engine/reminders.rs).

The design draws on [DeepSeek Harness advisory reminders](https://github.com/deepseek-ai/deepseek-harness/blob/c66d0951286d8351e85186dc50d660ae2703ba4c/packages/guard/repeat-tool-reminder/README.md),
[Hermes Agent failure tracking and cycle detection](https://github.com/NousResearch/hermes-agent/blob/4d3003d885054a672897301f6320afe2408e0a91/agent/tool_guardrails.py)
and [Pi's turn preparation and continuation hooks](https://github.com/earendil-works/pi/blob/6549fef836a13f6e9e8a073761c809616e5dd19a/packages/agent/src/agent-loop.ts).

## MCP tools

Add connections to the top-level `mcp` list. Only the explicit `tools` allowlist is
exposed. Clean names retain the form `namespace__tool`. Names containing other
characters or exceeding 64 characters are normalized to ASCII letters, digits,
underscores and hyphens, with a 12-hex SHA-256 suffix derived from the JSON-encoded
`[namespace, originalName]` pair. Names depend on the configured namespace, never
the remote server's reported name. The original tool name is preserved on the wire;
colliding public names reject the entire attempted catalog update. Namespaces are
nonblank single-line labels of at most 256 UTF-8 bytes; original tool names are
nonempty and limited to 8192 bytes. A mutation must declare
how its externally observed state is checked; `approval` defaults to `true`.

```json
{
  "transport": "http",
  "name": "notes",
  "url": "http://127.0.0.1:9000/mcp",
  "tools": {
    "get_note": {"kind":"read_only"},
    "set_note": {
      "kind":"mutation",
      "verification": {
        "tool":"notes__get_note",
        "arguments":{"id":{"$args":"/id"}},
        "expected":{"/body":{"$args":"/body"}}
      }
    }
  }
}
```

The sample assumes `get_note` returns `structuredContent` with a `body` field. The
host must choose meaningful verification assertions for its domain. Verification
arguments and expected values support JSON Pointer templates `{"$args":"/path"}`
and `{"$result":"/path"}`. Ordinary literals are unchanged. The engine resolves
`$result` from a successful mutation and checks assertions against a successful
read. Both use the native value, MCP structured content or `{"text":"..."}`
for a text-only result. Errors and missing responses leave `$result` unresolved.
Checks based on `$args` alone can still verify a write after a lost response.
If a successful tool returns JSON `null`, `{"$result":""}` resolves to that
value even after a restart. Pending verifications record this case with
`"result_is_null":true` alongside `"result":null`. Older checkpoints with
an unmarked null cannot distinguish a lost response and keep the binding
unresolved.

Kirin checks references in both the read arguments and expected values
before spending a tool call. If a saved input or receipt lacks a referenced
field, that verification stays pending and other checks can still run.
Each expected value has its own `tool_result_chars` byte budget for the
encoded JSON copied by references. Repeated references in a single assertion
share that budget. Kirin also skips the read if a substitution would exceed
this budget or the JSON nesting limit.

When several checks are pending, Kirin moves each attempted check to the
back of the queue in the checkpoint saved before dispatch. With one read
per run, a mismatch or an interrupted read still gives the next eligible
check a turn on resume. Only a match clears the check. Retrying verification
never repeats the write.

For example, a large receipt can exceed `tool_result_chars` while its structured
value `{"id":"created"}` fits. Kirin can save that value for a read with
`{"id":{"$result":"/id"}}` and verify the write after a restart. The same
encoded byte limit applies separately to the structured value on each side.
Oversized presentations still appear as `TOOL_OUTPUT_TOO_LARGE` in history.
After substitution the complete read arguments must fit the normal
1,000,000-byte JSON limit. An oversized expansion leaves verification
pending without dispatching a read or consuming a tool call. Prefer
references to individual fields over repeating a whole receipt.
See the [verification tests](crates/kirin-core/tests/engine/verification.rs).

Failed or unknown mutation outcomes retain the obligation across restarts. Mutations are
never automatically retried. Read-only transient failures can retry within budget.
Each mutation is verified before dispatching the next call in its batch, including
before another call pauses for approval or local execution. A failed read-back
stops the remaining batch and retains its verification obligation for a later run.
Intermediate read-backs use checkpoint obligations and events while the original
tool batch is unresolved, preserving valid provider message pairing.
An automatic read-back bypasses the engine cache and evicts any older entry
for that tool and arguments, even if the read-back fails. Other entries stay
available. A later request for the same data goes through normal admission
and can provide fresh evidence to the completion gate.
Mark polling reads with `"poll":true` to bypass caching and identical-call limits.

For stdio, use `{"transport":"stdio","name":"notes","command":"/absolute/path/to/server","args":[],"env":{},"tools":{...}}`.
Child processes receive only the explicitly supplied environment, so supply `PATH`
or credentials as needed. For authenticated HTTP MCP use `bearer_env`. HTTP redirects
and transparent session-expiry replay are disabled. Configure a read dependency
before a mutation if the verifier is on another MCP connection.

To expose Kirin to an MCP client:

```sh
kirin mcp --config examples/config.json
```

The configured server advertises `kirin_run`, five committed-session query tools,
and five live-preferred query tools for observation, bulk observation, listing and search.
`kirin_run` arguments use the invocation JSON above and return a structured
`RunResult`. Stdout is reserved for MCP messages. Tools used by
the nested agent may mutate state, so apply the appropriate policy in the outer host.

The query tools use the configured host's principal, tenant and state directory.
Their arguments cannot override that scope or select a filesystem path. Each tool
advertises read-only, non-destructive, idempotent, closed-world annotations. Reads
work while a writer holds a session lease and do not repair or change stored state.
Results use `structuredContent` and the matching JSON text content.

| Tool | Arguments and result |
| --- | --- |
| `kirin_session_observe` | Required `session`. Returns a detached checkpoint with `source: live` for initialized attached sessions or active runs, otherwise `source: durable`. Live reads bypass storage; cold reads recheck attachment before returning. |
| `kirin_session_observe_many` | Required `sessions` (0–1,000 IDs, including duplicates); optional `concurrency` (1–32, default 4). Returns one observation or sanitized per-ID error in first-occurrence order. Known initialized live cuts run before storage; unresolved IDs share one catalog scan and bounded current-head reads. |
| `kirin_session_get` | Required `session`; optional positive `revision`. Returns one checkpoint snapshot; omitted revision reads the durable head. |
| `kirin_session_list` | Optional `filters`, `order`, `after`, `after_created_at_ms`, `limit`. Returns session summaries; default order is `created_newest`, or choose `session_id`. Copy both `next_after` and `next_after_created_at_ms` into the corresponding continuation arguments. |
| `kirin_session_list_live` | The same list arguments, plus optional `live` and `persisted` booleans. Returns live-preferred records with both availability flags, resolving duplicate IDs before filtering and pagination. |
| `kirin_session_search` | Required `text`; optional `filters`, `kinds`, `limit`, `snippet_chars`, `cursor`. Returns the strongest literal-phrase message match per current session. |
| `kirin_session_search_messages` | Required `session` and `text`; optional `kinds`, `limit`, `snippet_chars`, `cursor`. Returns all ranked matching messages in one current checkpoint. |
| `kirin_session_search_live` | The corpus search arguments, plus optional `live` and `persisted` booleans. Searches live-preferred cuts and returns one strongest message per logical session. |
| `kirin_session_search_messages_live` | The message search arguments. Returns ranked matching messages from one detached live-preferred cut. |
| `kirin_session_history` | Required `session`; optional `from_revision`, `through_revision`, `limit`, `cursor`. Returns saved checkpoints in ascending revision order with a pinned upper cut. |

`filters` accepts only `session_ids`, `cwds`, `min_turn`, `max_turn`,
`created_from_ms` and `created_to_ms`, with the same semantics as the offline
session queries above. `kinds` accepts `user`, `assistant`, `tool`, `context` and
`skill_catalog`. Page limits default to 20; list/search accept 1–1,000 and history
accepts 1–100. Search snippets default to 240 characters and accept 1–2,000.
Copy a returned `next_cursor` unchanged into `cursor`, preserving all other query
options. Search continuation rejects changes to its observed corpus; history
continuation excludes later commits. History reads saved revisions, including
pre-compaction content, rather than a complete semantic event log. These tools
query committed storage, except the five live-preferred tools.

`kirin_session_list_live` scans the durable catalog before capturing current initialized
live cuts. Duplicate IDs prefer the live turn/revision; scope, cwd and creation
time must agree, including unknown timestamps. An incompatible overlap or any
catalog error rejects the whole query, even when filters would exclude that ID.
Availability flags describe the observed sources; they do not promise permanent
registration or storage. Uninitialized registrations without a cut are omitted.
This operation scans at most 10,000 durable records in pages of 1,000 and fails
on overflow. It takes no writer lease and makes no global snapshot promise across
storage pages or continuation calls.

The two live search tools use the same bounded `kirin-search` FTS5 engine as
committed search, including message extraction, Unicode tokenization, literal
phrases, ranking and snippets. Corpus search resolves the catalog's exact cold
revisions, rechecks live attachment after each cold read, and applies filters to
the selected cuts. Listing failures or incompatible metadata fail the whole query.
Its cursor binds every observed cut and source flags, including excluded sessions;
message search binds only its exact target. The optional `session_search_cache`
setting described above also applies to these tools; live documents remain in RAM.
A change requires restarting the query.
Cursors cannot cross endpoints or change query options. These are detached cuts,
not one atomic snapshot over the whole corpus.

Exact live message search bypasses storage for an initialized live cut. Its
`persisted: false` means persistence was not consulted; a cold result has
`live: false, persisted: true`. Missing targets return `session_not_found`;
existing targets without matches return an empty page. Both live searches use a
shared pool of four blocking index workers on Tokio, index at most 250,000
messages and 64,000,000 extracted text bytes, and release cancelled reads without cancelling
agent invocations or acquiring writer leases. Search covers current checkpoint
messages; it does not reconstruct a complete semantic event history.

The library provides checked `SessionCorpusQuery`, `SessionRecord` and
`SessionCorpusPage` types and `Runtime::list_session_corpus`. Supplying no catalog
lists current initialized live sources only, with `persisted: false` describing
that query's evidence. Query cancellation drops the catalog read without cancelling
agent runs. Parent/profile metadata and full event-log projections are separate work.

`kirin_session_observe` reads the validated initial checkpoint or the latest
successful commit retained by a session or active run. It excludes tentative model
text and uncommitted transitions. A cut can have revision zero before the first
save; this does not weaken `SessionSnapshot`'s committed-only invariant.
Initialized registered generations retain their cut across idle periods until
exact detachment. Durable create/adopt publishes its validated checkpoint before
creation announcements and retains it through joined cleanup. Binding an adopted
legacy checkpoint for live reads does not rewrite its durable history. Ordinary adapter
registrations use storage until their first run initializes a cut. A detached
older run cannot supply or update a replacement registration's live state.

During initialization, observation returns an already attached cut or waits for
the run's first validated cut or completion. Dropping the query leaves that run
running. Shared-adapter hosts retain live state only for the duration of each run.
Live catalog/search projections and complete semantic event logs remain separate
capabilities.

Rust hosts can use `Runtime::project_sessions(query, reader, project)` for bulk
borrowed projections. `SessionProjectionQuery::try_new` and deserialization check
host identity, every ID, the raw batch size and concurrency before admission.
The synchronous callback receives source, scope and a borrowed checkpoint; each
result retains only its owned output. Duplicate IDs are projected once. Initialized
live cuts run before listing and survive catalog failure; unresolved targets share
one bounded catalog scan. A missing listed checkpoint, foreign scope or changed
immutable metadata rejects only that ID. Successful cold reads recheck live
attachment; failed cold reads settle that ID immediately. Mutable head progress is
allowed. A batch is not an atomic snapshot across sources. Dropping the future
releases pending reads without acquiring writer leases.

`kirin_session_observe_many` returns `sessions` entries with `scope`, `status` and
either `observation` (`fulfilled`) or `error` (`rejected`). Missing IDs use
`session_not_found`; adapter details stay private. Per-ID failures do not set the
whole response's `isError`. The MCP endpoint clones checked checkpoint observations
for transport; generic Rust projections can retain smaller summaries. An empty
batch or an all-live batch does not touch persistence.

Rust hosts use `Runtime::observe_session(session, reader)` with an explicit
`SessionReader` adapter and receive checked `SessionObservation` values. Core
embedders can use `Engine::try_new_observed` and `CheckpointObserver`; callbacks
must return promptly and must not panic. Observations hold no adapter or writer
lease and remain detached across later commits and shutdown.

Session query cancellation is request-scoped: `notifications/cancelled` drops
that query's future while leaving other queries and the connection usable. A
cancelled request sends no late response. Disconnect also releases pending queries
after the MCP SDK's response-drain period (up to five seconds for EOF). Agent runs
retain their existing mutation/read-back completion rules.

`FileStoreReader` runs all five query operations on blocking workers, sharing a
four-worker limit across its clones. Dropping a query cancels queued work, checks
for cancellation between file chunks, directory entries and search documents, and
interrupts active SQLite statements through a progress callback. A running worker
keeps its slot until it exits. An individual OS file operation or JSON decode can
finish before cancellation is observed. These async reads require a Tokio runtime;
using them without one returns a checked error.

Invalid or unknown arguments return JSON-RPC `-32602`. Storage/query failures
return `isError: true` with a stable `code`: `session_not_found`,
`session_conflict`, `session_integrity`, `session_limit_exceeded` or
`session_read_failed`. These responses omit internal paths and error details.
For embedded hosts, `serve_mcp(runtime)` retains the run-only interface;
`serve_mcp_with_sessions(runtime, reader)` adds the explicit `McpSessionQueries`
capability using an adapter that follows the core readers' scope/integrity contracts.

A `kirin_run` call may include `_meta.progressToken` (a string or integer)
to receive standard [MCP progress notifications](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/progress):

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kirin_run","arguments":{"session":"demo","prompt":"Hello"},"_meta":{"progressToken":"demo-progress"}}}
```

Each `notifications/progress` preserves that token, increases `progress` and
provides a human-readable `message`. No token means no progress notifications.
Updates are limited to one per 100 ms per request and coalesce into the latest
observation; skipped progress numbers are expected. They are optional status
updates, not a complete model-fragment stream or a percentage. Fast calls may
finish without a notification. The final structured result remains authoritative.

Notification `_meta["io.github.bokuweb/kirin/event"]` contains the validated engine
event when its JSON is at most 65,536 bytes. Larger events omit their body and set
`_meta["io.github.bokuweb/kirin/eventOmitted"]` to `true`. Model deltas remain
tentative and intermediate events may be replaced; use Rust streaming or HTTP SSE
when ordered fragment delivery is needed. A blocked reader does not stop the run
or its durable commits. Already queued notifications drain before the final MCP
response; no new progress is produced after completion. Standard
`notifications/cancelled` stops request observation and cancels model work while
the runtime retains any required mutation/read-back ownership. The MCP SDK
suppresses a final response for a cancelled request.

Add `--watch-skills` to `run`, `serve` or `mcp` for native observation of configured
skill roots, including optional roots created after startup:

```sh
kirin mcp --config examples/config.json --watch-skills
```

The command retains the observer until shutdown. Native events are coalesced for
50 ms, with a full scan every 500 ms as a fallback. Collection caching remains
disabled: every invocation and engine step still validates the filesystem,
including edits made before a notification arrives. Invalid packages fail that
refresh while retaining the last complete snapshot. Changed active packages
require explicit reactivation; observation does not replace active instructions.
Changing configured root paths requires a restart. `--watch-skills` and
`--watch-mcp` may be used together.

Add `--watch-mcp` to `run`, `serve` or `mcp` to observe the configured JSON file:

```sh
kirin mcp --config examples/config.json --watch-mcp
```

The observer checks every 500 ms and serially applies changes to `mcp` and
`mcp_reconnect`, `mcp_startup`, `mcp_request_timeout_ms` and `mcp_protocols`. Formatting, JSON object key order and changes
only to other settings do not reconnect servers. Host identity, model, skills roots, persistence
and HTTP authentication settings require a restart. Configuration reads are
limited to 1 MB, including at startup. The observer retains the absolute lexical
file path, so atomic file replacement and removal/recreation are supported.
Use atomic replacement to avoid exposing intermediate valid configurations.
Malformed, missing, oversized or invalid configuration and failed required MCP
discovery retain the last published set. Failed bytes are retried without another file edit,
so a temporarily unavailable required server can recover. Changed or added
entries are prepared according to their startup mode before one atomic
publication; unchanged connections remain open. An optional failure may publish
the new configuration with that entry unavailable; a background entry starts
discovery independently.
Effective topology/policy changes invalidate read caches. Reordering the server
array or explicitly stating default recovery policies preserves the cache epoch.
Accepted calls keep their original connections. One snapshot is prepared at a time;
changes made during discovery are sampled on a subsequent poll.
Dropping the command's observer cancels pending discovery and prevents late
publication. Status and failure/recovery transitions go only to stderr, without
configuration content; repeated failures remain quiet until state changes.
Initial startup and observed changes use the same startup modes. Removing a
pending entry cancels its work once its generation has no accepted operations.

## Skills

Set `skill_roots` to directories containing `<name>/SKILL.md` bundles or direct
`.md` files (including a root-level `SKILL.md`). Flat files take their name from
frontmatter, independently of the filename; bundle directories must match their
frontmatter name. Flat skills share their root's `references/` tree, while bundles
use their own `references/` directory. Discovery does not recurse into arbitrary
subdirectories or load files with other extensions. Duplicate names across either
format or explicit custom roots reject the entire scan, as does any malformed direct
`.md` file. Keep unrelated Markdown outside skill roots. The examples include
`examples/skills/generic-research/SKILL.md` and a lazy reference. Discovery supplies
metadata to the model; the body enters system context only after activation through
the invocation's `skills` list or `activate_skill`. `load_skill_reference` requires
an active skill and a registered relative path.

`skill_roots` are required directories. Add `optional_skill_roots` for directories
that may be created after startup, for example `"optional_skill_roots":
[".kirin/skills"]`. Their absence is a complete empty observation; later removal
withdraws their packages on the next successful scan. Other roots still participate
in the same atomic snapshot. An existing malformed package, unreadable directory,
non-directory path or dangling/redirected symlink rejects the scan and preserves
the last complete snapshot. Optional paths reject empty input and parent traversal;
the nearest existing ancestor is resolved once without creating directories.
Relative paths are captured against the startup working directory. Configured root
lists require restart to change; package changes are discovered at invocation/step
refresh without restarting the CLI.

The CLI also discovers these ranked sources by default; lower ranks win when the
same skill name appears in different sources:

| Rank | Source | Directory |
| --- | --- | --- |
| 100 | Project Kirin | `<project>/.kirin/skills` |
| 200 | Project agents | `<project>/.agents/skills` |
| 300 | Custom | `skill_roots` and `optional_skill_roots` |
| 350 | Managed | `managed_skill_store` |
| 400 | User Kirin | `<kirin_home>/skills` |
| 500 | User agents | `<agents_home>/skills` |
| 600 | Bundled | `bundled_skill_root` |

The project is the nearest ancestor of the canonical lookup cwd with a `.git`
file or directory; without one, it is that cwd. Symlinked `.git` markers are
ignored. `kirin_home` and `agents_home` override `KIRIN_HOME` and
`KIRIN_AGENTS_HOME`, respectively, then default to `~/.kirin` and `~/.agents`.
Homes unavailable on the host contribute no user source. Only the user Kirin
source ignores its `.system` child, including native watch bindings.
`bundled_skill_root` overrides `KIRIN_BUNDLED_SKILL_DIR`; no bundled path is
assumed otherwise. All default and bundled directories are optional.

Set `"include_default_skill_roots": false` to use only explicit custom roots,
an explicitly configured bundle and an explicitly configured managed store. Project/user discovery and all environment-derived
roots are then disabled. All paths supplied to discovery reject empty values and
parent traversal and are resolved against startup cwd. Configuration changes require
restart; project boundary and package changes are rechecked at each refresh. The CLI
uses its startup cwd for lookups. `SkillDiscovery::try_new` exposes the same validated,
at-most-64-root plan to embedding hosts, with independent ranked registries for
`SkillLayers`. `SkillFilesystem` automatically resolves a plan for each lookup cwd,
while keeping admitted custom roots, homes and the bundle fixed.

A selected package's invocation policy never exposes a lower-ranked same-name
package. Malformed packages in any participating source fail the complete refresh,
including shadowed sources. The previous complete view remains available, and
modified bodies cannot load under its older digest. `--watch-skills` retains native
watchers for the current project and ranked sources; each watcher has the binding
limits below.

### Managed skill packages

The offline `skills` commands need no model credentials. Package an existing
skill directory, inspect its origin and content digest, then install the exact
reviewed bytes:

```sh
kirin skills pack --directory ./research --provider local --identifier research-v1 > research.json
kirin skills inspect --bundle research.json
kirin skills scan --bundle research.json
kirin skills install --store ./managed-skills --bundle research.json \
  --approve-digest <digest-from-inspect> --expected-revision 0
kirin skills list --store ./managed-skills
```

Review every bundled file before approving its digest. `inspect` prints the
instruction text and per-file sizes/hashes; approval records your decision about
the complete bundle. The declared provider/identifier and all paths/raw bytes are
bound into a full SHA-256 digest. Approval does not authenticate a publisher.
Installation also performs the static scan described below. Packaging rejects links, traversal,
portable-path collisions, duplicate JSON keys, malformed instructions and excessive
file counts/sizes; scripts and binary assets retain their bytes and never execute
during packaging or installation. Packages allow at most 128 files, 1 MB per
file and 2 MB in total; instructions/references retain their stricter runtime
limits. `pack` emits compact JSON so accepted binary bundles fit the bounded
bundle reader.

Set `"managed_skill_store": "./managed-skills"` in the runtime configuration to
register the initialized store at rank 350. Managed content is revalidated at each
invocation/step refresh; updates and removals are visible without restarting. Native
watch events for this store are not required. Existing invocation policy and
explicit reactivation rules still apply.

To update, package the replacement with the same provider/identifier, review its
new digest, and call `install` with the current revision from `list`. Different
recorded origins are rejected. To remove a package:

```sh
kirin skills remove --store ./managed-skills --name research --expected-revision 2
```

Revisions are store-wide optimistic concurrency tokens: competing processes cannot
silently replace each other's state, and identical installs/missing removals are
no-ops. Installation stages immutable content before atomically replacing the
manifest; a staged but unpublished object can be reused after restart. Corrupt
manifests, local modifications and extra package files fail validation. Removal unpublishes
without deleting retained versions; garbage collection is not implemented.

The managed directory and its parents must be locally trusted. Link checks detect
unexpected filesystem entries; they are not an OS sandbox against concurrent
malicious filesystem replacement. GitHub and well-known HTTP catalog search
are available through separate acquisition adapters. Publisher authentication
remains open.

### Static skill scanning

`skills scan --bundle research.json` reports findings, the full package digest,
scanner version, trust level and verdict as JSON without opening a store. CLI
installation always uses community trust, regardless of declared provider or origin.
It checks the approved digest and freshly scans those exact bytes before opening
the store. Safe verdicts proceed; caution requires explicit `--force` as well as
digest approval; dangerous verdicts are blocked even with `--force`. Low/medium
findings are informational and can accompany a safe verdict.

The separate `kirin-skill-guard` crate adapts the pinned Hermes scanner's 134 rules
and contextual handling of comments, denylists and Markdown links/code fences.
It scans every installed UTF-8 file, including unknown extensions and ignore files;
ignore declarations cannot hide installed content. Triple-quoted text exempts
Python docstrings only, never Markdown instructions. CRLF/CR and Unicode/control
line boundaries prevent a preceding comment from masking the following command.
Non-UTF-8 text files fail;
opaque binary assets require caution review and known executable extensions are
dangerous. Scans bound line length/count, findings, regex backtracking, total
checks and elapsed time; errors and exhausted limits reject installation without
returning a partial safe verdict. This heuristic scan is not a guarantee that a
skill is benign and does not replace reviewing all files.

Library hosts explicitly choose validated trust levels through `SkillGuard::try_new`;
its built-in/trusted/community/agent-created policy matches Hermes's 24 combinations.
Reports cannot be deserialized as admission authority. `review` always rescans;
the low-level store accepts explicit digest-approved packages independently, so
library hosts must choose and apply their admission adapter before installation.
See the crate's `LICENSE.hermes` for upstream attribution.

### GitHub skill search

List or search immediate child skills in an explicitly selected repository directory:

```sh
kirin skills search --repository owner/repository --path skills --default-branch
kirin skills search --repository owner/repository --path skills --ref tags/v1.0.0 \
  --query "data science" --limit 20
```

Choose exactly one of `--commit`, `--ref`, or `--default-branch`. The empty query
lists entries; nonempty queries match a case-insensitive substring across name,
description and space-joined tags. Results contain an `address` with repository,
path and immutable commit: pass these fields to `skills fetch` to retrieve exactly
the selected revision. Discovery does not install or execute a skill. Names can
repeat at different paths. Hidden/underscore directories, deeper descendants and
the selected directory's own `SKILL.md` are excluded.

The entire bounded catalog is validated before results are printed, even with a
small result limit. Limits are 256 skills, 24 KB per `SKILL.md`, 2 MB total metadata
and a 20,000-entry / 8 MB tree. Invalid metadata, truncated trees, missing or
corrupt blobs, cancellation and deadline failures return no partial results.
Queries permit up to 1,024 bytes without control characters and limits of 1–100.
The same fixed-origin credentials and retry policy as acquisition apply. Remote
metadata grants no trust; use the review/scan/approval workflow before installation.

Search several registries together with a checked configuration:

```sh
kirin skills search-hub --sources examples/skill-hub-sources.json --query research --limit 10
kirin skills search-hub --sources examples/skill-hub-sources.json --source browse-sh
```

The configuration accepts `lobehub` and `browse_sh` booleans, an optional
`well_known` public index URL, optional `github` settings with `default_taps`
and a `taps` array using the format below, and optional `hermes_index` settings.
At least one source must be enabled. `--source` selects a registry; `--provider`
selects a publisher label and is mutually exclusive with `--source`. GitHub and
the central index support provider labels. Unlabelled registries return no
results for a provider filter.

[skill-hub-index-sources.json](examples/skill-hub-index-sources.json) enables the
public Hermes index with an optional SQLite `cache_path`. `ttl_seconds` defaults
to 21600 (six hours), with an allowed range of 1–86400. Fresh cache entries avoid
HTTP; a failed refresh can reuse older metadata. Future timestamps are ignored.
The `central_index` observation reports remote, fresh-cache or stale-cache origin,
accepted/rejected row counts and cache read/write failures, or unavailable/skipped
status. Cache setup failure makes the index unavailable. Selecting another source
skips index acquisition and cache creation. Index preparation receives half the
command budget, leaving time for direct sources. Network acquisition has its own deadline of at most fifteen seconds;
large local cache decoding and persistence share the preparation budget.

`kirin-skill-hub` bounds discovery to eight concurrent sources and one overall
deadline (`--timeout-ms`, default 30000). The JSON report contains `entries` and
an observation for each configured source: completed with a count, failed,
timed out, or skipped. A failed or slow source leaves other completed results
available. Results merge by identifier, keeping the highest host-assigned trust;
ties retain completion order. Different identifiers with the same name survive.
All CLI adapters assign community trust, including publisher-labelled
entries. GitHub tap failures mark that registry failed; its partial results are
omitted. Queries permit up to 1024 bytes, while `--limit` and
`--per-source-limit` accept 1–100. Catalog adapters filter before their result
limit; direct skills.sh preserves API ranking by slicing before rejecting invalid rows.

Search metadata cannot authorize execution or installation. Inspect a central-index
identifier or explicitly fetch its checked bundle with the same index configuration:

```sh
kirin skills inspect-index --sources examples/skill-hub-index-sources.json --identifier skills-sh/owner/repository/skill
kirin skills fetch-index --sources examples/skill-hub-index-sources.json --identifier skills-sh/owner/repository/skill > skill.json
kirin skills inspect --bundle skill.json
```

Inspection returns local index metadata and its freshness observation, without
GitHub calls. Lookup prefers an exact identifier, then removes one known source
prefix. Acquisition tries the advertised resolved GitHub path before the original
repository/path. Only an absent `SKILL.md` permits fallback; integrity or transport
failures stop acquisition. For unresolved skills.sh rows only, a matching directory
or sole generic/root skill can be located in the pinned repository tree. Each
repository resolves once per acquisition, so fallback cannot mix mutable heads.
The emitted package preserves GitHub origin, commit, name and bytes; index source
labels and aliases never replace package provenance. Fetching does not install.
Metadata-only rows and old caches without acquisition locations remain searchable
but cannot be fetched through this command until refreshed. Both index commands
share one overall `--timeout-ms` budget (default 30000, range 1–300000).
An available central index initially suppresses covered direct registries. A
nonblank query without source/provider filters that misses the index retries
covered registries except GitHub, within eight seconds and the original deadline.
Central-index matching ranks exact names, name prefixes, exact providers, whole
name/provider words, name substrings and other metadata matches; ties preserve
index order. Provider filtering precedes ranking and limits.

The fixed HTTPS index uses the same DNS/redirect guards as the HTTP adapters and
requests identity encoding. Acquisition is bounded to 64 MB and 200,000 rows.
Rows that violate checked metadata bounds are excluded and counted; oversized or
malformed documents fail. Remote trust labels never elevate community trust.
`kirin-skill-index` contains the checked catalog, cache/transport traits and explicit acquisition routing;
`kirin-skill-http` acquires it and `kirin-skill-cache` persists it in a separate
single-slot SQLite database.

Direct skills.sh query search and GitHub acquisition are also available:

```sh
kirin skills search-skills-sh --query "research" --limit 10
kirin skills fetch-skills-sh --identifier skills-sh/owner/repository/skill > skill.json
kirin skills inspect --bundle skill.json
```

Enable `"skills_sh": true` in a `search-hub` sources configuration to include this
API. It requires a nonblank query; empty-query sitemap enumeration is not yet
supported. Search requires no GitHub or model credential. Fetch resolves the
underlying repository once and tries the advertised path, `skills/`,
`.agents/skills/`, then `.claude/skills/`. A pinned-tree directory/sole generic
skill lookup follows when these paths are absent. Only a missing manifest permits
fallback. The package retains its GitHub source, commit, manifest name and bytes
for review; registry metadata never elevates trust or installs instructions.
Fetch emits compact JSON so binary bundles fit the bounded `inspect`, `scan` and
`install` readers.
The legacy `skills.sh/`, `skils-sh/` and `skils.sh/` input prefixes are accepted.
Each search or fetch shares one bounded deadline and cancellation policy.
skills.sh sitemap enumeration, HTML/title-token discovery and authenticated
publisher discovery remain separate work.
Fetched manifests must also pass Kirin's skill validation. Scoped `allowed-tools`
declarations such as `Bash(cargo:*)` are preserved as advisory metadata, with the
host retaining its tool policy. A registry search hit does not guarantee that
the required tools are available or that the package passes all other checks.

ClawHub can be searched, inspected and acquired without model configuration:

```sh
kirin skills search-clawhub --query 'web research' --limit 10
kirin skills catalog-clawhub --max-items 200
kirin skills catalog-clawhub --max-items 0 --catalog-cache .cache/clawhub.sqlite
kirin skills search-clawhub --query 'web research' --catalog-cache .cache/clawhub.sqlite
kirin skills catalog-clawhub --max-items 200 --enrich-owners --owner-budget-ms 10000
kirin skills inspect-clawhub --identifier '@owner/research'
kirin skills fetch-clawhub --identifier '@owner/research' > skill.json
kirin skills inspect --bundle skill.json
```

Bare slugs, `clawhub/@owner/slug` and `owner/skills/slug` are also accepted.
An explicit owner is retained through detail, version lookup, ZIP download and
version-metadata fallback. A conflicting returned owner or slug cannot produce a
package. Version resolution checks `latestVersion.version`, `tags.latest`, then
the first version-list entry. Fetch accepts bounded UTF-8 ZIP members or inline
and guarded raw-URL fallback files. The package keeps its manifest name and a
`clawhub` source identifier containing the requested owner, slug and resolved
version. A registry version is a declared label; the content digest identifies
the acquired bytes. These commands emit metadata or a bundle for the existing
review/install flow. They do not install or activate instructions.

Search tries exact candidates for multiword queries before walking the catalog,
ranks name/slug/description matches, and falls back to the listing search API.
Add `"clawhub": true` to the `search-hub` sources configuration to include it in
cross-registry searches. Add `"clawhub_catalog_cache": ".cache/clawhub.sqlite"`
alongside it to share the same catalog cache with the discovery commands.
The cache setting requires ClawHub to be enabled. Selecting another source or a
provider filter skips opening the ClawHub cache. Paths are checked before any
cache file is created; a selected cache that cannot be initialized fails setup.
Results retain any advertised owner and community trust.

`catalog-clawhub` emits checked entries and a `stop` reason. Its default
`--max-items 200` stops after a whole page reaches that count; `0` requests a full
walk. A positive limit has a twelve-second walk budget; the command's overall
deadline is thirty seconds. Cursor exhaustion is `exhausted`; `limit`, `budget`,
`page_cap`, `repeated_cursor` and `unavailable` identify partial walks. A source
instance caches only exhausted snapshots for six hours. Add `--catalog-cache PATH`
to either discovery command to reuse complete catalog metadata across processes.
Use a separate SQLite file from the GitHub and central-index caches. It retains
at most 64 catalog and search-result rows combined and 64 MiB of serialized
payloads, evicting the oldest observation first. Reopening or reading does not
renew the original observation time. Stale, future-dated and malformed snapshots are cache misses;
partial walks never replace a complete snapshot. Cache read/write failures fall
back to normal discovery, while an invalid cache file fails command setup.
Metadata persistence is optional through the Rust cache adapter as well. Query
keys include the endpoint, trimmed query, requested limit and catalog/listing
search path. Catalog-result hits reuse finalized metadata; listing-result hits
repeat finalization, including current exact-match details. Multiword direct
lookups still precede query-cache reads. Empty catalog-result hits skip the
catalog walk and fall through to listing discovery. Search rows retain the
same six-hour lifetime. Enrichments and executable skill bundles are not cached.
Existing version-one ClawHub databases upgrade atomically to version two,
preserving catalog rows. Older binaries cannot reopen the upgraded database.
Catalogs are bounded to 750 pages, 150,000 checked entries and 64 MiB of retained
text. Search returns at most its
requested limit (1 through 100), even when the cached snapshot is larger.

Catalog page failures retry the same cursor up to five attempts. Interactive
walks wait 500 ms between attempts; full walks back off by 2, 4, 8 and 8 seconds.
A successful page resets the failure count. ZIP downloads retry only HTTP 429,
up to three attempts, using numeric or HTTP-date `Retry-After` (five seconds by
default, truncated to whole seconds and capped at fifteen). Other HTTP/transport
failures use version-file fallback. URL, size and metadata validation failures
remain errors. The operation deadline and cancellation also bound retry waits.

Optional `--enrich-owners` returns an owner-enrichment report containing the
checked `catalog`, `eligible`, `processed`, `enriched` and `stop` fields. Existing
owners are preserved. `--owner-workers` defaults to 30 (1 through 30), and
`--owner-budget-ms` defaults to 10000 (1 through 119000). These options require
`--enrich-owners` and are checked before networking. The catalog walk keeps its
thirty-second deadline; enrichment has a separate 120-second source deadline.
A budget stop returns completed work; cancellation or source deadline returns
an error. The input catalog and complete-catalog cache remain unchanged.

Owner lookups make at most three attempts, retrying 429, 5xx and transport
failures with 2/4-second backoff. For 429, a valid `Retry-After` overrides the
backoff, retaining fractional seconds and waits longer than fifteen seconds
within the operation budget. Other 4xx and missing/malformed owner payloads do
not retry. Unsafe redirects, oversized bodies, invalid owner handles and
conflicting slugs remain errors. Fifty consecutive missing owners stop new
admissions; success resets the count. At most the configured worker count is
in flight, and stopping drops pending requests and backoff waits. The result
preserves catalog order and its original pagination stop reason.

Persistent owner-enriched snapshots remain separate work. ClawHub tests use
local HTTP fixtures; live ClawHub availability and model execution are unverified.

Search several explicitly configured repositories with a JSON tap array:

```json
[
  {
    "revision": {
      "kind": "reference",
      "address": {"repository": "owner/repository", "path": "skills", "reference": null}
    },
    "bucket": "science"
  },
  {
    "revision": {
      "kind": "reference",
      "address": {"repository": "openai/skills", "path": "skills/.curated", "reference": "main"}
    }
  }
]
```

```sh
kirin skills search-taps --taps taps.json --query research --limit 20
kirin skills search-taps --taps taps.json --provider OpenAI
kirin skills search-taps --default-taps --provider OpenAI
kirin skills search-taps --default-taps --taps extra-taps.json --query research
kirin skills search-taps --default-taps --cache ./catalog.sqlite --query research
```

A tap can use `kind: "commit"` with a validated immutable address containing
`commit` instead of `reference`. Reference `null` explicitly selects the default
branch. Configuration permits 1–32 taps and at most 128 KB; category labels and
provider inputs permit at most 128 bytes without control characters. Categories
must be nonblank. Configuration is validated before reading API credentials.

`--default-taps` selects 24 bundled directories from the pinned Hermes catalog
(see [parity evidence](docs/parity.md#bundled-github-taps-and-shared-immutable-trees)).
They cover OpenAI, Anthropic, HuggingFace, NVIDIA, gstack and two science repositories.
When combined with `--taps`, defaults come first and the file supplies up to eight
additional taps. An empty extra array is accepted with defaults. Without
`--default-taps`, the file remains the complete explicit list. One selection is
required; neither mode installs or executes skills.

Search preserves tap order, matches metadata, deduplicates by repository/path,
then applies the global limit. The first matching observation wins, including its
commit and category; identical names at different paths remain distinct. Successful
reference resolutions, immutable repository trees and directory catalogs are reused
within one search. Each directory still validates its own scope and metadata.
Without `--cache`, later calls resolve fresh heads. All reads share one deadline;
cancellation or deadline failure prints no report.

Both search commands accept `--cache PATH` for optional SQLite persistence with a
one-hour lifetime, including the expiry second. Warm searches reuse complete
catalog metadata across processes without reading the branch head, tree or blobs.
Omit `--cache` to request fresh metadata. A cached reference therefore describes
its recorded immutable commit until expiry; it does not promise the current head.
Keys separate the API endpoint, credential identity and complete tap selector.
Credentials and skill instruction bodies are not stored in this cache.

The `kirin-skill-cache` adapter validates its path/database identity and TTL through
`SqliteCatalogCache::try_new`, rejecting altered version-one schemas and added
objects such as triggers; library TTLs permit 1–86,400 whole seconds.
Checked catalog deserialization validates metadata, membership and immutable
addresses again. Expired, future-dated, malformed or mismatched rows are misses;
runtime read/write failures fall back to remote discovery. An invalid cache database
or path fails explicit CLI setup. Transactions bound stored metadata to 64 catalogs
and 64 MiB, with a 16 MiB per-catalog cap. Fetching, update checks, review and
installation continue to use their existing adapters and checks.

`--provider` trims spaces and ignores case, using fixed repository mappings for
OpenAI, Anthropic, HuggingFace, NVIDIA, VoltAgent, gstack and MiniMax. Other provider
names select no taps. Filtering happens before network I/O. A provider label grants
no trust. A root `skills.sh.json` at the same immutable commit can supply category
labels through `groupings: [{"title": "Tools", "skills": ["research"]}]`.
The first grouping for a member wins; the skill name takes precedence over its
directory name, then the tap's optional `bucket`. Sidecars are regular blobs,
hash/size checked, at most 128 KB and included in the 2 MB metadata budget. Missing
or malformed JSON uses the bucket fallback; invalid labels or failed integrity
checks reject that tap. Categories and provider labels are display metadata and
are not included in the text query.

`search-taps` returns `entries` and one `observations` item per configured tap:
`observed` with its pinned directory address and catalog count, `skipped_provider`,
or `failed`. Failed taps contribute no entries; the command can succeed with a
partial or empty result, so clients must inspect observations. Server error bodies
and credentials are excluded. The single-repository `search` command still rejects
the whole operation on a catalog failure. Additional registries remain work.
Category labels are display metadata in the
inspected upstream GitHub/unified search and CLI browse paths; those paths do not
provide a category search filter.

### GitHub skill acquisition

Fetch a repository directory at a full lowercase commit SHA, then use the same
inspection and explicit digest approval workflow as local packages:

```sh
kirin skills fetch --repository owner/repository --path skills/research \
  --commit <40-character-commit-sha> > research.json
kirin skills inspect --bundle research.json
kirin skills scan --bundle research.json
kirin skills install --store ./managed-skills --bundle research.json \
  --approve-digest <digest-from-inspect> --expected-revision 0
```

Omit `--path` for a repository-root skill. Choose exactly one revision selector:
`--commit` requires a full lowercase commit SHA; `--ref` accepts a branch or tag;
`--default-branch` selects the repository default. For example:

```sh
kirin skills fetch --repository owner/repository --path skills/research \
  --ref heads/feature/research > research.json
kirin skills fetch --repository owner/repository --path skills/research \
  --ref tags/v1.0.0 > research.json
kirin skills fetch --repository owner/repository --path skills/research \
  --default-branch > research.json
```

Mutable references are resolved once to a validated immutable commit before any
tree/blob reads. A later branch or tag change cannot mix package versions. The
library exposes checked `GitHubSkillRef` inputs, `resolve` for inspecting an
immutable address, and `fetch_ref` for resolving and downloading in one operation.
Reference resolution shares the total acquisition deadline, cancellation and
read-only retry policy. Invalid or missing references fail without falling back
to the default branch. Installation records the observed commit and repository/path;
subsequent `check-updates` checks the default branch, including packages initially
fetched from a named branch or tag.

`KIRIN_GITHUB_TOKEN` optionally supplies a GitHub API credential; it is sent only
to the fixed HTTPS API origin. Redirects and response-provided download URLs are
not followed. Acquisition has a 120-second total deadline and 20-second request
deadlines, and the library accepts a cancellation token. No partial bundle is
written to stdout or installed when acquisition fails. Read-only API requests
retry at most three attempts after transport/body failures, 5xx, 429 or a 403
with exhausted quota or `Retry-After`. Ordinary failures wait 1 then 2 seconds;
rate limits honor `Retry-After` (seconds or HTTP date), then quota reset time,
otherwise at least 60 seconds. A server delay over 60 seconds or a malformed
delay stops retries instead of shortening the server's requested wait. Both
backoff and requests remain inside the total deadline and cancellation scope.
An observed rate limit also gates later calls on the same client, including
calls after cancellation. Uninterpretable rate-limit delays disable that client
until it is recreated; long valid delays retain their full monotonic cooldown.
Ordinary authorization/permission failures, redirects and invalid package
contents stop immediately; retries keep the same URL, credential and pinned Git object.

The adapter requires a complete recursive Git tree, rejects links/submodules in
the selected directory and its ancestors, checks file count/size limits before
blob downloads, and verifies each raw blob against its Git object hash and declared
size. Tree responses are limited to 8 MB and 20,000 entries; oversized repositories
fail explicitly. Package limits and portable path rules still apply. All files
come from the selected commit's tree; scripts and binary assets remain inert.

The repository/path remains the stable update origin, while the immutable commit
is stored separately in version-2 package metadata and included in its SHA-256
approval digest. Version-1 offline bundles remain readable without changing their
digests. Identical files at different commits require fresh approval and create a
new installed version. `inspect` reports the source revision; the exact package
metadata is retained in the immutable store object.

Check installed GitHub packages against their recorded repository's default branch:

```sh
kirin skills check-updates --store ./managed-skills > updates.json
kirin skills check-updates --store ./managed-skills --name research
jq -c '.updates[] | select(.name == "research" and .status == "update_available") | .bundle' \
  updates.json > research-update.json
kirin skills inspect --bundle research-update.json
kirin skills scan --bundle research-update.json
kirin skills install --store ./managed-skills --bundle research-update.json \
  --approve-digest <digest-from-inspect> --expected-revision <store_revision-from-updates>
```

A check returns `up_to_date`, `update_available` or `unavailable` per selected
package and captures one `store_revision`. It never installs or executes content.
An available update includes the complete candidate bundle for ordinary review,
scan, digest approval and installation. Concurrent writes can invalidate the
captured revision; list and review again after a conflict. The store lock is
released before network work.

Each repository's default-branch commit is resolved once per check. An exact
recorded commit skips file downloads; otherwise all files are fetched from that
immutable commit and compared by path and bytes. Equal content at another commit
is `up_to_date`, even though its approval digest differs. Only canonical recorded
GitHub origins are queried. Unsupported origins, malformed probes and acquisition
failures yield `unavailable` without trying other providers. Corrupt installed
state, cancellation, the total 120-second deadline or report-limit exhaustion
reject the entire check without a partial report. Reports are limited to 64 rows
and 8 MB of raw candidate bytes; request and acquisition bounds also apply.
`--name` filters a package; an unknown valid name yields an empty report.

Git object checks bind downloaded bytes to API metadata. They do not authenticate
a publisher or make a malware verdict, and no source name automatically grants
trust. Signed provenance, scheduled update installation and additional
registries remain open. Acquired packages require the
same host review as local packages.

### Well-known HTTP skill acquisition

Sites can advertise bundles in `/.well-known/skills/index.json`:

```json
{"skills":[{"name":"research","description":"Research a topic",
  "files":["SKILL.md","references/guide.md","assets/example.bin"]}]}
```

The files live below `/.well-known/skills/research/`. Omitted or empty `files`
means just `SKILL.md`. List metadata, download a checked bundle, then use the
same review and approval workflow:

```sh
kirin skills search-http --url https://skills.example.org --limit 10
kirin skills fetch-http --url https://skills.example.org --name research > research.json
kirin skills inspect --bundle research.json
kirin skills scan --bundle research.json
kirin skills install --store ./managed-skills --bundle research.json \
  --approve-digest <digest-from-inspect> --expected-revision 0
```

`--url` also accepts a site prefix or an explicit `index.json` URL. Discovery
fetches only that index. Every acquisition reads a fresh index, checks all names
and file paths before requesting files, then validates the complete package.
Duplicate names/paths, portable path collisions, invalid instruction metadata,
missing files and a frontmatter name differing from the requested name fail
acquisition. Binary assets retain their exact bytes; no files execute.

The `kirin-skill-http` crate exposes checked `WellKnownIndex`, `WellKnownSkill`
and `WellKnownEntry` types. Operations have a shared deadline and cancellation
token. Catalogs are limited to 1 MB and 1,000 entries; `--limit` accepts 1–100.
Package/file/reference limits are the same as local packages. HTTP(S) URLs must
have no credentials; index selectors also reject query strings, fragments and
ambiguous encoded/dot paths. Each origin's DNS answers must all be public
unicast addresses and are pinned for that operation. Ambient proxies and
automatic retries are disabled. At most five redirects are followed, with
each target rechecked; HTTPS cannot redirect to plaintext HTTP.

This is a mutable registry: content can change between downloads. The approved
digest records the exact observed origin, paths and bytes; no immutable upstream
revision or authenticated publisher is inferred. There is no automatic install
or well-known update scheduler. Additional registry protocols remain separate work.

### LobeHub community agents

Search or inspect the official LobeHub catalog and convert an agent's system
prompt into a checked `SKILL.md` package:

```sh
kirin skills search-lobehub --query research --limit 10
kirin skills inspect-lobehub --identifier lobehub/research
kirin skills fetch-lobehub --identifier lobehub/research > research.json
kirin skills inspect --bundle research.json
kirin skills scan --bundle research.json
kirin skills install --store ./managed-skills --bundle research.json \
  --approve-digest <digest-from-inspect> --expected-revision 0
```

Identifiers accept a portable skill slug with an optional `lobehub/` prefix.
The fixed source is `https://chat-agents.lobehub.com/`; no model configuration
or credentials are required. Search matches title, description and tags without
case sensitivity, preserves catalog order and previews 200 Unicode characters.
Inspect returns the full description, or JSON `null` when the name is absent.
Each operation reads fresh HTTP data. Catalogs are limited to 16 MB and 20,000
entries, queries to 4,096 bytes and results to 1–100. Every catalog entry is
validated before filtering, including entries beyond the result limit;
duplicate or unsafe identifiers and malformed metadata reject the catalog.

Fetch reads only the requested agent JSON (1 MB maximum), requires its
identifier to match the requested slug, preserves the title, description and
system role in the instruction body, and uses the first 500 Unicode characters
of the description for frontmatter. YAML is serialized safely, retaining tags
as a sequence. An absent or empty system role becomes an explicit placeholder;
an empty description or an oversized generated skill fails package validation.
The same public DNS pinning, redirect checks, cancellation and 30-second CLI
deadline used by other HTTP skill sources apply. Fetch does not install or
execute the result. The recorded `lobehub` origin and exact reviewed digest
identify observed content; publisher identity is not authenticated. Live registry
availability and live model inference are outside the controlled tests.

### browse.sh browser skills

Search the official browse.sh community catalog and acquire a site's `SKILL.md`
through its advertised content URL:

```sh
kirin skills search-browse-sh --query research --limit 10
kirin skills inspect-browse-sh --identifier browse-sh/example.org/research-abc
kirin skills fetch-browse-sh --identifier browse-sh/example.org/research-abc > research.json
kirin skills inspect --bundle research.json
kirin skills scan --bundle research.json
kirin skills install --store ./managed-skills --bundle research.json \
  --approve-digest <digest-from-inspect> --expected-revision 0
```

Replace the illustrative identifier with a slug returned by search. Identifiers
accept an optional `browse-sh/` prefix and checked slash-separated portable
segments. Every operation reads the catalog at `https://browse.sh/api/skills`
without model configuration or credentials. Search matches name, title,
description, hostname, category and tags without case sensitivity, preserves
catalog order and accepts 1–100 results. Search and inspect preview descriptions
at 1,024 Unicode characters. Missing descriptions use the title or name for
display; matching uses the original search fields. Inspect and fetch return JSON
`null` for absent slugs.

The whole catalog is checked before filtering: unsafe or duplicate slugs,
nonportable names and malformed metadata reject acquisition. Catalogs are
limited to 16 MB and 20,000 entries, queries to 4,096 bytes and detail JSON to
1 MB. Fetch requests `/api/skills/{slug}`, then downloads `skillMdUrl`, preserving
the exact bytes as the package's only `SKILL.md`. If that field is absent or
null, only a `sourceUrl` on the exact host `raw.githubusercontent.com` is accepted
as a fallback. Invalid supplied URLs fail; GitHub HTML pages are not converted.
The body must fit the checked skill's 24,000-byte limit, contain valid metadata
and have the advertised skill name.

Public DNS pinning, bounded redirects, HTTPS downgrade rejection, cancellation
and the 30-second CLI deadline apply across the complete operation. Acquisition
does not execute instructions. Registry hints about proxies or recommended
methods are metadata only. Review binds the `browse-sh` origin, canonical slug
and exact observed bytes; no publisher authentication or immutable upstream
revision is inferred. Updating an installed name from another origin is rejected;
changing its origin requires explicit removal first.

### Direct Markdown URL acquisition

A standalone public HTTP(S) Markdown URL can use the same package review flow:

```sh
kirin skills inspect-url --url https://skills.example.org/research/SKILL.md
kirin skills fetch-url --url https://skills.example.org/research/SKILL.md > research.json
kirin skills inspect --bundle research.json
kirin skills scan --bundle research.json
```

Inspection downloads only the Markdown and reports its validated name,
description and explicit support-file paths. Fetch reads the Markdown again,
then downloads only those paths. References in the five directories
`references/`, `templates/`, `scripts/`, `assets/` and `examples/`, plus explicit
same-directory Markdown links such as `[Format](./FORMAT.md)`, are recognized.
Query/fragment suffixes are removed from support references and percent-encoded
paths are decoded before validation. Duplicate references are fetched once.
Globs, prose placeholders, external links and links outside the skill directory
are ignored. There is no directory enumeration or recursive dependency fetch.

Missing support files (HTTP 404/410) are omitted and reported on stderr; stdout
remains a compact package JSON accepted by `inspect`, `scan` and `install`.
Other HTTP failures, incomplete bodies, unsafe paths, portable path collisions
and size overflow fail the entire acquisition. The default fetch requires valid
skill frontmatter and preserves every byte, including binary assets. No
downloaded files execute.

For instructions without valid naming metadata, acquire a separate draft and
finalize it offline before reviewing the package:

```sh
kirin skills fetch-url --draft --url https://skills.example.org/SKILL.md > draft.json
kirin skills name-url-draft --draft draft.json --name research > research.json
kirin skills inspect --bundle research.json
kirin skills scan --bundle research.json
```

Drafts retain the original instructions and fetched assets. They cannot be
installed as packages. Finalization prefers a valid frontmatter name, then the
URL filename (or parent of `SKILL.md`); otherwise `--name` is required. Names
start with a lowercase ASCII letter, contain lowercase letters, digits and
single hyphens, and fit in 64 bytes. Generic names such as `skill`, `readme`,
`index` and `unnamed-skill` require an explicit useful name.

When the selected name matches valid instructions and no description override
is given, finalization preserves every byte. When metadata must change, it
rewrites the YAML header, retains unknown fields and the body,
and supplies `Imported Markdown instructions.` only when the description is
absent. Use `--description` to supply a different description. Malformed YAML,
an empty body, invalid remaining metadata or size overflow still fails. The
original draft stays unchanged and no network request is made. Review and
approve the **final package digest**, which includes any metadata changes.

Library hosts use checked `UrlSkill`, `UrlEntry`, `UrlDraft`, `UrlFetch` and `UrlSource` in
`kirin-skill-http`. `UrlFetch::missing` makes missing support paths explicit.
`UrlSource::fetch_draft` acquires raw drafts, `UrlDraft::read_json` loads bounded
saved drafts, and `UrlDraft::finalize` creates checked packages offline.
Every constructor and deserialization validates its complete value. Root URLs
may include a query, and their path must end in `.md` (case insensitive).
Well-known URLs use the separate index adapter. The HTTP transport has the same
public-DNS pinning, redirect, deadline and cancellation rules as the well-known
adapter. Instructions are capped at 24 KB, references at 32 KB, other files at
1 MB, and the complete declared package at 128 files / 2 MB. Support URLs are
relative to the original selected Markdown URL, even if the root redirects.
The origin is recorded as a mutable `url` source; the approved digest binds the
observed origin, file paths and bytes rather than an upstream revision.

### Activation and refresh

Before each normal model step, the engine publishes changed model-invocable
skill summaries as a durable checked `Message` with `MessageData::SkillCatalog`. Non-model consumers read
its validated `entries` rather than parse prompt text. Model adapters render it
as a user-role catalog, with XML text escaping and normalized descriptions capped
at 500 UTF-16 units. Truncation preserves complete Unicode scalars.
Unchanged entries, including body-only changes, produce no new catalog.
Removing every available skill publishes an empty replacement. Publication
history survives checkpoint reload and compaction; when compaction removes the
visible catalog, the next normal step republishes it as a replacement.
Catalogs contain summaries only and never load package bodies. Existing system
metadata is replaced by these durable publications; active instructions retain
their system-context placement. Legacy checkpoints default to unpublished.
An incomplete provider observation lets the model step proceed without
publishing partial or last-complete summaries. Available current candidates can
still be selected, and unchanged active skills can resume after validation. A
complete refresh can publish again, including after history pruning. Hiding the loader still
withdraws a previously published catalog without querying providers.

Hosts can implement `Toolbox::control_visible(HarnessControl)` to hide individual
harness controls in that adapter's context; the default exposes all applicable
controls. Hiding `ActivateSkill` withdraws an already published catalog with an
empty replacement. Without active skills or user-requested selection/gesture
resolution, a hidden loader does not query skill metadata or bodies. Restoring
it republishes the current summaries. The request's tools and
catalog use the same visibility observation, and dispatch checks visibility again
before admitting a control call; admitted calls may finish after a later change.
The harness's task-tool guidance is included only when that tool is offered.
Explicit user skill selection remains independent;
retained active instructions still undergo refresh and policy checks. These are
host adapter decisions, unavailable as invocation data. Adapter catalogs cannot
register reserved harness names.

Rust hosts can compose native tools with `ScopedRuntime::try_tool_registry(capacity)`
for 1–256 entries.
`RuntimeScope::register_tool` publishes a checked, fixed `ToolSpec` and an executing
`Arc<dyn Toolbox>`. `registry.view(&scope)` supplies the caller's `ScopedToolbox`.
Inherited tools use nearest-layer shadows; exact-layer tools are overlaid last.
`ToolRestriction::try_new(allow, deny)` creates a validated name filter, and
`scope.restrict_tools(&registry, restriction)` intersects it with all filters in
the current ancestry. Deny wins. Filters apply to inherited tools; a scope's own
tools are exempt. A parent's own tool is inherited, and therefore filtered, in a
child. Empty allow hides all inherited tools, while empty deny changes nothing.
Omitting both lists, unknown inherited names, own-only names and global filters
are rejected before publication. `run_code` is reserved; the four harness control
names are implicit global capabilities that filters can hide but adapters cannot
shadow. JSON deserialization uses the same validation as `try_new`.

Registrations belong to their runtime owner and support exact, idempotent disposal;
dropping the receipt does not unregister a contribution. Closing the owner or
dropping its last clone removes its tools, filters, guards, pre-policies and wrappers. Views share the
runtime's skills/resource
ancestry and follow parent rebinding; the host must start a fresh session after a
parent change to avoid retaining old-parent context. Registry capacity counts all
tools, filters, guards, pre-policies and wrappers, including hidden entries. Visible backend guidance is
included once per adapter. Route changes and backend cache epochs invalidate read results;
full current backend definitions are checked before dispatch and cache admission.
An admitted call pins its selected adapter and can finish after removal or closure;
owner teardown does not join tool calls. Post-policy hooks, PTC and result spill
remain separate host concerns. These are library APIs, not model arguments or
CLI configuration.

Hosts can add monotonic execution policy with
`scope.guard_tools(&registry, Arc<dyn ToolGuard>)`. A guard receives an immutable
`ToolCall` and returns `Option<ToolDenial>`; closures with the same signature also
implement the trait. `ToolDenial::try_new(reason)` accepts a nonblank single-line
reason of at most 1,024 UTF-8 bytes, and deserialization validates the same bounds.
Global guards run first, then ancestors farthest first, then the current layer,
in registration order. The first denial wins; later guards cannot allow it again.
Unlike presentation filters, guards also apply to the current layer's own tools.
A guard's registration receipt and owner have the same exact disposal semantics
as tool registrations. Guards leave the model-visible catalog unchanged.

`Toolbox::check_call` is the synchronous policy-admission hook. Engine calls it
before approvals, harness controls, local tool handoff and cached-result admission.
The default checked dispatch and scoped adapter recheck it before external
execution; custom adapters overriding `execute_checked` must enforce their own
policy there as well. Guards must be prompt and side-effect-free because one call
can be checked more than once. Scoped guards run without topology/registry locks;
a guard panic becomes a generic denial without exposing panic text. A rejection
before external dispatch is recorded as `TOOL_DENIED`, without a phantom mutation
or verification obligation. Admitted calls may finish after later policy changes,
and an admission snapshot retains its guard set despite concurrent removal.
These guards do not implement the general pre/around/post middleware pipeline.

`scope.wrap_tools(&registry, Arc<dyn ToolMiddleware>)` adds trusted host middleware
around external dispatch. Visible global, ancestor and own wrappers run in
registration order. Each receives immutable call data and a registry-minted
`ToolNext` tied to that admission's exact route and wrapper snapshot. `next.run()`
consumes the next remaining wrapper; repeated delegation after exhaustion calls
the captured backend again. It does not restart inner wrappers, so mandatory
policy belongs in guards, which run before any wrapper can short-circuit.

`next.run_with_cancellation(token)` adds a deadline or other cancellation source
without detaching caller cancellation. Cancellation signals delegated work and
waits for it to settle. Wrappers must observe cancellation, await their delegated
work, and avoid dropping in-flight futures or detaching tasks. A successful
wrapper result after caller cancellation becomes `Cancelled`; a result bearing
additional contexts becomes a cancellation error retaining those contexts. Error
feedback is preserved. Panics become generic adapter failures. Returning `ToolDenied`,
`ToolDefinitionChanged` or `ToolCancelledBeforeDispatch` after invoking a body cannot erase its durable mutation
verification obligation. Cached reads and harness controls do not run wrappers.
This is the around-dispatch portion of the pipeline. Native definition-owned
output contracts and separate producer contexts are described below.


`scope.before_tools(&registry, Arc<dyn ToolPrePolicy>)` adds asynchronous admission
before guards and wrappers. Visible listeners run in registration order and return
`ToolPreDecision::{Allow, Deny, Cancel, Ask}`. Their immutable `ToolPreNext` uses a
shared cursor; exhausted delegation allows. Mandatory restrictions belong in
`ToolGuard`, since outer pre-policies can replace a delegated decision.

`ToolApprovalRequest::try_new(reason, display_reason)` validates bounded reasons
and locale tags; nonempty translations require an English fallback. JSON decoding
runs the same validation. `try_tool_registry_with_approval(capacity, adapter)`
binds one trusted `ToolApproval` channel to the registry. Each ask receives the
exact call, scope, request and cancellation token; `AllowedOnce` grants only this
execution. Missing channels, global calls without an agent scope, rejection and
unavailable approval fail closed. Approval does not bypass guards.

Pre-policies and approval adapters must settle owned work when cancelled and must
not perform tool effects themselves. Admitted calls retain their exact route and
policy snapshot across removal and parent changes. Errors and panics become a
redacted denial. An explicit pre-policy cancellation becomes
`ToolCancelledBeforeDispatch`; Engine records `CANCELLED` without a phantom
mutation or verification obligation. Cache hits, controls and local handoff do not
run asynchronous pre-policies; use synchronous guards for those admission paths.
These APIs cover native pre-execute admission and per-call approval. The complete
upstream execution context remains comparison work; post decisions follow below.


`NativeTool::try_new(definition, body, output)` pairs an immutable external tool
with `ToolValueExecutor` and `ToolOutput` adapters. The definition must have an
output schema. Register it using `scope.register_value_tool(&registry, tool)` to
normalize both body values and middleware-authored successes through that exact
captured contract. Existing `register_tool` adapters retain their original MCP or
host result behavior.

The body returns an owned JSON value, including arrays, scalars or explicit null.
The runtime checks its size/depth and output schema before calling the pure
`output.render(arguments, value)`. `ToolPresentation::try_new(content, meta,
model_text)` checks the presentation before construction. `ToolResult.value`
retains canonical data separately from content and optional `meta`; it cannot
coexist with MCP `structuredContent` or an error. `data()` and Engine verification
use this value. Explicit null values/metadata survive checkpoint serialization.
Native values and metadata are each limited to 2,000,000 serialized JSON bytes and
64 nesting edges. MCP structured content remains object-only.

An untouched cloned body result is already canonical for that dispatch and is
not rendered again. Reconstructing a result, returning one from another dispatch,
or short-circuiting with an authored success requires a `value`; the captured
contract validates and renders it again, replacing authored content, metadata and
model text. The opaque canonical identity is never serialized. Errors preserve
checked wrapper feedback. Body, validation and projection failures become
redacted error results and retain any durable mutation verification obligation.

`scope.after_tools(&registry, policy)` owns a `ToolPostPolicy` over the normalized
result after dispatch middleware. Visible listeners run in registration order.
Every listener sees the same immutable call/result; `ToolPostNext::run()` consumes
the remaining waterfall and defaults to accept. Only the final decision is applied.
`ToolPostDecision::try_accept(content, value)` can replace content or the native
value, never both. Content replacement preserves canonical data/metadata and clears
a stale model projection; value replacement validates and renders through the
captured native output contract. Explicit null is a replacement. Failed results
cannot become successful by replacing their value, and legacy routes cannot gain
a native output contract through a policy. `try_block(feedback)` returns an error
with only that feedback. Constructor and JSON decoding enforce the same rules;
replacement JSON is bounded to 2,000,000 serialized bytes and 64 nesting edges.

Errors/panics in post policies become redacted tool errors. They cannot claim a
pre-dispatch denial or erase an executed mutation's durable verification. Admitted
calls retain the captured policies/output contract across disposal or replacement.
When the owning future is awaited, cancellation waits for post callbacks to settle,
then cancels a successful outcome; a blocked/error result remains an error. Host
callbacks must cooperate and settle their work. Outer Engine deadlines or callers
that drop the future cannot guarantee callback settlement. Cache hits and harness
controls do not enter this external pipeline; policy changes advance cache epochs.

`ToolContext::try_new` checks immutable IDs, producer source metadata and content
blocks. `ToolResult::try_with_contexts`, `ToolPresentation::try_with_contexts` and
`ToolPostDecision::try_with_contexts` attach them without embedding notifications
inside model-facing tool output. Accepted results combine body contexts followed
by policy contexts; blocked results retain only the blocking decision's contexts.
Cancellation after awaited settlement preserves generated contexts on an error
result. Context-bearing reads bypass the result cache. Oversized tool output becomes an
error while retaining its separate contexts.

Engine queues contexts durably until every result in the current tool batch has
settled, then appends separate checked `MessageData::ToolContext` user messages in FIFO order.
FileStore reopen and interrupted-tool repair preserve this ordering. Checked
contexts retain extensible producer metadata and blocks, bounded to 256 blocks,
2,000,000 encoded bytes and 64 JSON nesting edges per block/source. Each attached
context list is limited to 256 entries and 2,000,000 encoded bytes. Notice and
snapshot forms have additional shape validation. Both bundled model protocols
render text contexts as user content; unsupported rich blocks return an explicit
adapter error. Host adapters can inspect their original checked representation.
Session search indexes visible text blocks and excludes producer metadata.

Native output adapters can override `ToolOutput::finalize_content` to replace
model-facing blocks once after post policies, including failures that bypass
those policies. The admitted definition retains its finalizer across registration
replacement or disposal. Returning `None` preserves the checked result; replacing
content clears `model_text` and preserves values, metadata, contexts and turn
control. A panic, adapter error or invalid block becomes a redacted checked
failure. Typed dispatch errors retain their original cause through
`ToolFailurePresentation`, so content changes cannot erase mutation verification
or disable read retries.

`ToolOutput::project_content` prepares model-facing content once before post
policies. It receives the normalized body or wrapper result, including checked
pre-policy/guard rejections and cancellation after admission. `None` preserves
identity and `model_text`; replacement preserves canonical data, metadata, contexts
and turn control while clearing `model_text`. Post-policy content or value
replacement is authoritative and does not project again. Projection failure skips
post policies, clears success data and control, and still reaches finalization.
Pre-policy callback exceptions, wrapper pipeline failures, stale definitions and
cancellation before admission bypass projection and post policies. Typed failure
causes survive presentation changes.

Every admitted dispatch captures a checked, immutable `ToolExecution` before
argument-schema checks and policies. `ToolRunContext::execution()`, policy and
middleware `next.execution()`, and the optional `ToolOutput::project_execution`
and `finalize_execution` hooks share that snapshot. It contains the call, the
captured visible tool definition, the caller's composition scope, the root call
ID and the immediate parent's opaque token (absent on a root). Standalone
native execution has no scope; a global routing view has an empty scope. The
scope describes routing and does not grant durable session access.

An opaque process-local token distinguishes executions even when callers reuse a
call ID. Repeated middleware delegation shares the admitted token; concurrent
calls receive distinct tokens. Registration replacement cannot change an admitted
definition or finalizer. Read-only snapshots survive settlement, while context
append and turn-control handles expire. `ToolRunContext::cancellation()` exposes
the actual body signal after middleware cancellation fusion. Context-aware guards
also run on cache admission and harness controls, using a separate observation
token. These tokens are never serialized. Existing output hooks and closure guards
remain supported.

Trusted composite bodies can use `ScopedToolbox::execute_nested(context, call)`
or `execute_nested_checked(context, definition, call)`. Both use the selected
view's normal admission, guards, middleware, output and policy pipeline. Each
child gets a fresh token, inherits the root ID and receives a child of the actual
parent body cancellation signal, including middleware deadlines. Child cancellation
does not cancel its parent or siblings; cancellation still awaits body cleanup.
The checked variant rejects a changed definition. A parent token grants no extra
visibility, and retained metadata does not revive expired append/turn controls.

The composite explicitly forwards child `additional_contexts` with `defer_context`
and successful `concludes_turn` with `conclude_turn`. Nested runtime calls commit
through the outer result; they do not independently create Engine checkpoints,
verification obligations or model-requested calls. The composite's declared
policy and verification must cover all nested effects. This is native composition;
The optional Python and TypeScript adapters below evaluate programs and support
durable start observations. Service handles remain comparison work.

Hosts that need separate scheduling stages can call
`ScopedToolbox::try_prepare` or `try_prepare_checked`, then consume
`PreparedTool::dispatch()` and `DispatchedTool::finish()`. Nested variants
`try_prepare_nested` and `try_prepare_nested_checked` retain the parent's root ID,
token and cancellation. All stages own the captured route, policy and output
callbacks; later registration changes affect new admissions. The opaque stages
have no public constructor, cloning or deserialization, and consuming methods
prevent replay. Read-only `execution()` metadata is available throughout;
intermediate body values are private until finalization.

Preparation runs validation, pre-policies and guards. Some rejections are stored
inside an `Ok(PreparedTool)` so the captured finalizer can still run: always
consume both remaining stages, even when `requires_dispatch()` is false.
Dispatch runs wrappers and body; finish runs projection, applicable post-policies
and the captured output finalizer. Standard and nested `execute` methods consume
this same path immediately. A host may overlap body futures and serialize
preparation/finish itself or use `ToolScheduleDriver` below. Dropping stages does
not run asynchronous finalization. Cancellation while a prepared call waits skips its body and wrappers
and still receives post-policy. This stage API supplies a scheduling building
block. Optional Python and TypeScript evaluators with start/settlement journals
are described below.

`ToolScheduleDriver::try_new(view, max_parallel, capacity, cancel)` validates
limits before returning an owned driver and a cloneable `ToolScheduleHandle`.
Run the driver in an owned task; `submit` and `submit_checked` return consuming
`ToolScheduleTicket`s whose `result()` waits for the complete pipeline and rejects
on queue cancellation. Host recorders can instead consume `settled_result()` to
retain the final post-policy/finalizer outcome despite later cancellation.
`submit_checked_with_start` accepts a host-only `ToolScheduleStart` hook, awaited
in the ordered lane before preparation and pre-policy. Cancellation drains an
accepted hook; abandoned queued calls never invoke it. A failed or panicking
hook cancels later admission and returns a generic error.
The host settlement path preserves cancellation contexts without recovering
suppressed body values;
abandoned queued calls still return cancellation. The driver
serializes admission and commit in one lane, overlaps only dispatch bodies up to
`max_parallel`, and commits in accepted-send order even when bodies settle in
reverse order. A settled body releases its pool slot before its ordered commit.
An exclusive call blocks later admission through its post-policy/finalization.

Tools default to exclusive. Trusted hosts opt in with
`register_tool_with_concurrency` or `register_value_tool_with_concurrency` and a
synchronous, side-effect-free `ToolConcurrency` classifier. Read-only policy does
not grant overlap. Missing/hidden routes, invalid arguments, absent classifiers
and classifier panics all classify exclusively. Waiting calls are reclassified
before admission; classification and admission use the same captured registration
and policies, including when another thread replaces a route during classification.
An already admitted route retains its captured body and output contract.

The checked limits are 1–32 body tasks and `max_parallel`–4096 total outstanding
admissions. Capacity covers queued, running and awaiting-commit requests, so
submission waits until commit or abandonment releases a slot. This is an explicit
memory bound stronger than the reference queue's body-pool bound. Dropping a
ticket does not revoke accepted work. Drop all submission handles and await the
driver to drain normally, or call `queue.cancel()` and still await the driver.
Cancellation wakes blocked submitters, abandons unstarted requests and drains
started bodies plus applicable post/finalization before the driver returns.
Policies and bodies must cooperate with cancellation; aborting/dropping the
driver aborts its Tokio tasks and cannot await asynchronous cleanup.

Hosts can attach `ToolScheduleStart` and `ToolScheduleCommit` through
`submit_checked_with_observers`. Starts run before preparation. Commit observers
capture an owned settlement snapshot, then their future runs after the ticket
result is published. The ordered lane waits for that future before another
admission or commit; admitted bodies may still settle. Queued calls abandoned
before admission invoke neither hook. A failed or panicking commit observation
cancels the queue, preserves the published result and returns a generic driver
error after started cleanup drains. Dropped tickets still invoke observers.

`ToolScheduleDriver::try_nested(view, parent_context, max_parallel, capacity)`
preserves the parent's root ID/opaque token and derives cancellation from its
actual body signal. Cancelling this queue never cancels its parent or siblings.
The host must drain before its composite body returns, explicitly forward child
contexts/conclusion and cover nested effects in its declared policy. This queue
is in memory; optional persistent settlement logs and log backpressure are described below.
The optional Python adapter below supplies program evaluation, checked bindings
and a model-facing composition for hosts that explicitly mount it.

`kirin-tool-sdk` projects checked tool definitions into TypeScript and Python
SDK declarations with argument and canonical return types.
`TypeScriptSdk::try_new(definitions, format)` or `PythonSdk::try_new(definitions)`
validates and canonicalizes each visible definition, rejects duplicate names,
excludes `run_code` and captures an immutable declaration.
`ScopedToolbox::try_typescript_sdk(ProgramFormat::FunctionBody)` (or `Repl`)
and `ScopedToolbox::try_python_sdk()` each use one current visibility snapshot,
including inherited restrictions and local shadowing. The captured definitions
support `execute_checked`/`submit_checked`; SDK text never grants execution
authority. Missing output schemas, unsupported
JSON Schema constructs and integers outside JavaScript's safe integer range
render as `unknown` (TypeScript) or `Any` (Python). See the
[crate contract](crates/kirin-tool-sdk/README.md) for the exact boundary and
reference checks. This API does not install an evaluator or enable program-only
model admission. Hosts must only mount these
instructions alongside compatible bindings and execution semantics.

`kirin-program` supplies opt-in `PythonProcess::try_new(executable, limits)`
and `TypeScriptProcess::try_new(node, limits)` adapters. Checked `PythonProgram`
and `TypeScriptProgram` requests run in fresh interpreters with top-level `await`,
`tools` and `ToolCallError`. TypeScript requires Node.js 24, accepts an erasable
async function body, and supports `console.log`, dynamic import and an optional
lossless JSON return. Calls use one captured SDK and the live checked queue;
independent safe calls can overlap through `asyncio.gather` or `Promise.all`. Deadlines and cancellation kill/reap the interpreter and await
started Rust tool cleanup and finalizers. Reports retain curated printed output
and ordered dispatch outcomes, including checked failure presentations and
contexts from started calls cancelled during cleanup.
TypeScript stdout preserves UTF-8 characters split across Buffer/TypedArray/DataView
writes and honors string write encodings. Received incomplete tails are finalized
on every exit, with replacement text charged to the output budget.
Construction captures the host's current directory. Hosts can select a different
absolute existing directory with `try_with_working_directory(path)?`; each run
without an override starts in its resolved path without changing the Rust host's
directory. A removed directory fails startup instead of falling back to an ambient
location.
Programs receive an empty environment by default. Hosts can explicitly select
checked variables with `try_with_environment(map)?`; the selection is installed
after interpreter startup and reused for every run. Ambient credentials and
runtime options are not inherited. Native tool contexts are unchanged.
`PythonToolbox::try_new(process, view, mutation_policy, observer)` or
`TypeScriptToolbox::try_new` exposes `run_code` and the policy's read-back tool
to the model. It supplies the selected interpreter's SDK
guidance, forwards child contexts/images and successful conclusion requests,
and records raw child results through a mandatory host-only `ProgramObserver`.
The model receives bounded printed output and an optional TypeScript `value`.
JSON null differs from no return; lossy arguments and returns are rejected.
Failed programs retain curated output as tool errors, withhold the return value
and cannot conclude the turn. Optional `timeoutMs` sets a positive
per-call elapsed-time budget, capped at the host's checked maximum.
`ProgramLimits::try_new_with_max_timeout` checks a separate default and maximum;
`try_new` uses the same timeout for both. An override can extend the default
without changing subsequent calls. Native hosts can use
`ProgramTimeout::try_from_millis` with `run_with_timeout`. Optional `cwd` selects
an absolute existing directory for one invocation, including descendants, without
changing later or concurrent calls. Paths are canonicalized before execution;
relative, missing and file paths are rejected before interpreter launch. Native
callers combine cwd and timeout through `ProgramRunOptions::try_new` and either
process's `run_with_options`. Filesystem changes after validation can still make
launch fail. The override changes neither native tool contexts nor filesystem
permissions. Nested queue,
policy and tool waits count toward the deadline; accepted cleanup still drains.
Engine approval and mutation
verification still apply to the outer call. The host must select isolation and
a policy covering all process and nested effects: this process has host OS
permissions and is not a sandbox. The CLI does not install it automatically.
Hosts can opt into incremental start and settlement logging with
either process type's `try_new_with_journal` and the `ProgramDispatchJournal` adapter.
Ordered starts commit before pre-policy and body execution. Bindings return
before slow settlement writes. Once pending appends exceed `parallel`, the
ordered lane waits for one write, blocking later admission and commit while
already admitted bodies may settle. At most `parallel + 1` writes are active;
all accepted writes drain before final settlement. The separate
[`kirin-program-store`](crates/kirin-program-store/README.md) adapter commits
private run/child records to SQLite and reloads checked snapshots after restart.
Failed writes fail the program without discarding accepted cleanup or the final
host report. Starts prove observation, not effect completion: a crash may leave
an incomplete run or an effect without its settlement. Existing settlement-only
histories migrate without invented starts. Records never replay effects.
See [the adapter contract](crates/kirin-program/README.md) for validation,
resource limits, tests and remaining integration responsibilities.

Native bodies can call `ToolRunContext::defer_context(checked_context)` inside
`ToolValueExecutor::execute_in_context`. Accepted calls form one FIFO across
clones and repeated wrapper delegation. Settlement prepends this FIFO to authored
result contexts before post policies, including when the body fails or cancels.
Cleanup may still defer contexts after cancellation while the dispatch is live.
Settling or dropping the dispatch expires every cloned handle. A rejected append
leaves the existing checked queue unchanged; combined queue/result overflow yields
an error result. Dropping an unfinished future discards its uncommitted queue.

Native bodies can override `ToolValueExecutor::execute_in_context` and call
`ToolRunContext::conclude_turn()` to end the current agent turn after the complete
tool batch settles. The control handle belongs to that dispatch and expires when
it settles or is dropped. Wrapper-authored flags cannot manufacture native
execution authority. Accepted content/value replacement preserves an authoritative
success marker; failures, blocks, cancellation and output-size errors clear it.
`ToolResult::try_with_conclusion` is also available to trusted host tool adapters;
checked results reject a conclusion on an error.

Engine retains committed requests across local/approval suspension and FileStore
reopen, drains remaining calls and completes mutation verification before emitting
`Termination::ToolConcluded`. It makes no extra model call or synthetic assistant
answer; `RunResult.output` is empty and hosts consume the settled tool results.
This ends the agent turn and does not mark an unfinished task complete. A new
prompt starts a new turn, and a completed request never ends a later turn again.
Verification readbacks do not forward turn control. Terminal reads bypass the
result cache. Both CLI modes treat `ToolConcluded` as a successful exit.
If a concluding mutation spends the last tool call, Kirin returns
`NoProgress` with the verification still pending. Resume without a new
prompt to verify the change without replaying it. When a readback can run,
Kirin still requires a current tool definition.
Hosts that require evidence before accepting a submission can
[guard the submission tool before dispatch](#when-a-tool-ends-the-turn).

Persistent interpreters and sandbox/service integration remain comparison work; text spill support is described above.

`disable-model-invocation: true` excludes a skill from model catalogs and activation.
`user-invocable: false` rejects explicit selection through the invocation's `skills`
list or `skill_command`, and leaves implicit prompt gestures as prose. Both
invocation origins are permitted by default, and all four
combinations are valid.
These frontmatter fields accept booleans and case-insensitive `true`/`false`,
`yes`/`no`, `on`/`off` and `1`/`0` scalar forms. Other values are rejected. Activation
checks permission before loading the body, and sessions retain the activation origin
so policy is checked again on resume and before normal or budget-finalizing model
requests. An explicitly user-activated skill can supply
instructions to the model even when model-initiated activation is disabled.

Packages have lowercase slug names, descriptions and Markdown instructions.
`allowed-tools` is an advisory compatibility declaration: every named tool must be
available, but it does not expand or restrict the host's tool policy.
Both plain names and scoped selectors such as `Bash(cargo:*)` and
`Bash(git status:*)` are accepted. Their complete literal values survive activation
and serialization; the base name is used only to check tool availability.
Scopes are opaque advisory text: Kirin does not interpret shell patterns or enforce
the declared command/path restriction. Host policy must authorize every call.
Selectors are limited to 1024 bytes, with valid tool names and nonempty scopes;
controls, whitespace other than spaces within scopes, and nested parentheses are
rejected. Scripts are not executed automatically; expose execution through an
explicitly configured tool.
Package hashes cover instructions and references. Changed active packages require
explicit reactivation. The registry refreshes at invocation start and before each
model step, with atomic snapshots shared by its clones; additions, edits and removals
need no restart. A failed scan preserves the last validated snapshot and fails the
invocation rather than loading changed content under old metadata. Embedding hosts
can also call `reload()` and inspect `revision()`.
Reference reads are bound to the activated package digest, including when another
session reloads a shared registry during a model request.

To remove an active package, pass `"deactivate_skills":["generic-research"]` in an
invocation. The same invocation may not also select it in `skills`. After an update,
this lets a model-only skill be selected again through `activate_skill` without
discarding the session. Legacy checkpoints without origin records use the model
origin when resumed.

Symlinks, path traversal and oversized packages/references are rejected. Limits:
24 KB per instruction file, 16 reference files of 32 KB each, nesting depth 8.

Embedding hosts can compose filesystem, remote or plugin-owned sources through
`kirin_skills::SkillLayers`. Register an existing `SkillSource` using
`register_source(layer, name, rank, source)`, or implement `SkillProvider` for
metadata discovery, lazy definitions and digest-bound references. Keep the returned
`SkillRegistration` alive; final drop or explicit `dispose()` removes that exact
registration. An old handle cannot invalidate a same-name replacement.

Views merge the global layer with their ancestor chain. The nearest layer wins;
within a layer, lower finite rank wins, then registration order, then provider-local
order. Catalogs sort by skill name. Invocation policy filters the winning catalog,
so a hidden child skill never exposes a shadowed parent. Immutable instruction-only
skills can use `register_skill` at runtime rank 250; `runtime` is reserved for these
registrations.

Layers inherit path prefixes by default. Embedding hosts can call
`bind_parent(layer, parent)` once and retain the exclusive `SkillParentBinding`
to move that layer later. Existing views and descendants follow the new ancestry;
provider ownership stays at the original layer. Cycles and duplicate initial
bindings fail atomically. Effective changes advance the revision and invalidate
catalogs and stale selections; same-parent rebinding is a no-op. Dropping the
capability retains the link and does not permit another binder. At most 256
parent links are retained independently of provider/cache capacity. The host must
honor the blank-session contract: retain no context produced under the old parent
when moving a session. Parent selection is a host API.

The engine refreshes its `SkillSource` automatically. Embedding callers can use
`refresh()` for synchronous providers or `refresh_async(cancel)` for either kind.
An `observe()` skips
failed providers and retains candidates from explicitly incomplete providers.
An incomplete `refresh` or `refresh_async` preserves the view's last complete
catalog and fails. `refresh_selection_async(cancel)` instead retains the current
loading candidates independently of that published catalog and returns
`SkillCatalogRefresh::Incomplete` when discovery is partial. Explicit selection,
commands, gestures and retained active skills use these current candidates;
unavailable candidates never fall back to the last complete catalog. Invocation
policy, exact loaded metadata, package digests and registration identity remain
checked. Changed active packages require explicit reactivation.
`refresh_catalog_async(cancel)` uses the same selection boundary while allowing
an unstable collection to skip model-facing publication. Partial candidates are
never cached as a complete collection or published as catalog summaries.
Cancellation and deadlines remain errors. Legacy `SkillSource` adapters retain
strict refresh and custom origin projections by default; adapters exposing
partial selection implement `refresh_selection_async`, `selection_catalog` and
`selection_catalog_for` together.
A revision change during collection retries once; repeated changes remain incomplete.
Loads reject stale selections before and after provider I/O. `subscribe()` supplies
unfiltered revision notifications; mutable providers call their registration's
`invalidate()` when they observe changes. Filesystem sources can use the managed
periodic observation described below.

`SkillSnapshot::diagnostics()` reports each incomplete or failed provider by its
validated name, layer and registry-local registration ID. `Incomplete` distinguishes
partial candidates from `Failed(SkillProviderFailure)`, which classifies the failure
without retaining adapter messages, paths or credentials. Diagnostics are read-only,
in registration order and bounded to 1,024 registrations. They belong to that
observation; retained snapshots still identify the old registration after replacement.
Incomplete snapshots are never cached. Async cancellation returns an error instead
of publishing diagnostics, and revision races can be incomplete without provider issues.

Embedding hosts can implement `SkillDiagnosticSink` and construct layers with
`SkillLayers::try_with_diagnostics(cache_capacity, sink)` or
`try_with_topology_and_diagnostics(cache_capacity, topology, sink)`. The sink receives
partial/failed provider attempts during `observe` and engine-driven refreshes,
including retries, outside registry/view/topology locks. Reports already delivered
remain observable when an operation is later cancelled or retried successfully.
Successful polls and cache hits emit nothing. Calls are synchronous and concurrent
observations may report concurrently; sinks must return promptly and not panic.
Registry mutations are safe inside callbacks; avoid recursively observing the same
registry. Default library constructors use a no-op sink.

The CLI automatically reports these problems to stderr, using only the validated
provider name, layer, registration ID and failure category. JSON and MCP stdout
remain available for protocol output. Diagnostic destination write failures are ignored.

For remote or other asynchronous sources, implement `AsyncSkillProvider` and use
`register_async_provider(layer, name, provider)`. Bind a validated absolute cwd with
`layers.view_in(layer, SkillLookup::try_new(cwd)?)`. The context is normalized
lexically without filesystem access; parent traversal, NUL, non-UTF-8 paths and paths
longer than 4,096 bytes are rejected. Symlink aliases retain distinct identities.
Async providers receive the context and a cancellation token for metadata, body and
reference operations. Synchronous access to a visible async provider, or async
access without its cwd, fails before any provider I/O, including on cache hits.

`observe_async`, `refresh_async`, `refresh_selection_async`, `refresh_catalog_async`,
`activate_for_async` and `reference_at_async` check
cancellation before cache/body access and discard interrupted results. Dropping an
operation or disposing its registration interrupts the provider future and cancels
its operation token; adapters owning detached work must observe that token. A
cancelled or incomplete refresh preserves the last complete view. Origin policy and
expected digests are checked before loading, and registration revisions after it.
Synchronous providers used through these APIs run on Tokio blocking workers; an
already running blocking call cannot be preempted, but its late result is discarded.
The engine awaits async refresh, activation and reference reads within its work
budget and cancellation lifetime, including resumed skills. Finalization uses its
reserved deadline. Legacy `SkillSource` implementations retain synchronous defaults;
blocking sources should override the async methods or be wrapped in `SkillLayers`.

Async views reject registration revision changes around reads by default. Hosts
may opt into `view.try_with_revalidation(max_attempts)` with 1–8 attempts. After a
notification race, this collects a complete current observation and permits the
read only if the original registration, metadata/digest, rank, locator and precedence
are identical. Revalidation preserves the published catalog and rejects replacement
providers, changed sources, partial observations and changed invocation policy.
Cancellation still interrupts the wait. The CLI enables four attempts to tolerate
native notifications for an already observed package; sustained churn still fails.
Provider read errors remain errors; revalidation does not retry those operations.

`SkillLayers::try_new(cache_max_entries)` enables a shared LRU cache of completed
catalogs per layer, cwd context and registry revision, with a validated limit of 0–1,024 entries.
The default capacity is zero, preserving polling for sources without change
notifications. With caching enabled, every mutable source must invalidate its
registration when it changes; there is no TTL. Registration, disposal and
invalidation clear all cached catalogs. Failed, partial and revision-raced
collections are never cached. Definitions and references always load from their
provider and retain their digest and revision checks. Views using the same layer
and cwd share cached metadata; different cwd contexts remain isolated. Synchronous
sources own their filesystem roots and can choose to ignore the lookup context.
Layer paths are limited to 32 segments, registrations to 1,024, provider catalogs to
2,048 candidates and merged collections to 8,192 candidates.

`SkillFilesystem::try_new(discovery_data, max_projects, watch_options)` admits a
cwd-aware local filesystem provider. `try_from_discovery` reuses a validated plan.
Register it with `filesystem.register(&layers, layer, name)` and retain the returned
`SkillFilesystemRegistration`: it forwards filesystem invalidations to the exact
outer registration and releases all watches when dropped or explicitly disposed.
`registration.shutdown().await` additionally joins admitted filesystem reads,
mount construction, current and evicted project watchers, and invalidation forwarding.
`filesystem.shutdown().await` provides the same completion for an unregistered provider.
Both permanently close filesystem admission. Cancelling a waiter leaves cleanup
owned; concurrent or repeated callers can await it again. Worker panic or interrupted
teardown produces stable `Error::Integrity` after the other owned work finishes.
Ordinary failed discovery or reads retain their own errors. Keep the original Tokio
executor alive until shutdown completes; started blocking I/O can delay completion.
Using the provider directly through the generic registration API requires the host
to manage invalidation itself.

Each uncached lookup rechecks the nearest `.git` boundary. Successful lookups retain
project mounts in LRU order, with a validated capacity of 1–64 (the CLI uses eight).
Eviction releases observation and invalidates cached catalogs; body/reference reads
remain tied to their original cwd, canonical project, source and digest. Concurrent
lookups cannot rebind a candidate to another project, and cancellation prevents a
queued lookup from publishing a mount later. `mounted_projects()` reports retained
canonical projects, oldest first. Shared home/custom sources have separate watchers
in each retained project mount.

Use uncached layers when observation is disabled, or invalidate the registration
after host-owned changes. Native observation forwards package and reference changes;
changes to `.git` boundaries require an uncached lookup or explicit invalidation even
with native observation. The CLI always uses uncached layers.

For filesystem roots, `SkillRegistry::register_watched(&layers, layer, name, rank,
options)` registers the source and returns a `SkillWatch` guard. Retain this guard
for the source's lifetime. `SkillWatchOptions::try_new(interval_ms)` accepts 50–60,000
ms; the default is 500 ms polling. `SkillWatchOptions::try_native(interval_ms)`
adds OS filesystem notifications with a fixed 50 ms coalescing window and retains
the interval as a full-scan fallback. Native mode also queues an initial scan after
attaching, closing the gap between discovery and registration. At most 64 roots
may be watched, and a Tokio runtime with time enabled is required. Scans run
serially on blocking workers and skip missed timer ticks. Changes between scans
may coalesce, and larger roots increase scan cost.

Native mode uses at most 4,096 nonrecursive directory bindings across roots,
bundles, references (up to eight nested levels) and existing ancestors. Ancestor
notifications detect root removal, movement and recreation; changed directory
identities cause bindings to be replaced. Scripts and assets are not recursively
watched, and bindings do not follow symlinks. Watcher creation or initial binding
failure rejects registration. Later binding failures leave periodic scans active
and are retried on subsequent scans. The CLI opts into native observation through
`--watch-skills`, while retaining per-step filesystem refresh without collection
caching.

Body, policy, package addition/removal and reference changes invalidate the exact
registration, clear shared catalogs and notify revision subscribers. The first
failed scan also invalidates; repeated failure does not churn revisions. Failed
scans preserve the last complete filesystem snapshot and view. Recovery invalidates
even when repaired files have their earlier digest. `SkillRegistry::discover(roots)`
requires existing roots. `SkillRegistry::discover_with_optional(required, optional)`
also admits absent optional roots, which contribute no packages until created.
Missing required roots fail a scan; missing optional roots withdraw their packages
in a successful scan. Later creation/recreation is observed automatically; replacing
a captured root or ancestor with a redirecting symlink is rejected, even when the
configured leaf does not exist at its redirected destination.

`watcher.rescan().await` requests and acknowledges an immediate scan, useful after
host-owned writes. Its one-entry queue applies backpressure. `watcher.subscribe()`
reports healthy filesystem revisions or unavailability; its initial value describes
the previously discovered snapshot, and the channel closes when observation stops.
The engine refreshes the view on its next step; observation never silently changes
active instructions. `shutdown().await` and guard drop dispose the registration even
when other handles were retained. Explicit registration disposal also stops the
observer and releases pending rescan callers. `watcher.shutdown().await` joins queued
and running scans and native watcher destruction. It borrows the guard, so cancelled,
concurrent and repeated waiters share completion. Guard drop requests the same owned
cleanup without waiting. Started I/O cannot invalidate a replacement registration.

## HTTP runtime

```sh
export KIRIN_HTTP_TOKEN='replace-with-a-secret'
kirin serve --config examples/config.json --bind 127.0.0.1:8080
curl -H "Authorization: Bearer $KIRIN_HTTP_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @examples/invocation.json http://127.0.0.1:8080/invocations
```

All routes require the bearer, including `GET /ping`. `POST /cancel` takes
`{"session":"research-1"}`. One runtime configuration represents one trusted
principal/tenant; multi-user hosts should construct separate runtimes after their
own authentication. Concurrent runs for the same scope return conflict. A client
disconnect does not abandon an in-flight mutation. Cancellation waits for a dispatched
mutation and its read-back, bounded by the configured deadline. Abrupt process death
is recovered conservatively at the next invocation, with no automatic mutation replay.

Embedding hosts can call `Runtime::shutdown().await` to permanently close invocation
admission across clones, cancel active sessions and join their mutation/read-back
and checkpoint completion. Cancelling a shutdown waiter leaves accepted work
owned; later callers join the same shutdown. A panicked or executor-interrupted
worker records a stable `Error::Integrity`. Keep the executor alive until shutdown
finishes. Dropping a library `Runtime` alone retains the existing detached-run
behavior.

Configured CLI commands own an asynchronous cleanup scope. On normal completion,
errors or MCP stdio EOF they stop and join MCP configuration observation, shut down
runs, then join MCP connection and filesystem skills shutdown. Dropping a command
future requests the same owned cleanup. HTTP Ctrl-C also closes admission and waits
for accepted runs, MCP connections and filesystem skill workers before the server exits.
Custom providers remain responsible for work they start outside these adapters.

For live events, send the same JSON invocation to the SSE endpoint:

```sh
curl -N -H "Authorization: Bearer $KIRIN_HTTP_TOKEN" \
  -H 'Content-Type: application/json' \
  --data-binary @examples/invocation.json http://127.0.0.1:8080/invocations/stream
```

Authentication, input validation and same-session admission happen before SSE
headers: invalid domain input returns 400 and an active session returns 409. Once admitted,
`runtime_event` frames contain serialized core `Event` values, including tentative
model deltas. A terminal `result` frame contains the same `RunResult` as the JSON
endpoint. Unexpected runtime failures instead produce an `error` frame containing
`{"error":"runtime_error"}`; cancellation errors use `cancelled`. Normal cancelled
runs still produce a `result` with `termination: "cancelled"`. Each stream ends
with exactly one result/error frame. SSE data is JSON encoded, including newlines.

Each observer buffers at most 64 events and 1,048,576 serialized event bytes.
Exceeding either limit ends delivery with `{"error":"event_lagged"}`. Overflow or
client disconnection detaches observation; the admitted run continues through any
mutation and read-back. Use `POST /cancel` explicitly to cancel it. Streams are live
and request scoped; reconnecting does not replay events or resume a stream.

Rust applications use `Runtime::try_stream(invocation, cancel)` to obtain an
`InvocationStream` only after validation and admission, then call `recv().await`
for ordered `InvocationStreamItem` values and one terminal result/error. Pending
reads are cancellation safe. Dropping the stream retains run ownership. Call this
constructor inside a Tokio runtime; outside one it returns a validation error.
`Runtime::invoke_with_events` instead accepts an `Arc<dyn EventSink>` and returns
the final result. Custom sinks must avoid blocking the runtime.

## Tool result spill

Rust hosts can opt into `kirin-spill` when tool text is too large to keep inline.
Register `SpillPolicy` first on a session-owned runtime scope, before other post
policies. It awaits their decisions, stores the full ordered text, and replaces
the displayed text with a UTF-8 head/tail preview and retrieval notice. Native JSON
values, structured content, metadata, additional contexts and turn control remain
intact. A later block or canonical value replacement takes precedence.

```rust,ignore
let store = Arc::new(kirin_spill::LocalSpillStore::try_new(private_root)?);
let spill = Arc::new(kirin_spill::SpillPolicy::try_new(
    session_identity, // checked kirin_core::Scope for this session
    store,
    8192, // UTF-8 text bytes, including the retrieval notice
)?);
session_scope.after_tools(&registry, spill.clone())?;
```

The Unix local adapter requires a host-owned root with trusted parent directories.
It creates private `0700` directories and exclusive `0600` artifacts, namespaces
by the complete principal/tenant/session identity, rejects symlinks and checks
directory identity around descriptor-relative writes. Artifacts survive adapter
drop and restart until removed by retention or the host. Hosts own quotas and
lifecycle. Bind the policy to the correct session and keep it off shared ancestor
scopes. A standalone policy needs a host-supplied retrieval tool;
`LocalSpillStore` implements `SpillReader` for authorized, bounded reads of its
own artifacts.

The policy supports text-only content up to 16 MiB. `try_new` selects an inline
budget from 1 byte through 1 MiB, counting text bytes rather than JSON framing or
canonical values. `SpillPolicy::try_new_tokens` and `SpillConfig::try_new_tokens`
select the fixed-density estimate used by the pinned DeepSeek meter: each text
block costs `ceil(UTF-16 code units / 4) + 4`. This is a heuristic, not the current
model's exact tokenizer. Token budgets include the retrieval notice, reserve gap
and footer framing, preserve block order and whole Unicode scalars, and merge
the retained text into one display block. Zero is a valid token budget; if a
notice cannot fit, the original content remains visible and a failure is counted.
Unsupported blocks, oversized input, tiny byte budgets and `read`,
`spill_read` or `spill_search` calls pass through. Backend errors, unwinding
panics, mismatched byte counts and notices that cannot fit also preserve the
original decision;
`failure_count()` records these failures without payload details. A notice failure
can leave an unreferenced artifact for host cleanup. The policy awaits storage;
dropping its future can leave an already dispatched blocking write running.
Host finalizers can still change presentation after post policies settle.

CLI commands (`run`, `task`, `serve`, `mcp`) can opt in with this configuration:

```json
{
  "spill": {
    "directory": "/trusted/existing-parent/kirin-spills",
    "max_inline_bytes": 8192,
    "cleanup_period_days": 30
  }
}
```

The parent must already exist; an existing spill root must be owned and `0700`.
Invalid settings or root permissions fail startup before MCP connections. Spill
settings require restart. Omit `spill` to keep the original tool behavior.

To select token estimation, replace `"max_inline_bytes": 8192` with
`"max_inline_tokens": 2048`. Exactly one budget is required. Token budgets must
be integers from 0 through 9007199254740991; supplying both budgets, neither,
negative or fractional values fails validation before storage or MCP startup.
SDK `LocalSpillOptions::try_new_tokens(directory, cap)` selects the same mode.
The `max_inline_bytes()` accessor now returns `Option<usize>`; it is `None` in
token mode. `max_inline_tokens()` returns `Some(cap)` only in token mode.

Configured commands start one best-effort age sweep without waiting for it and
join that exact worker during command shutdown, including failed startup.
`cleanup_period_days` defaults
to 30; 0 disables it. Values must be integers from 0 through 4294967295.
The cutoff is captured at startup. Only owned `0600` regular artifacts with one
link and exact generated names, inside private generated session directories,
are eligible. Modification times strictly older than the cutoff expire; equal
or future times remain. Empty sessions are pruned and recreated on later writes;
the configured root remains. Expiration makes old retrieval locators unavailable,
including references retained in session history. Filesystem failures are reported
without failing the command. This is a startup sweep, not a periodic quota service.
Cooperating writes and sweeps use a root advisory lock. Trusted ancestors and
isolation from uncooperative processes with the same user identity remain required.

The CLI binds a `SpillToolbox` to each invocation's complete host/session identity.
It decorates the settled adapter result, preserving inner checked routing,
instructions, cache epochs and control visibility. It reserves
`spill_read` and `spill_search` and rejects name collisions. Retrieval accepts
the exact saved `locator`, a byte `offset` (default 0) and `limit` (default 4096,
range 4–65536).
It returns JSON text with `text`, `offset`, `next_offset` and `total_bytes`;
continue at `next_offset` until it equals `total_bytes`. UTF-8 characters remain
whole, and read results bypass spill. Foreign principals, tenants or sessions,
path aliases, symlinks, hardlinks and non-private/non-regular artifacts fail.
This authorizes retrieval of artifacts for the bound session, not arbitrary file
access. Parent trust and process isolation remain host responsibilities.

`spill_search` searches a saved artifact for a case-sensitive literal `query`
(1–1024 UTF-8 bytes). It accepts the same exact `locator` and byte `offset`, with
`limit` defaulting to 65536 bytes. The limit must be at least the query byte
length plus 3 and at most 65536. Each call reads one bounded window and returns
JSON with `hit` (a `{ "start": ..., "end": ... }` byte range or `null`),
`offset`, `next_offset` and `total_bytes`. End offsets are exclusive. Continue at
`next_offset`, including after a hit, until it equals `total_bytes`; a null hit
only establishes absence in the scanned window. The cursor retains enough
overlap to find boundary-spanning and overlapping matches. Use `spill_read`
around a hit to retrieve its text. Search has the same session authorization,
file checks and uncached read policy, and its small results bypass spill.
Search cursors assume the artifact remains unchanged between calls; they are
not a snapshot or content-version token. There is no directory enumeration,
regular-expression search, case folding or Unicode normalization.

SDK hosts can configure `kirin_cli::Runtime::try_with_spill(config)` before
sharing it, using `SpillConfig::try_new(store, reader, max_inline_bytes)` or
`LocalSpillOptions::try_new(directory, max_inline_bytes)?.try_open()?`.
`try_open()` opens storage without scheduling cleanup; use `try_open_in(&owner)`
with a `RuntimeScope` to own startup retention and explicitly dispose that scope
before stopping its executor. `LocalSpillStore::cleanup(&SpillCleanup::try_new(days,
now)?)` provides a one-shot report for hosts that schedule retention themselves.
Enabled one-shot cleanup requires a Tokio runtime; outside one it returns a
validation error. Disabled cleanup requires no runtime and performs no I/O.
Alternatively, `config.try_toolbox(scope, tools)` composes a bound toolbox.
Use `SpillPolicy` when spill must participate inside the native post-policy
waterfall; the toolbox decorator operates after that adapter's finalizers.

Image pricing/retention, PTC/run_code spill integration, quotas and inherited
fork references remain open. The [comparison ledger](docs/parity.md) describes the tested boundaries.

## Rust boundaries and persistence

| Crate | Responsibility |
| --- | --- |
| `kirin-core` | Validated domain types, loop, policy, context, model/tool/store/skill/event traits |
| `kirin-runtime` | Shared skills/resource topology and checked, bounded host registration owners |
| `kirin-tool-sdk` | Checked immutable TypeScript and Python tool declarations |
| `kirin-program` | Opt-in host Python/TypeScript processes, checked bindings, model-facing composition, bounded I/O and drained cleanup |
| `kirin-program-store` | Private SQLite start/settlement journals with checked reload, idempotent writes and bounded run history |
| `kirin-spill` | Opt-in text previews, private Unix artifacts, owned startup retention, scope-authorized retrieval and CLI tool composition |
| `kirin-store` | Memory store and atomic file revisions, CAS, per-session process locks and bounded read-only checkpoint queries |
| `kirin-model` | Chat Completions HTTP adapter and wire validation |
| `kirin-mcp` | Official Rust MCP SDK transports, allowlist, namespacing and routing |
| `kirin-skills` | Metadata discovery, explicit activation and integrity-checked references |
| `kirin-skill-store` | Reviewed local packages, provenance, immutable versions and process-locked revision updates |
| `kirin-skill-guard` | Bounded static scans and explicit host-selected installation policy |
| `kirin-skill-hub` | Bounded registry composition, source selection and index-miss fallback |
| `kirin-skill-index` | Checked central-index metadata, ranked search and cache freshness policy |
| `kirin-skill-http` | Guarded public HTTP discovery and acquisition, including the central index |
| `kirin-skill-cache` | Separate SQLite caches for GitHub catalogs and central-index metadata |
| `kirin-skill-shell` | Opt-in trusted-root inline helpers, bounded output and process cleanup |
| `kirin-cli` | CLI, host-bound HTTP/MCP invocation, cancellation and offline demo |

Untrusted `*Data`, configuration structs and message/state transport enums are DTOs,
not validated domain instances. Domain structs have private fields, expose read-only
data and require `try_new`, `TryFrom` or validated deserialization. To change one,
modify `to_data()`/`into_data()` and call `try_new` again. Invalid transitions never
modify the original instance. Valid defaults and text-result helpers also pass through
the checked constructors. Compile-fail tests enforce field privacy and immutability.
JSON payloads in tool calls, results, schemas and verification, plus each host
extension value, have a maximum depth of 64 to leave room for durable checkpoint
envelopes. Verification bindings also check the depth after inserting referenced
values. Existing byte limits are separate and unchanged.

Checkpoints are committed before tool dispatch. Recovery appends missing tool
results in the assistant's proposal order. A recovered `Started` call receives
`TOOL_OUTCOME_UNKNOWN`; an `Unstarted` call receives `TOOL_NOT_STARTED`. Approval and
local waits survive recovery. File storage uses immutable committed revisions, SHA-256
checksums, atomic renames, fsync, optimistic revisions and a live-run file lock.
Checksums detect corruption; they do not authenticate data against a writer with disk
access. Treat the state directory as private application data. Historical snapshots
are available through `CheckpointStore::load_revision`; modifying the returned DTO
does not modify stored history.

Hosts can select a separate model, toolbox and skill source for each session with
`kirin_cli::Runtime::try_new_scoped(host, store, capacity)` (1–4,096 registrations).
The runtime fixes principal, tenant, system instructions, budget and persistence.
`register_session(session, model, tools, skills)` validates the prepared adapters
before atomically publishing the whole set. An equal live session conflicts; an
unregistered session fails before checkpoint access, with no shared fallback.
Keep the returned `SessionRegistration`: explicit disposal or its drop unregisters
only that exact set. Replacement affects subsequent admissions; an accepted run
retains its adapters through completion, and still excludes another run for the
same session. Views inside those adapters remain live and keep their own refresh
and definition checks.

For example, bind a prepared `kirin_runtime::RuntimeScope` to actual invocation:

```rust,ignore
let runtime = kirin_cli::Runtime::try_new_scoped(host, store, 64)?;
// Register providers and finish host setup on session_scope before publication.
let _session = runtime.register_session(
    "session-a".into(),
    model,
    Arc::new(session_scope.resources()?),
    Some(Arc::new(session_scope.skills())),
)?;
let result = runtime.invoke(invocation, cancellation).await?;
runtime.shutdown().await?;
session_scope.dispose().await?;
```

Registration owns visibility, not the provider lifecycle. The host retains and
closes its scope, transports and effects after joining accepted runs. Shutdown
permanently closes registration/admission and releases registered sets outside
the host lock. Concurrent shutdown callers join the same release; a destructor
panic records a persistent integrity failure. Existing `Runtime::try_new`
continues to use shared adapters and rejects per-session registration.
Configured CLI commands currently use that shared constructor; dynamic session
provisioning is a trusted Rust host API.

For hosts composing scoped resources and skills, `ScopedRuntime::try_new` creates
both registries with a shared topology. `try_scope` admits a checked `SkillLayer`
and a registration budget of 1–256. Register providers through that `RuntimeScope`
to attach their lifetime to the owner. Returned `ScopeRegistration` capabilities
can dispose an exact registration or invalidate a skill provider; dropping a
capability leaves the owner's registration active. Owner clones share lifetime.
The final owner drop requests cleanup, and explicit `dispose().await` joins
owned closure work and concurrent registration/removal before reporting completion.

`try_child` creates a checked lifetime-owned child and spends one parent budget
slot. The parent retains it until child closure finishes, even after external
child handles are dropped. Closing or dropping the parent also closes descendants;
explicit closure joins descendant registration cleanup already in progress.
Cancelling a caller waiting on closure leaves that cleanup running. Explicit child
closure releases its exact parent slot. Ownership may nest up to 64 levels and is
independent of routing identity or ancestry.

`owner.try_before_close(|| async { ... })?` installs a checked closure barrier
and spends one owner slot. Once admission closes, barriers run sequentially in
registration order before any owned registrations are removed. Errors and panics
record failure while remaining barriers and cleanup still run. Cancelled waiters
leave the work owned by its admitted Tokio executor; keep that executor alive
through disposal. Avoid retaining the owner in a barrier unless explicitly
closing it, because that creates an ownership cycle. A barrier cannot await its
own owner's disposal. `owner.request_close()?` requests closure without waiting;
`owner.dispose().await?` joins the shared completion.

`ScopedRuntime::try_registry::<T>(capacity)` creates a typed named host registry
with a checked capacity of 1–256 registrations across all layers. `T` may be a
trait object. Register an `Arc<T>` through `owner.register_value(&registry, name,
value)` to spend one slot in that owner's common registration budget. Names are
literal, nonblank strings of at most 128 UTF-8 bytes without control characters;
same-layer duplicates and registries from another runtime are rejected atomically.

`registry.view(&owner)` uses the same ancestry and publication epoch as MCP
resources and skills. `get` selects the nearest value. `snapshot` captures an
ordered map and its epoch together: global names come first, ancestor layers
follow, and a nearer shadow retains the name's original position. Views do not
retain their owner or create empty layers. Exact disposal and owner/ancestor
closure remove contributions; forgotten disposer handles leave them owned. A
previous snapshot or returned `Arc` retains its selected values after removal.
Removal joins an immediately released value's destructor, not callers still
retaining that value. Destructors run outside registry/owner locks; a destructor
panic records cleanup failure while older registrations continue to close. These
are trusted host composition APIs. Snapshots retain a stable observation.

`ScopedRuntime::try_anonymous_registry::<T>(capacity)` creates a checked registry
for contributions that accumulate instead of shadowing. Use
`owner.append_value(&registry, Arc::new(value))`; even equal values or the same
`Arc` appended twice have independent registrations and exact disposers. Its
`registry.view(&owner)?.snapshot()?` exposes `values()`, `len()`, `is_empty()` and
the common `revision()`. Values follow global, farthest-to-nearest ancestor, then
exact-layer insertion order. The same 1–256 total capacity, owner budget,
foreign-runtime rejection, recursive cleanup and retained-snapshot rules apply.

For live reads of a single exact layer, use `view.local_entries()?` on a named
registry or `view.local_values()?` on an anonymous registry. Both return `None`
when that layer is absent, without allocating it or changing the shared epoch.
A returned cursor exposes `try_next()`: named entries yield `(String, Arc<T>)`
and anonymous entries yield `Arc<T>`. It sees additions and skips removals before
each next read, in insertion order. Removing and reinserting a name appends a new
entry. Draining the layer or reaching the end permanently exhausts the cursor;
later registrations require a fresh cursor. Multiple owners sharing a layer keep
its generation alive until their last contribution is removed. Cursors retain
the registry, while owner closure still removes its entries. Each read releases
its locks before returning. Routing changes leave the selected exact layer
unchanged; use `snapshot()` for an inherited view.

For awaited per-session composition, use
`runtime.try_prepare_session(session, |setup| async move { ... })?`. The checked
`SessionSetup` offers an isolated `RuntimeScope` and cooperative cancellation.
Register skill/resource providers and async effect cleanups in that scope, then
return `setup.try_adapters(model, tools, skills)?`. `preparation.ready().await?`
waits for publication. No invocation can use the session during preparation;
the exact slot counts against capacity through rollback and cleanup.

When provisioning needs final validation or wiring, return
`setup.try_adapters(model, tools, skills)?.try_with_commit(move || { ... })`.
This checked builder permits one synchronous `FnOnce() -> Result<()>`. The host
verifies the exact preparation identity, revalidates the adapters, checks
cancellation, and calls commit outside host locks while the session is still
unpublished. It then revalidates the resulting adapters and atomically checks
cancellation plus publishes. Failure or panic rolls back before `ready` reports
failure. Cancellation during commit joins the callback and rollback without late
publication. Commit must finish promptly; register compensating scope cleanup
before external mutations. The callback can register scoped Skills/MCP providers
before the first invocation.

`preparation.dispose().await?` closes invocation admission, cancels and joins the
session's accepted run, then disposes its scope. Final handle drop requests the
same cleanup; clones and cancelled waiters share completion. Runtime shutdown
joins all admitted preparations and cleanup. Setup errors/panics roll back before
`ready` returns `Error::Integrity`; pre-publication cancellation returns
`Error::Cancelled`. Cleanup failure persistently fails host shutdown. Setup must
finish cooperatively, and the Tokio executor must remain alive through explicit
shutdown. Each scope has 255 user ownership slots plus one internal closure
barrier, and 256 resource slots.

Use `runtime.try_prepare_session_in(&parent, session, setup)?` or
`runtime.try_prepare_durable_session_in(&parent, session, admission, setup)?`
to make a caller's `RuntimeScope` own the complete session lifecycle. Admission
spends one parent ownership slot before setup; a closed or full parent rejects
without running setup or retaining a host slot. Parent closure or final parent
drop cancels the session and joins setup, accepted runs, scope cleanup and durable
lease release. Explicit preparation disposal also releases that parent slot.
Cleanup failures remain visible to both preparation and parent disposal. The
session still uses isolated Skills/MCP registries; lifetime ownership does not
change routing ancestry. Inside setup/commit, request parent closure and return
instead of awaiting the parent disposal that joins that work.

For declared agent ownership, return
`setup.try_adapters(model, tools, skills)?.try_with_parent(&parent_ref)?`.
Obtain the checked, read-only `SessionRef` from
`runtime.get_session("session-id")?` or `registration.session()`.
`runtime.sessions()?` and `runtime.root_sessions()?` return snapshots in publication
order; `runtime.is_session_owned_by(&child_ref, &parent_ref)?` compares exact host
and publication identities. Another host's reference is rejected. A detached
parent still identifies its independently live children; replacing the same
session ID neither reparents nor promotes them. A detached child returns false.
Duplicate parent attachment is rejected. This relation is separate from lifetime
ownership, Skills/MCP routing and persisted history; use the `_in` preparation
methods when a scope should own and join the child's lifetime.

Published references are visible during creation announcements, when invocation
still returns `Error::Conflict`, and during joined teardown. They are removed
after scope cleanup and physical durable lease release, before disposal callbacks.
References retain no adapters, leases or host lifetime and cannot dispose a
session. Synchronous registrations are roots and detach on registration disposal
or host shutdown. Shared-adapter runtimes have no published session agents.

Attach an optional host `SessionLifecycle` adapter using
`prepared.try_with_lifecycle(observer)?`. After setup, commit and any initial
durable save, the host inserts the session and awaits `SessionCreated` then
`AgentCreated`. `ready` and invocation admission stay pending until both finish;
an invocation during announcements returns `Error::Conflict`. Callbacks run
outside host locks and receive checked scope metadata, the `Prepared`, `Created`
or `Resumed` source, and cooperative cancellation. `event.session()` is the exact
host-issued `SessionRef` for this preparation, including during rollback and
after registry detachment. Use it to identify deferred work across same-name
replacement or durable adoption; looking up `event.scope().session` instead
selects the currently published generation. `event.scope()` derives from that
reference, so the two cannot disagree. Retaining an event keeps neither its host,
adapters, lease nor preparation alive. Callbacks may request closure and
return; they must not await disposal/shutdown that joins the callback itself.

Every creation announcement begun receives its paired disposal, even if it
fails or panics: `AgentDisposed` then `SessionDisposed`, after accepted runs,
scope cleanup and physical durable lease release. A session-only announcement
gets only `SessionDisposed`. Setup/commit failure before announcements emits
neither. Disposal callbacks are awaited, and one failure cannot skip the next;
their errors/panics remain sticky for preparation, parent and host shutdown.
Dropping a disposal waiter or the final preparation handle cannot abandon accepted
callbacks. Keep Tokio running and let callbacks finish cooperatively. These are
process-local host notifications, not a persisted event log or replay protocol;
the synchronous `register_session` API does not dispatch them.

For automatic composition, construct a checked `SessionLifecycleRegistry` and
pass it to `Runtime::try_new_scoped_with_lifecycle(host, store, capacity, registry)`.
`registry.try_listen(observer)?` registers a global listener across configured
hosts. Inside preparation, `setup.try_listen_lifecycle(observer)?` registers only
for that exact preparation. `setup.try_adapters(...)` automatically installs the
dispatcher; adding `try_with_lifecycle` again is rejected. Ordinary and durable
preparations, including their `_in` variants, use the same automatic wiring.
Unconfigured hosts reject `try_listen_lifecycle`.

Each preparation receives a fresh root routing subject, even across same-name
replacement, durable adoption or hosts sharing the registry. Listener order is
publication order. Returned receipts support explicit removal; dropping them
keeps listeners registered until owner cleanup. Closing the preparation removes
its local listeners before disposal announcements, while global listeners remain
available for those announcements. Already accepted event snapshots finish after
removal. Global registrations last while a registry clone or configured host
retains them. Capacity is checked at construction (1..=256) and covers all global
and local listeners together; each preparation has 256 owner slots with one
reserved for its close barrier. Configured hosts share the scope runtime's bounded
Skills/MCP registries, with distinct subject paths. Lifetime parents (`_in`) and
registry parent metadata do not change routing ancestry.

To share scoped lifecycle listeners, create a bounded anonymous registry of
`dyn SessionLifecycle` with a `kirin_runtime::ScopedRuntime`. Append observers
using each listener owner's `append_value`; its returned `ScopeRegistration`
supports exact removal, and owner closure removes its registrations. Build
`ScopedSessionLifecycle::try_new(&registry, &subject_scope)?` and pass it to
`try_with_lifecycle(Arc::new(observer))` during preparation. The checked constructor
rejects subjects from another runtime. The caller explicitly selects the routing
subject; session parent ownership and the setup cleanup scope do not select it.

Each event captures global, ancestor and exact listeners in overall registration
order. Siblings and descendants are excluded. Accepted callbacks finish even when
removed during that event; later events observe removal, additions and topology
rebinding. Creation stops on the first error. Disposal awaits every selected
observer, containing errors and panics individually and reporting failure after
all have run. A retained adapter keeps no scope owner alive. Registering late
replays no history, so a newly registered listener can receive disposal without
having received creation.

For persisted sessions, use
`runtime.try_prepare_durable_session(session, admission, setup)?` with a checked
`SessionAdmission`. Create rejects existing history; adopt requires matching cwd
and profile on an existing bound checkpoint. The host acquires the backing
store's exclusive session lease and loads/validates history before calling setup.
`setup.checkpoint()` exposes a detached checkpoint: revision zero for creation,
or the committed, repaired durable head for adoption. Setup and final commit stay
unpublished; only successful creation then saves an empty bound checkpoint.
Creation setup/commit failure leaves no new history. Adoption commits interrupted
started/unstarted tool results before setup, without dispatching tools. Approval
and local-result waits remain pending; already repaired history is a no-op.
A later adoption setup/commit failure retains the repair. Regular `invoke`
automatically uses the prepared admission binding, and disposal retains history
for later adoption.

Write ownership spans idle periods, accepted runs and scope cleanup, including
other hosts and separate FileStore instances. Cancellation during an accepted
save joins that operation before rollback: committed history may remain even
when publication is cancelled. This boundary is not a transaction over external
side effects and disk. Cancellation observed after loading skips repair; once a
repair save is accepted, cancellation joins it before releasing ownership. As
with ordinary preparation, asynchronous admission, load, repair-save and setup
failures surface through `ready` as `Error::Integrity`.

Direct `setup.scope().dispose().await` also closes host invocation admission,
cancels the preparation and accepted run, and joins setup, the final commit and
accepted work before user closure barriers and scoped provider cleanup begin.
The preparation slot remains reserved until host cleanup finishes; use
`preparation.dispose().await` to join its release. From inside setup or its commit,
call `setup.scope().request_close()?` and return promptly: awaiting the same
scope's disposal there would wait on that setup or commit itself. Old closed
scopes cannot cancel or dispose a later preparation for the same session.

`RuntimeScope::try_effect` admits asynchronous setup and owns its collected cleanup
callbacks. It requires a current Tokio executor and spends one owner slot until
cleanup finishes. The checked `EffectSetup` capability permits up to 256
`defer` callbacks during setup; late or excess registration is rejected.

```rust
let effect = scope.try_effect(|setup| async move {
    setup.defer(|| async {
        // Release a host resource, or await a background worker's shutdown.
        Ok(())
    })?;
    Ok(())
})?;
effect.ready().await?;
scope.dispose().await?;
```

Individual `effect.dispose().await`, owner closure and ancestor closure join the
same work, including pending setup. Dropping the effect handle leaves it owned;
cancelling a waiter leaves accepted work running. Cleanup runs sequentially in
reverse collection order within each effect. Ready effects begin cleanup in reverse
registration order and may finish concurrently. Setup failure rolls back collected
callbacks. Callback errors and panics record `Error::Integrity` while allowing the
remaining callbacks to run. Keep the admitted executor alive until explicit
disposal finishes: executor shutdown interrupts pending work and records failure.

Changing routing parents does not move ownership. Scope closure aborts stale skill
loads, while accepted MCP requests retain their provider and can finish. It leaves
other owners and ancestor visibility intact. The registry accessors are privileged
host APIs: registrations made directly through them are outside scope ownership.
Durable session factory transactions and a general plugin framework remain
separate work; configured commands already own their shared runtime cleanup.
See the [comparison ledger](docs/parity.md).

## Validation

Program integration tests require an absolute Node.js 24 executable selected via
`KIRIN_TEST_NODE`. `KIRIN_TEST_PYTHON` can select CPython explicitly; otherwise the
tests discover a local Python 3 executable. CI installs Node.js 24.

```sh
export KIRIN_TEST_NODE=/absolute/path/to/node
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Tests include real local HTTP and MCP wire exchanges, a spawned executable, crash
repair, approval/resume, cancellation during mutation, durable-save failure, compaction,
schema checks and invalid constructors/deserialization. Stateful PBT generates 96
histories of 1–79 commands (`SaveCurrent`, `Save` with arbitrary expected revision,
`Replay`, `Reload`) against both stores. An independent list model checks state after
every command. Actual concurrent writers are tested separately. Additional properties
exercise 64 mutation batches of 2–12 writes, including failed read-back, checking
execution order, final state, retained obligations and checkpoint message pairing.
Other properties check pair-preserving compaction and validated constructor/JSON
equivalence. Use
`PROPTEST_CASES` / `PROPTEST_RNG_SEED` to extend or reproduce property runs; retain any
generated regression seeds when fixing a discovered failure.

MCP tool-pagination PBT independently checks 96 histories of 1–47 advertisement,
refresh, remembered-definition and checked-invocation operations over actual MCP
duplex connections. Generated graphs include empty/Unicode opaque cursors, cycles,
missing or failed pages, hidden duplicate names, withdrawals and recovery. Every
operation checks the published catalog, guidance, exact page requests and dispatched
wire names. Separate tests cover 63/64/65 pages, 2048/2049 tools, 8192/8193 UTF-8
cursor bytes, the inclusive 2 MB aggregate result budget and dropping a refresh
during its second page. Eight shared scenarios (fourteen transitions) also compare
publication values with the pinned DeepSeek `syncTools` function. To rerun that
limited reference comparison, provide the pinned
[`tools.ts`](https://github.com/deepseek-ai/deepseek-harness/blob/687f282e8625c6b8d11ff58211a90524be2e4317/packages/mcp/mcp-client/src/tools.ts)
to `node --experimental-vm-modules scripts/check_mcp_generation_reference.mjs /path/to/tools.ts`
(Node 22.7 or newer). The script verifies the source hash and uses a controlled
client/registry; it does not run the upstream MCP SDK or harness.

A separate 32-case comparison runs the actual pinned MCP client SDK 2.2.0 and
Kirin against the same raw stdio/Streamable HTTP server. It covers tool/resource
deadline and explicit cancellation, cancellation IDs, absence of replay, exact
subsequent results and connection/session reuse. HTTP cases stall before response
headers, during a JSON response body, or during an SSE response body. Body cases
observe that response streaming has begun before explicit cancellation.
Build the shared fixture with
`cargo test --locked -p kirin-mcp --test shared_request_deadlines`, then use the
`target/debug/deps/shared_request_deadlines-...` executable printed by Cargo:

```sh
npm install --prefix /path/to/sdk-project --ignore-scripts --no-audit --no-fund --save-exact @modelcontextprotocol/client@2.2.0
node --experimental-vm-modules scripts/check_mcp_deadlines_reference.mjs /path/to/tools.ts /path/to/sdk-project /path/to/shared_request_deadlines-binary
```

Use the same pinned `tools.ts` above. The executor verifies its hash and the SDK
version, and executes the upstream bridge for tool calls. Resources use the SDK
directly. Modern negotiation, recovery and the scoped resource service are outside
these shared transport cases. SDK 2.2.0 represents explicit abort as `REQUEST_TIMEOUT`;
Kirin preserves its distinct `Cancelled` error.

Resource pagination has another 36-case comparison against the actual SDK 2.2.0,
over stdio, JSON HTTP and SSE HTTP. It checks complete canonical results and exact
cursor traces for resources and templates: first-page metadata, empty pages,
empty/Unicode opaque cursors, explicit single-page reads and second-page errors.
Every case runs twice on one connection, checking fresh reads and preventing a
failed traversal from becoming a cached partial success. The aggregate preserves
the first page's metadata; later pages contribute items only. Build and run with:

```sh
cargo test --locked -p kirin-mcp --test shared_resource_pages
node scripts/check_mcp_pages_reference.mjs /path/to/sdk-project /path/to/shared_resource_pages-binary
```

Use the SDK installation above and the executable path printed by Cargo. These
fixtures exercise legacy negotiation and the SDK directly. Cycle/size limits,
whole-operation deadlines and transport recovery have separate Kirin tests;
these pagination fixtures do not establish upstream equivalence for those policies.

Tool pagination has a separate 48-case comparison through the actual pinned
DeepSeek `syncTools` bridge and SDK 2.2.0: eight histories over stdio, JSON HTTP
and SSE HTTP, each with legacy and modern negotiation. Every history performs two
refreshes after initial discovery. It checks exact cursor/request/call traces,
empty catalogs and pages, empty/Unicode opaque cursors, cross-page duplicates,
and first/second-page failures. Failed refreshes preserve the previous complete
catalog and its callable tools. Modern responses advertise a cache TTL; the
request traces verify that refresh still fetches every page. Build and run with:

```sh
cargo test --locked -p kirin-mcp --test shared_tool_pages
node --experimental-vm-modules scripts/check_mcp_tool_pages_reference.mjs /path/to/tools.ts /path/to/sdk-project /path/to/shared_tool_pages-binary
```

Use the pinned `tools.ts`, SDK installation and executable path as above. The
script checks the source hash and SDK version. The tool registry is a fixture
boundary; these cases do not exercise the full harness notification loop or
disconnect timing.

Ten shared stdio recovery histories (five legacy and five modern) run the actual pinned DeepSeek
`startConnection` supervisor and `syncTools` with SDK 2.2.0. They check an accepted
mutation losing its reply, failed replacement discovery followed by recovery,
retry exhaustion, disabled recovery and disposal during replacement discovery.
File barriers hold each replacement catalog so both implementations check that
the old complete tools/guidance remain published until a successful replacement.
They compare per-generation request order, unique request IDs per transport process, exact tool names
and arguments, subsequent generation values, withdrawal/retention and quiescence
after disposal. One socket held for each child's lifetime detects overlapping
children, including the SDK's automatic legacy and modern negotiation probes.
Modern cases use Kirin's `auto` mode, assert self-contained request metadata and
reject any attempt to send `initialize`. Scoped Rust views also check the current
server body throughout these histories. The reference connects the real handle
through `registerServerContext`, Cordis, the resource service and `SystemPrompt`,
checking body updates/withdrawal, retained resource registration and child/global
isolation. Pending optional/background startup also returns an empty scoped body;
unknown or configuration-removed namespaces remain errors.

Another 24 shared HTTP startup recovery histories run six cases over legacy and
modern negotiation with JSON and SSE responses. Initial catalog requests fail
with an HTTP error, an RPC error or malformed data; the cases check successful
retry, retry exhaustion, disabled recovery and disposal during replacement
discovery. Barriers verify that incomplete tools and guidance are never published.
Both runners check exact request order and IDs, the recovered generation's read
result and no further traffic after disposal.

Sixty-four shared established HTTP request histories cover an accepted mutation with
an HTTP 404/503, invalid JSON reply or RPC error, plus disabled recovery, across
legacy/modern and JSON/SSE. They verify unchanged tools/guidance, exactly one
mutation, a subsequent read on the same generation, no additional handshake,
unique request IDs and quiescence after disposal.

One hundred sixty-eight shared SSE response histories cover one or two resumptions, normal
completion, EOF before an event ID, cancellation, disposal, concurrent calls,
503/404/401 GET failures, retry exhaustion, HTTP 405, invalid GET content, session
header fallback, RPC errors, cursorless resumed streams and IDs on ignored event
types, across legacy/modern and JSON/SSE catalog responses. Sequential calls
also check retry preferences retained after completion, zero delays and updates
that replace an older preference; cursors and mutation counts stay per call.
Fifty-two of these histories check repeated fields, ignored extensions,
invalid retry directives, bare fields, overwritten resume IDs and retry directives
followed by EOF before any data block on POST responses and resumed GET streams.
POST cases also cover a UTF-8 BOM, multibyte comments and malformed UTF-8 in
an ignored extension. They use the same raw server with the
actual pinned DeepSeek supervisor/SDK and Kirin.
A separate 102-case POST comparison against the Rust SDK preserves authentication
challenges, headers, legacy discovery rejection correlation, JSON responses and
malformed-body diagnostics. Attached POST 404 deliberately follows the pinned
TypeScript SDK: a separate 30-case wire matrix checks request-local rejection
across outgoing requests, notifications, results and errors, regardless of body.
A primed oversized POST stream stops without another POST or GET; the shared
decoder also has chunk-boundary PBT.
After disposal, backoff histories wait beyond the next retry deadline to verify
that GET traffic stays stopped; successful retries check the server delay. Both
runners check exact resume cursors, one accepted mutation per invocation, response
correlation, retained tools/guidance and no traffic after disposal. Rust disposal
abandons the borrowed request before consuming the hub; the reference disposes
its shared handle with the request pending. Legacy cancellation may retain the open stream
until disposal; both runners verify that disposal closes it. After terminal GET
failures, ordinary calls remain pending until cancellation, their deadline or
transport disposal. Thirty-six shared histories check this separation across
HTTP 405, exhausted 503 retries and a malformed successful GET followed by 405,
with legacy/modern negotiation and JSON/SSE catalogs. They verify GET quiescence
before settlement; cancellation and deadline histories also verify a successful
fresh read on the retained generation. GET streams
parse successful response bodies with the bounded SSE decoder regardless of
Content-Type, matching the pinned reference. Twenty-four response histories and
twelve notification histories cover missing, plain-text, binary, JSON, mixed-case
and non-UTF-8 header values. The malformed-body case checks the exact additional
cursorless GET before HTTP 405 stops resumption; no POST is replayed.

Twenty-two shared legacy notification-stream histories run eleven cases with JSON and
SSE catalog replies against the same supervisor/SDK. They check cursor omission
after a successful cursorless GET, reset of the consecutive failure budget after
a successful GET, exhaustion after two failed GETs and HTTP 405 termination.
The fifth case mixes extensions and repeated ID/event/retry fields while checking
the exact cursor sequence and fresh discovery after a list-change notification.
Resumed list-change notifications trigger fresh discovery; terminal notification
failures preserve the existing session and a subsequent tool call succeeds.
Both clients must produce the same GET cursors, exact request sequence, one
handshake and no new traffic after disposal. Kirin owns notification resumption
and keeps a terminal stream idle until disposal, preventing nested SDK retries.

Nine additional shared stdio negotiation cases check the separate probe/session
processes against the same supervisor and SDK. They cover modern discovery,
legacy RPC error/exit, malformed discovery, version mismatch, legacy-only and
incompatible-modern version errors, and successful/exhausted corrective discovery.
Exact process-local requests prove that modern sessions reuse discovery and that
failed negotiation never starts a session. A socket lease detects overlapping
children and proves both children have exited after disposal. Native controlled
tests cover timeout, cancellation and cleanup that cannot be confirmed.

Thirty shared HTTP negotiation cases run the same raw server against both clients,
with JSON and SSE replies. They check modern discovery, conservative legacy fallback,
malformed discovery results, unsupported-version correction/rejection, capability
and header errors, HTTP 400/401/403/503 and invalid JSON. Exact requests, unique IDs,
retained guidance, subsequent calls and quiet disposal are asserted. Paused-clock
native tests separately check slow modern replies, fresh corrective and legacy
initialization deadlines, cancellation during correction, and HTTP timeout failure
without fallback.

Another 66 shared instruction cases compare exact attributed bodies through real
stdio connections and scoped prompt assembly. They cover both protocols, missing
and empty instructions, literal template syntax, leading/internal whitespace,
ECMAScript trailing whitespace, preserved NEL/zero-width characters, and ASCII and
multibyte text at 32,768 and 32,769 bytes. Trimming precedes the byte limit, including
large entirely blank bodies. Rejected bodies publish no tools and perform no
tool discovery; disposal releases the process lease and scoped body.

All 302 shared HTTP histories also observe the live connection through a registered
scope and its descendant, with empty global and sibling scopes. Held discovery
keeps the configured server name and three resource tools visible while the body
is absent; publication exposes exactly the current generation's guidance.
Request errors, resumed streams and notification-stream exhaustion retain the
live body; registry disposal removes names, bodies and tools. The reference uses
actual asynchronous `SystemPrompt` assembly for the child and descendant, including
snapshots while a resumed request is pending before cancellation or disposal.
These observations use controlled transport barriers, not a concurrent ancestry
mutation model or full aggregate prompt comparison.

```sh
cargo test --locked -p kirin-mcp --test shared_recovery
cargo test --locked -p kirin-mcp --test shared_recovery -- --http-negotiation-only
cargo test --locked -p kirin-mcp --test shared_recovery -- --instructions-only
node --experimental-vm-modules scripts/check_mcp_recovery_reference.mjs /path/to/upstream /path/to/typescript/lib/typescript.js /path/to/sdk-project /path/to/shared_recovery-binary
```

Use the executable printed by Cargo, TypeScript 6.0.3 and the SDK installation
above. Download the five source paths listed in the script plus the source/data
paths in `scripts/fixtures/deepseek_mcp_resource_runtime_sources.json` from the
pinned DeepSeek commit into `/path/to/upstream`, preserving directories. The
script checks every source/data hash before execution. Its registry/logger and transport
factory are fixture boundaries; the factory creates real SDK stdio and HTTP transports
without replacing any SDK methods. Both stdio and HTTP histories execute real
Cordis scoped prompt assembly; client plugin/config admission, credential scrubbing and
attachments remain outside these cases. SDK-owned `_meta`, public
name spelling and canonical result wrapping retain their
existing adapter differences. Kirin now defaults to auto like the supervisor;
the nine shared stdio negotiation cases use an omitted mode. A native HTTP
matrix covers omitted and explicit modes against modern and legacy servers.
Paused-clock regressions verify the full 60-second stdio probe and initialization
deadlines, including a fresh corrective-request deadline, matching the SDK default.
HTTP uses the same discovery deadline and gives legacy initialization a fresh
deadline. HTTP timeouts fail without fallback, while stdio retains its disposable
probe fallback.
Established HTTP request rejection now has shared coverage. Forty-eight histories
check POST 404 with empty, plain-text, malformed JSON, JSON-RPC error/result and
SSE bodies, recovery enabled/disabled, legacy/modern negotiation and JSON/SSE
catalogs. Both clients fail only that request, retain the current session and
guidance, perform exactly one accepted mutation and read the same generation
afterward without another handshake. Actual response disconnects still exercise
recovery, atomic publication and no mutation replay in native lifecycle tests.
Further resumed-stream control/error interleavings, concurrent retry preference updates,
and additional notification-stream error/disconnect interleavings remain open
comparisons.

MCP configuration PBT generates 96 histories per update mode (full and
differential), each with 1–31 replacements, failed preparations, cancellations,
invalid configurations, closure and observation
against real HTTP servers. An independent desired-connection model checks complete
catalogs, policies, guidance, stale definitions, revisions and exact wire counts
after each command. Controlled interleavings separately cover in-flight tool and
resource requests, dropped reload futures, queued reload cancellation, serialized
successful publication and closure during preparation. Engine regressions cover
identical-definition route changes and results finishing after their cache epoch
has retired.
CLI configuration-file PBT runs 48 histories of 1–23 atomic replacements, policy
changes, invalid or partial JSON, missing files, unchanged scans and unrelated
settings against real HTTP MCP servers. An independent last-good model checks
source identity, policies, guidance, revisions, cache epochs and exact discovery
counts after every step; failed discovery is retried with unchanged bytes.
Controlled tests cover observer drop during discovery, periodic retry and recovery.
A spawned executable adds and removes a nested stdio MCP server through the
observed file while its outer stdio session stays connected.
Layered provider PBT generates 96 histories of 1–63 registration, disposal, drop,
invalidation and observation operations across four scopes, comparing precedence,
revision changes, both invocation policies and exact body-access counts with an
independent in-memory model. Denied, missing and stale selections read no bodies;
permitted activations read exactly one. Four shared histories also compare 31
model-origin loads against the actual pinned skill tool, registry and scope runtime,
including policy revocation, scoped winners and caller cwd isolation. The
[parity notes](docs/parity.md) record the runner and remaining lifecycle boundaries.
Seventeen shared direct-user gesture cases also execute through the actual pinned
Cordis pre-step listeners, registry and an empty Session, checking selection,
catalog placement and provenance. A separate 64-case filesystem history property
mixes opt-in/literal prompts, resumes, deactivation, policy/body changes and
selection conflicts for up to 23 operations, reopening the durable checkpoint after
each operation to check active origins and unchanged state on rejection.
Collection-cache PBT checks 128 histories of 1–95 source changes, registrations,
disposals, handle drops, invalidations and observations across four scopes, with
capacities 0–4. It compares metadata, completion, revisions and exact discovery
counts after each command. A controlled two-thread test checks that a delayed old
collection cannot overwrite a cached newer revision.
Async-provider PBT independently checks 128 histories of 1–95 operations across three
cwd contexts and cache capacities 0–4, mixing source/policy changes, failures,
invalidation, disposal/re-registration, observation, publication, activation,
references and cancellation. Assertions cover every view, revision and provider I/O
count after each command. Controlled interleavings separately cover delayed old
collectors, cancellation, future drops and disposal during pending discovery/reads.
Engine tests check async-only sources and cancellation/timeouts at each skill I/O
boundary, including preservation of untouched storage during initial discovery.
Filesystem observation PBT runs 96 histories of 1–63 operations against real files,
with cache capacities 0–2. It mixes body/policy/reference edits, corruption, package
and root removal/recreation, explicit scans, refresh, observation and watcher
shutdown/re-registration. Each step compares filesystem and registration revisions,
cache/publication outcomes, invocation policy and lazy reads against an independent
model. Separate tests exercise the periodic timer, queued disposal and root symlink
replacement. A retained seed covers adding a reference before its next scan.
Optional-root PBT runs 96 histories of 1–39 real filesystem operations, mixing
required/optional body edits, empty directories, corruption, root/ancestor removal
and repeated scans. After each scan it checks both revisions, status, registry/view
catalogs and stale activation against an independent model. Separate tests cover
initially absent roots, periodic creation discovery and dangling/redirected ancestors.
An executable stdio test creates, edits, removes and recreates optional skills while
the same CLI process serves invocations.
Skill registry PBT separately generates 96 histories of 1–47 filesystem/publication
operations and checks an independent model after every operation, including failed
refreshes, stale bodies and both invocation surfaces.

The executable smoke demo and protocol tests are offline. Live provider credentials,
Application-specific MCP tools and production deployment infrastructure are supplied by
the integrating host. See [implementation notes](docs/migration.md) for the feature
mapping and the DeepSeek Harness / Hermes design references.
