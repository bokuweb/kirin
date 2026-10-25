# kirin-program

An opt-in Rust host adapter that evaluates a Python source request in a fresh
Python process and binds `tools` to a `kirin-runtime::ScopedToolbox`.
`ToolCallError.toolName` identifies failed calls. Static declarations from
`view.try_python_sdk()` are guidance; they are never executed as Python code.
Top-level `await` is supported; use `print` for curated output. Bare expressions
and tool results are not implicitly printed. Interpreter state is discarded after
each run. There is no TypeScript evaluator in this crate.

```rust,no_run
use kirin_core::Result;
use kirin_program::{ProgramLimits, ProgramLimitsData, ProgramReport, PythonProcess, PythonProgram};
use kirin_runtime::ScopedToolbox;
use std::{path::PathBuf, time::Duration};
use tokio_util::sync::CancellationToken;

async fn evaluate(view: ScopedToolbox, cancel: CancellationToken) -> Result<ProgramReport> {
    let limits = ProgramLimits::try_new(ProgramLimitsData {
        timeout: Duration::from_secs(30),
        output_bytes: 64 * 1024,
        calls: 128,
        parallel: 4,
        queue_capacity: 32,
    })?;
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

`ProgramLimits::try_new` accepts a positive execution deadline up to one hour,
combined stdout/stderr up to 16 MiB, 1–4096 calls, 1–32 parallel bodies, and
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
caught to continue. Exceeding process, wire, output or call limits ends the run.

`asyncio.gather` can overlap calls when the host has registered a trusted
concurrency classifier. Unclassified calls remain exclusive. The existing queue
orders preparation and finalization and commits results in submission order.
Every settlement, including successful program completion, kills/reaps the
interpreter, cancels queued requests and drains started Rust bodies and their
finalizers. Unawaited subcalls are cancelled rather than detached. Native
callbacks must cooperate with cancellation; the deadline does not cut short
their cleanup. Dropping the Rust future kills the process and drops the driver,
but cannot await native cleanup. A descendant retaining stderr cannot extend
pipe draining indefinitely; that drain is bounded separately to 100 ms.

This is a host process with the host's filesystem, environment and network
permissions. Python `-I` changes module search configuration; it is not an OS
sandbox. The adapter does not confine subprocesses or kill arbitrary descendants,
limit interpreter memory, negotiate sandbox escalation, or request approval.
The host must choose an appropriate isolation boundary before executing model
code. No evaluator is automatically installed in the CLI or model catalog.

The host also owns outer tool policy, mutation verification, durable logging,
model-history presentation and context/conclusion forwarding. Successful child
results remain in the report with canonical values, content, contexts and flags;
they do not enter model history automatically. A cancellation error can follow
an effect or finalizer and does not prove that no effect occurred. The parent
must remain live through the run and cover nested effects in its declared policy.
There is no persistent interpreter, collapsed model admission or durable child
dispatch log here, and no claim of equality with an upstream Python backend.

Tests run real interpreter processes. The independent stateful property uses 48
shrinkable histories of up to 24 add/read, schema-invalid, non-object, lossy and undeclared
operations. It compares outcomes and state after every operation and checks
canonical result values and rejection categories. Storage is an in-memory native
counter, not a persistent repository. Separate controlled interleavings verify
actual `asyncio.gather`, reverse body settlement, ordered post policies, changed
definitions, parent metadata and cancellation cleanup. They do not constitute a
general concurrency proof.

Run with an explicitly selected interpreter:

```sh
KIRIN_TEST_PYTHON=/absolute/path/to/python3 cargo test --locked -p kirin-program -- --test-threads=1
```
