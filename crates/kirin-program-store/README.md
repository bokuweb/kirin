# kirin-program-store

Optional SQLite adapter for the host-only `kirin-program` start/settlement journal.
Construct it with `SqliteProgramJournal::try_new(absolute_path)` and pass an
`Arc` to `PythonProcess::try_new_with_journal(executable, limits, journal)`.
The parent directory must already exist and be trusted by the host. New Unix
files use mode 0600; existing permissive files and symlinks are rejected. Parent
directory aliases are resolved before opening the database; the database filename
itself is still opened without following symlinks. Other
platforms require a host ACL policy.

An open header commits before the interpreter starts. Each ordered child start
commits before preparation and pre-policy; each settled child record commits
during execution, including canonical values, checked presentations,
private failure causes and correlated parent metadata. SQLite uses FULL
synchronization; asynchronous operations run on blocking workers, with a
2-second database busy timeout and one serialized connection per adapter.
Every execution gets a new database identity, including after restart.

`run_ids(after, limit)` pages through up to 100 runs; `load(id)` returns an
immutable, checked snapshot with `starts()` and `records()`. Starts form a dense
prefix in submission order. Open settlements can have gaps because children
settle out of order. Starts and settlements sharing a sequence or child identity
must contain the same call. Closing a run requires exactly a dense 1..=N
settlement history covering every recorded start. Exact start/record
retries and repeated identical closes succeed; different records at a sequence,
reused child call identities and conflicting closes fail with `Conflict`.
Independent connections use immediate transactions to serialize writes.
`try_run_writer(id)` permits explicit record retries; it cannot execute tools.

Limits: 4096 starts and 4096 settlements, 16 MiB per checked start/record/context,
64 MiB combined serialized context, starts and settlements per run. Schema v1
histories migrate atomically to v2 without inventing missing starts; legacy
settlement-only runs remain readable. Unknown databases, schema versions, extra
schema objects, malformed values, checksum failures and mismatched record identities
are rejected. Checksums detect corruption; they do not authenticate a database
against a writer who can replace its contents. Storage failures expose generic
messages. The host chooses retention and backup; there is no automatic deletion.

This storage contains trusted **private data**, potentially including arguments,
source code and raw results. It does not project records into model history.
Starts record ordered admission before policy/body execution. They do not prove
that an effect occurred or completed. A crash can leave an open run and effects
without durable settlements; older runs may have no start observations. An open
run must never be interpreted as safe to retry automatically. Closing a
program run does not complete its enclosing agent turn, observer or verifier.
Aborting/dropping execution cannot asynchronously drain accepted log work.

Tests use real file databases across connection/process-adapter reopen. A
stateful property compares 48 shrinkable histories of up to 40 start, append,
finish and reopen operations against independent start/settlement maps and
status after every step. Persisted regression seeds are replayed. Separate
examples race conflicting start/settlement connections, migrate old histories,
reject corrupted starts/settlements and invalid construction, verify private file handling, and read an incremental
record and both durable starts while a real Python process is still waiting on
its second native call.
