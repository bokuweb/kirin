# kirin-program

Opt-in Rust host adapters evaluate Python source or an erasable TypeScript async
function body in a fresh interpreter, binding `tools` to a
`kirin-runtime::ScopedToolbox`.
`ToolCallError.toolName` identifies failed calls. Static declarations from
`view.try_python_sdk()` are guidance; they are never executed as Python code.
Top-level `await` is supported; use `print` for curated output. Bare expressions
and tool results are not implicitly printed. Interpreter state is discarded after
each run. TypeScript uses `TypeScriptProcess::try_new(node, limits)` and
`TypeScriptProgram::try_new(source)` with the same checked limits, directory,
environment, scoped dispatch and journal contract. It requires Node.js 24.
`await`, `return`, type annotations and dynamic `import()` work inside the body;
static imports, enums and namespaces are unsupported. For example:

```typescript
const result: unknown = await tools.search({query: "example"});
console.log("search completed");
return {result};
```

`console.log` captures curated output. `ProgramReport::returned_value()` contains
an optional lossless JSON return: no return or `undefined` is absent, while
`return null` is present JSON null. Failed, cancelled or timed-out runs withhold
the return value, including journal finish failures. Python has no implicit return.

TypeScript `process.stdout.write` accepts strings, Buffer, TypedArray and DataView
values.
String encodings such as hex, base64 and latin1 are honored before the host
decodes the combined byte stream as UTF-8. Split characters survive write and
transport boundaries, and a leading BOM is preserved. Invalid bytes and an
incomplete final character become U+FFFD; this also applies to bytes already
received before failure, timeout or cancellation. The replacement text counts
toward the combined output budget. Invalid chunks or encodings throw without
emitting output. Views preserve their byte offsets and lengths. This adapter
does not implement Node Writable backpressure or
asynchronous callback scheduling.

```rust,no_run
use kirin_core::Result;
use kirin_program::{ProgramLimits, ProgramLimitsData, ProgramReport, PythonProcess, PythonProgram};
use kirin_runtime::ScopedToolbox;
use std::{path::PathBuf, time::Duration};
use tokio_util::sync::CancellationToken;

async fn evaluate(view: ScopedToolbox, cancel: CancellationToken) -> Result<ProgramReport> {
    let limits = ProgramLimits::try_new_with_max_timeout(
        ProgramLimitsData {
            timeout: Duration::from_secs(30),
            output_bytes: 64 * 1024,
            calls: 128,
            parallel: 4,
            queue_capacity: 32,
        },
        Duration::from_secs(120),
    )?;
    let process = PythonProcess::try_new(PathBuf::from("/usr/bin/python3"), limits)?;
    let program = PythonProgram::try_new(
        "print(await tools.search({'query': 'example'}))".to_owned(),
    )?;
    process.run(&program, view, None, cancel).await
}
```

The executable must be an absolute existing file, selected by the host. Starting
it can still fail, for example because it lacks execution permission or is not a
compatible interpreter. The helper uses Python's standard library and has been
tested with CPython 3.9 and 3.12. Program syntax and Unicode identifiers depend
on the selected interpreter. Source requests are nonblank, NUL-free and at most
1 MiB; syntax errors are failed reports from the interpreter.

Construction captures and resolves the host's current directory. To select a
different directory, call `process.try_with_working_directory(absolute_path)?`
before mounting or running it. This checks that the path is an existing directory
and resolves symlinks; `working_directory()` exposes the resolved default. Runs
without a per-call override start there, including relative file access and
subprocesses launched by the program. Concurrent evaluators can use different
directories without changing the Rust host's current directory. A program's
`os.chdir` affects only that run. If
the configured directory is later removed, interpreter startup fails instead of
falling back to the host directory. Recreating the same resolved path makes it
available again; directory identity is not held by an open handle. Native tools
keep their own execution contexts, and this setting grants no additional access.
The model can select a per-call directory through the checked `run_code.cwd`
argument described below.

Programs start with an empty environment. Native interpreter startup retains only
`PATH`, `PATHEXT`, `SYSTEMROOT`, `WINDIR`, `TEMP` and `TMP` from the host, matching
names without ASCII case sensitivity. The bootstrap removes these and any
interpreter-created locale variables before user code runs. To expose selected
variables, use `process.try_with_environment(BTreeMap::from([(name, value)]))?`.
The checked selection replaces the entire program environment, is available via
`environment()`, and is installed after interpreter startup. It cannot configure
the interpreter's startup loader or module search. Names must be nonempty and
contain neither NUL nor `=`; values cannot contain NUL. ASCII case aliases are
rejected. Limits are 128 entries and 64 KiB of UTF-8 name/value bytes, counting an
`=` and terminating NUL for each entry. Validation errors omit values.
Program changes to `os.environ` affect that run and its descendants; subsequent
runs start from the checked selection. Descendants inherit the program's current
environment and may apply their own startup defaults. Native tools retain their
host execution contexts. No environment override is exposed in `run_code`.

`ProgramLimits::try_new` accepts a positive execution deadline up to one hour,
combined stdout/stderr and serialized return value up to 16 MiB, 1–4096 calls, 1–32 parallel bodies, and
queue capacity from the parallel limit through 4096. Protocol frames are limited
to 1 MiB including JSON escapes. Deadline and cancellation cover interpreter
startup communication, tool waits and policy waits. Setup errors return `Err`;
after the process starts, execution failures return a `ProgramReport` with status,
bounded output and submission-ordered dispatch outcomes. Output already accepted
before failure is retained. Stderr is diagnostic text, decoded with replacement
for invalid UTF-8; replacement text also counts against the output budget.

Each run captures one current visible SDK and only binds its declared names.
`tools.name(args)` and `tools["my-tool"](args)` use the same route. Every request
then uses `submit_checked` against that captured definition and the current
scoped policy pipeline. Definition replacement, removal or restriction cannot
turn the captured declaration into authority. `run_code` is excluded from the
SDK. Subcalls get unique run-local IDs and, when a live parent context is passed,
its immediate-parent token and root call ID. The parent does not select routing.

Arguments must be a dictionary containing exact JSON-compatible Python types.
Non-object arguments, non-string object
keys, tuples, custom types, cycles, nonfinite floats, lone surrogate strings and
integers outside ±(2^53−1) fail before any request is dispatched. This safe-integer
restriction is conservative at the Python/Rust boundary. A successful call returns
the canonical `ToolResult.value`, including explicit JSON null as Python `None`.
An absent value is an error; presentation text is never substituted. Native
failures, policy rejection and error results raise `ToolCallError` and can be
caught to continue. Host-side process, wire, output or call limit violations end
the run. A TypeScript binding rejects an oversized request frame locally without
consuming its call sequence number; a caught rejection can be followed by another call.

TypeScript arguments must be plain objects containing lossless JSON values.
Cycles, sparse arrays, extra array properties, symbols, accessors, non-enumerable
properties, class instances, `undefined`, bigint, negative zero, nonfinite numbers
and malformed Unicode fail before dispatch. Shared references are copied. Own
data properties are snapshotted without invoking getters or inherited `toJSON`
hooks. The same rules apply to TypeScript returns. Tool results that JavaScript
cannot represent without rounding, including inexact large integer tokens, raise
`ToolCallError`; the host dispatch report retains the original checked value.

Scoped MCP resource bindings return raw JSON through that same canonical value:
`list_mcp_resources`, `list_mcp_resource_templates` and `read_mcp_resource` can be
awaited from either interpreter. Resource blobs remain available to the program;
their model projection contains descriptions. Only explicitly printed output is
included automatically in the outer result. TypeScript can also explicitly
return a selected value; programs should expose only a summary when raw payloads
should stay private. Hosts mount the resource view in their scoped tool
registry and retain its registration handles, as with other native bindings.

`asyncio.gather` or TypeScript `Promise.all` can overlap calls when the host has registered a trusted
concurrency classifier. Unclassified calls remain exclusive. The existing queue
orders preparation and finalization and commits results in submission order.
Every settlement, including successful program completion, kills/reaps the
interpreter, cancels queued requests and drains started Rust bodies and their
finalizers. Unawaited subcalls are cancelled rather than detached. Native
callbacks must cooperate with cancellation; the deadline does not cut short
their cleanup. Dropping the Rust future kills the process and drops the driver,
but cannot await native cleanup. A descendant retaining stderr cannot extend
pipe draining indefinitely; that drain is bounded separately to 100 ms.

This is a host process with the host's filesystem and network
permissions. Python `-I` changes module search configuration; it is not an OS
sandbox. The adapter does not confine subprocesses or kill arbitrary descendants,
limit interpreter memory, negotiate sandbox escalation, or request approval.
The host must choose an appropriate isolation boundary before executing model
code. No evaluator is automatically installed in the CLI or model catalog.

## Model-facing composition

`PythonToolbox::try_new(process, view, policy, observer)` or
`TypeScriptToolbox::try_new(process, view, policy, observer)` connects an evaluator
to an engine as its `Toolbox`. Its private fields prevent construction without
validation. It exposes only `run_code` and the read-back tool referenced by the
host's mutation policy; the engine also supplies its own control tools. Child
tools appear in the selected interpreter's SDK guidance and remain available through the checked
scoped dispatch path. Supply this adapter directly to the engine: scoped
registries reserve `run_code` and reject registering it back into its source
view. Additional backend prose belongs in the host's system instructions.

The policy must be `ToolPolicy::Mutation`, because the interpreter has host OS access
even when every bound tool is read-only. The referenced verifier must be a
visible, hosted read tool; removal makes the adapter unavailable. The engine
enforces outer approval before starting the interpreter and runs the read-back even when
a child requests turn conclusion. The host must choose a verifier and approval
policy covering **all process and nested effects**. Bound calls use the scoped
guards and policies; they do not each launch an engine approval workflow.
Direct `Toolbox::execute` does not perform engine approval or verification.

`run_code` requires nonblank `code` and `description`, accepts an optional
`timeoutMs` and `cwd`, rejects extra arguments, and gives each invocation a fresh
interpreter.
`cwd` must name an absolute existing directory. It is canonicalized before
execution; relative, missing and file paths fail before launching the interpreter.
Omission uses the host-selected directory. Overrides affect this invocation and
its descendants; subsequent or concurrent runs keep their own selection. Native
tool contexts and filesystem permissions remain host-controlled. This is a cwd
selection, not a sandbox. Native callers use `ProgramRunOptions::try_new` with
`ProgramRunOptionsData { working_directory, timeout }` and `run_with_options` on
either process type. Checked fields are private; later filesystem removal can
still cause launch failure.
The timeout must be a positive finite number; fractional milliseconds are allowed.
`ProgramLimits::try_new_with_max_timeout(data, maximum)` checks the default
`data.timeout` and a separate deployment maximum together: both must be positive,
the default cannot exceed the maximum, and the maximum cannot exceed one hour.
`try_new(data)` uses `data.timeout` for both. The immutable `default_timeout()`
and `maximum_timeout()` getters expose the checked values, and the tool schema
advertises both. A per-call override can extend the default up to the maximum
without changing later calls' default. Larger requests are capped before duration
conversion, including very large finite numbers. Zero never disables the deadline;
positive sub-nanosecond requests can expire immediately. Native hosts use
`ProgramTimeout::try_from_millis` and either process's `run_with_timeout` for the same
checked override. The deadline starts after journal opening and before interpreter
spawn, covering startup communication and nested queue, policy and tool waits.
Accepted native and journal cleanup can extend past this deadline; expiration
does not replay effects or conclude the turn.

Its canonical success value is
`{status, stdout, stderr, error, output_truncated}`, with an optional TypeScript
`value` property. Combined model stdout/stderr and serialized `value` are limited
to 64 KiB. Text is truncated at UTF-8 boundaries; a return value that does not fit
is omitted whole and sets `output_truncated`. Error text is limited to 4 KiB. The host
report retains all output accepted by the separate process limit. A failed or
timed-out program returns a tool error with the bounded summary and accepted
child contexts, without a successful canonical value or conclusion. Parent
cancellation follows the native runtime's cancellation contract: it may replace
the summary with a cancellation result, or return `Err` when no context survives.
The report consumes the queue's host settlement path: post-policy/finalizer
outcomes survive a later queue cancellation, including contexts from started
calls that settle during cleanup. Unstarted, abandoned requests still have
cancellation outcomes. The tool pipeline can suppress a cancelled native value;
the report does not recover values suppressed by that pipeline.
Printing or returning a value explicitly can disclose it; raw child values are never added
to model history automatically.

The required `ProgramObserver` records the drained `ProgramReport` before
projecting contexts, including when aggregate context limits later reject the
projection. It sees the outer call, ordered raw child results and full captured
output. Storage, redaction and cooperative cancellation belong to the host.
Recording failure produces a generic tool error, retains curated output and
contexts, withholds the return value and suppresses conclusion without exposing
the observer's private error. This completion hook is neither a crash-durable journal nor per-dispatch
logging/backpressure by itself. It is not called when startup fails before a report exists.

Opt into incremental start and settlement recording with
`PythonProcess::try_new_with_journal(executable, limits, journal)` or the
corresponding `TypeScriptProcess` constructor. The journal
opens before interpreter startup. Checked `ProgramJournalContext` and
`ProgramDispatchStart` / `ProgramDispatchRecord` snapshots use private fields,
fallible construction and checked deserialization; raw inputs carry a `Data`
suffix. The ordered driver awaits `ProgramRunJournal::start` before preparation,
pre-policy and body dispatch. A queued call abandoned before admission has no
start event. A failed or panicking start write cancels later admission; it never
allows that call's policy or body to run. Normal cancellation awaits an accepted
start write before draining. Binding results are published before waiting for
their asynchronous append. Once outstanding appends exceed `parallel`, the
ordered driver waits for a write to complete before later admission or commit.
Already admitted bodies can settle during this wait. At most `parallel + 1`
append futures are active; the process transport and owned journal worker remain
independent so a full call queue cannot prevent storage from progressing.
Accepted native calls and log writes drain on cancellation, timeout and failure,
including raw cancellation records for abandoned queued calls. Only after both
the driver and journal worker drain does the journal receive the
final status and dispatch count. Start/append/capture failure leaves the run open;
open, start, append and finish failures produce generic errors. Append errors
and panics preserve already published tool results and the drained raw report. The final observer
still receives the drained raw report when recording fails after startup.
Journal implementations must cooperate; process timeouts do not bound storage
opening or cleanup drain. Dropping execution cannot await asynchronous writes.

The separate [SQLite adapter](../kirin-program-store/README.md) commits a run
header, ordered starts and incremental settlements, supports checked reload after
restart, and requires a dense settlement history covering every recorded start
before marking the program terminal. It stores private
causes and raw values for the host, without automatic model-history disclosure.
An accepted start commits before its pre-policy or body runs. It proves neither
that an effect ran nor that it completed: a crash can leave a start without a
settlement. Legacy histories may contain no starts. Records must never be
automatically replayed as tool effects. Program completion is separate from
the enclosing observer, verification and agent turn.

Successful children's image content blocks are deferred in separate contexts,
followed by their additional contexts, in submission order. Only image blocks
are copied from content; adjacent raw text is not implicitly disclosed. Images
must already satisfy Kirin's attachment-backed content contract. Additional
contexts from error results, including checked `Error::ToolPresented` failure
presentations, are also forwarded. Python receives that presentation's text as
`ToolCallError`; its private original cause remains in the host report and is
not substituted for the public text. Other adapter errors retain their existing
binding error contract. Aggregate context bounds still
apply. Successful child conclusion requests propagate only when the whole
program and recording complete successfully. The lower-level process
API leaves presentation and context/conclusion forwarding to its caller.

A cancellation error can follow an effect or finalizer and does not prove that
no effect occurred. The parent must remain live through the run and cover
nested effects in its declared policy. Persistent interpreters, automatic
crash recovery, OS isolation and
CLI installation remain open. There is no claim of equality with an upstream
Python execution backend.

Tests run real interpreter processes. The independent stateful property uses 48
shrinkable histories of up to 24 add/read, schema-invalid, non-object, lossy and undeclared
operations. It compares outcomes and state after every operation and checks
canonical result values and rejection categories. Storage is an in-memory native
counter, not a persistent repository. Separate controlled interleavings verify
actual `asyncio.gather`, reverse body settlement, ordered post policies, changed
definitions, parent metadata and cancellation cleanup. They do not constitute a
general concurrency proof.

MCP resource integration tests use a negotiated duplex MCP connection and real
Python processes for all three operations, pagination, text and binary JSON,
result serialization and model projection. An Engine/`MemoryStore` example checks
host-only raw observations, curated model history and fresh outer mutation
verification. An independent property runs 24 shrinkable histories of up to 12
registration, replacement, removal, private-server read and invalid-input commands.
After every command it checks the selected provider and exact request trace;
provider failure never falls back to an ancestor. This property uses in-memory
providers and registrations, not durable storage or the upstream Python backend.

The model adapter additionally runs 24 shrinkable histories of up to 12 calls,
mixing successful calls, program failures, observer failures, recovered/unhandled
presented child failures, default/immediate timeouts and invalid input/timeout values.
The configured default is one nanosecond with a five-second maximum; valid
fractional and huge overrides allow effects, while omitted/immediate budgets do not.
After every operation independent counters predict successful/failed child effects
and host records, alongside
error/conclusion flags and ordered contexts. This boundary
uses real Python with in-memory native state and observations. Separate engine
examples use `MemoryStore` to check collapsed admission, curated model history,
approval and mutation verification. Examples also exercise image forwarding,
context-limit recording, reserved-name rejection and UTF-8 output truncation.
Controlled cancellation and per-call deadline tests hold a started child's cleanup
open, confirm recording waits for it, and then check completed child contexts and the host
report survive settlement, including the started child's cancellation context.
Another deadline test holds an accepted journal append past expiration, then
checks the successful effect appears once and terminal recording awaits the write.
Constructor/schema examples reject invalid budgets without dispatch or observation,
and real busy loops exercise fractional, sub-nanosecond and host-capped deadlines.
Separate host-limit examples reject inverted/zero/oversized configurations and
check both getters. A native sequence alternates default expiration and successful
extended calls on the same process, verifying overrides do not persist.
Separate queue tests cover late cancellation after commit, ordinary result
cancellation, queued abandonment and ordered cleanup. The queue property runs
96 histories of up to 60 register/dispose/guard/cancel/restart/wave operations,
using both ordinary and host settlement tickets against the same independent
state model. These tests use in-memory registrations and observations.

The TypeScript tests use real Node.js processes, including a shrinkable sequential
operation-history property, lossless JSON fixtures, deadline/cancellation cleanup,
controlled parallel calls, working-directory reset, model projection and journal
failure tests. MCP resource pagination, templates and reads also cross an actual
MCP wire server and the TypeScript bridge. CI selects Node.js 24 explicitly.
Run with explicitly selected interpreters:

```sh
KIRIN_TEST_PYTHON=/absolute/path/to/python3 KIRIN_TEST_NODE=/absolute/path/to/node \
  cargo test --locked -p kirin-program -p kirin-program-store -- --test-threads=1
```
