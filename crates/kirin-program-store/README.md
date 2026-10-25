# kirin-program-store

Optional SQLite adapter for the host-only `kirin-program` settlement journal.
Construct it with `SqliteProgramJournal::try_new(absolute_path)` and pass an
`Arc` to `PythonProcess::try_new_with_journal(executable, limits, journal)`.
The parent directory must already exist and be trusted by the host. New Unix
files use mode 0600; existing permissive files and symlinks are rejected. Other
platforms require a host ACL policy.

An open header commits before the interpreter starts. Each settled child record
commits during execution, including canonical values, checked presentations,
private failure causes and correlated parent metadata. SQLite uses FULL
synchronization; asynchronous operations run on blocking workers, with a
2-second database busy timeout and one serialized connection per adapter.
Every execution gets a new database identity, including after restart.

`run_ids(after, limit)` pages through up to 100 runs; `load(id)` returns an
immutable, checked snapshot. Open runs can have gaps because children settle out
of order. Closing a run requires exactly a dense 1..=N history. Exact record
retries and repeated identical closes succeed; different records at a sequence,
reused child call identities and conflicting closes fail with `Conflict`.
Independent connections use immediate transactions to serialize writes.
`try_run_writer(id)` permits explicit record retries; it cannot execute tools.

Limits: 4096 records, 16 MiB per checked record/context, 64 MiB serialized
context and records per run. Unknown databases, schema versions, extra schema
objects, malformed values, checksum failures and mismatched record identities
are rejected. Checksums detect corruption; they do not authenticate a database
against a writer who can replace its contents. Storage failures expose generic
messages. The host chooses retention and backup; there is no automatic deletion.

This storage contains trusted **private data**, potentially including arguments,
source code and raw results. It does not project records into model history.
It is a settlement journal, not a write-ahead log of admitted or started effects.
A crash can leave an open run, and effects can precede durable recording. An
open run must never be interpreted as safe to retry automatically. Closing a
program run does not complete its enclosing agent turn, observer or verifier.
Aborting/dropping execution cannot asynchronously drain accepted log work.

Tests use real file databases across connection/process-adapter reopen. A
stateful property compares 48 shrinkable histories of up to 40 append, finish
and reopen operations against an independent map/status model after every
step. Separate examples race conflicting connections, reject corruption and
invalid construction, verify private file handling, and read an incremental
record while a real Python process is still waiting on its second native call.
