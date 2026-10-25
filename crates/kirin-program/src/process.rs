use super::*;
use futures::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use kirin_core::ToolSpec;
use kirin_runtime::{ToolScheduleDriver, ToolScheduleHandle, ToolScheduleStart};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStderr, ChildStdin, ChildStdout, Command},
};

const MAX_FRAME: usize = 1024 * 1024;
static RUN: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Call {
        id: usize,
        name: String,
        arguments: Value,
    },
    Output {
        text: String,
    },
    Failed {
        error: String,
    },
    Done,
}

/// Retain partial frames across cancellation of `next()` by select. `read_line`
/// would lose consumed bytes when a tool reply wins the select instead.
struct Frames {
    reader: BufReader<ChildStdout>,
    partial: Vec<u8>,
}
impl Frames {
    async fn next(&mut self) -> Result<Event> {
        loop {
            let available = self.reader.fill_buf().await?;
            if available.is_empty() {
                return Err(Error::Adapter(
                    "Python exited before a settlement frame".into(),
                ));
            }
            let end = available.iter().position(|b| *b == b'\n');
            let take = end.map_or(available.len(), |n| n + 1);
            if self.partial.len() + take > MAX_FRAME {
                return Err(Error::Adapter(
                    "Python protocol frame limit exceeded".into(),
                ));
            }
            self.partial.extend_from_slice(&available[..take]);
            self.reader.consume(take);
            if end.is_some() {
                let event = serde_json::from_slice(&self.partial)?;
                self.partial.clear();
                return Ok(event);
            }
        }
    }
}
async fn send(stdin: &mut ChildStdin, value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    if bytes.len() >= MAX_FRAME {
        return Err(Error::Adapter(
            "Python protocol frame limit exceeded".into(),
        ));
    }
    bytes.push(b'\n');
    stdin.write_all(&bytes).await?;
    stdin.flush().await?;
    Ok(())
}
type Settled = (usize, ProgramDispatch);
struct StartLog {
    journal: Arc<dyn ProgramRunJournal>,
    start: ProgramDispatchStart,
    failed: Arc<AtomicBool>,
}
#[async_trait::async_trait]
impl ToolScheduleStart for StartLog {
    async fn before_prepare(&self) -> Result<()> {
        match std::panic::AssertUnwindSafe(async { self.journal.start(&self.start).await })
            .catch_unwind()
            .await
        {
            Ok(Ok(())) => Ok(()),
            _ => {
                self.failed.store(true, Ordering::SeqCst);
                Err(Error::Adapter("program dispatch journal failed".into()))
            }
        }
    }
}
struct Session {
    stdout: String,
    stderr: Vec<u8>,
    pending: FuturesUnordered<BoxFuture<'static, Settled>>,
    settled: Vec<Settled>,
    submitted: usize,
    journal: Option<std::sync::Arc<dyn ProgramRunJournal>>,
    log_work: FuturesUnordered<BoxFuture<'static, Result<()>>>,
    journal_failed: Arc<AtomicBool>,
}
struct Io {
    stdin: ChildStdin,
    frames: Frames,
    stderr: ChildStderr,
}
struct Bindings<'a> {
    definitions: &'a BTreeMap<String, ToolSpec>,
    handle: &'a ToolScheduleHandle,
    limits: &'a ProgramLimitsData,
    prefix: &'a str,
}
impl Session {
    fn settle(&mut self, settled: Settled) -> Result<Value> {
        let response = match &settled.1.result {
            Ok(result) if !result.is_error => match &result.value {
                Some(value) => json!({"id":settled.0,"ok":true,"value":value}),
                None => {
                    json!({"id":settled.0,"ok":false,"error":"tool has no canonical JSON value"})
                }
            },
            Ok(result) => json!({"id":settled.0,"ok":false,"error":result.text_content()}),
            Err(Error::ToolPresented(presentation)) => json!({
                "id":settled.0,"ok":false,"error":presentation.result().text_content()
            }),
            Err(error) => json!({"id":settled.0,"ok":false,"error":error.to_string()}),
        };
        let record = self
            .journal
            .as_ref()
            .map(|_| ProgramDispatchRecord::capture(settled.0, &settled.1));
        self.settled.push(settled);
        if let Some(record) = record {
            let record = record.map_err(|_| self.log_error())?;
            let journal = self.journal.as_ref().expect("captured journal").clone();
            self.log_work
                .push(async move { journal.append(&record).await }.boxed());
        }
        Ok(response)
    }
    fn log_error(&mut self) -> Error {
        self.journal_failed.store(true, Ordering::SeqCst);
        Error::Adapter("program dispatch journal failed".into())
    }
    async fn log_one(&mut self) -> Result<()> {
        if let Some(Err(_)) = self.log_work.next().await {
            return Err(self.log_error());
        }
        Ok(())
    }
    async fn evaluate(
        &mut self,
        io: &mut Io,
        start: &Value,
        bindings: &Bindings<'_>,
    ) -> Result<ProgramStatus> {
        let Bindings {
            definitions,
            handle,
            limits,
            prefix,
        } = bindings;
        let mut chunk = [0; 8192];
        let mut stderr_closed = false;
        send(&mut io.stdin, start).await?;
        loop {
            tokio::select! {
                settled = self.pending.next(), if !self.pending.is_empty() => {
                    let response = self.settle(settled.expect("nonempty pending"))?;
                    send(&mut io.stdin, &response).await?;
                    // Deliver the binding before slow storage. Once the cap is
                    // reached, stop consuming new call frames until one write
                    // completes. Futures remain owned by Session on cancellation.
                    while self.log_work.len() >= limits.parallel {
                        self.log_one().await?;
                    }
                }
                logged = self.log_work.next(), if !self.log_work.is_empty() => {
                    if let Some(Err(_)) = logged { return Err(self.log_error()); }
                }
                event = io.frames.next() => match event? {
                    Event::Call {id, name, arguments} => {
                        if id != self.submitted + 1 || id > limits.calls {
                            return Err(Error::Adapter("Python tool call limit or sequence violated".into()));
                        }
                        let expected = definitions.get(&name).ok_or_else(|| Error::Adapter("undeclared Python tool binding".into()))?;
                        let call = ToolCall::try_call(&format!("{prefix}:{id}"), &name, arguments)?;
                        let ticket = if let Some(journal) = self.journal.clone() {
                            let start = ProgramDispatchStart::try_new(ProgramDispatchStartData { sequence: id, call: call.clone() })
                                .map_err(|_| self.log_error())?;
                            handle.submit_checked_with_start(expected.clone(), call.clone(), Arc::new(StartLog {
                                journal, start, failed: self.journal_failed.clone(),
                            })).await?
                        } else {
                            handle.submit_checked(expected.clone(), call.clone()).await?
                        };
                        self.submitted = id;
                        self.pending.push(async move { (id, ProgramDispatch { call, result: ticket.settled_result().await }) }.boxed());
                    }
                    Event::Output {text} => {
                        if self.stdout.len() + self.stderr.len() + text.len() > limits.output_bytes {
                            return Err(Error::Adapter("Python output limit exceeded".into()));
                        }
                        self.stdout.push_str(&text);
                    }
                    Event::Failed {error} => return Ok(ProgramStatus::Failed(error)),
                    Event::Done => return Ok(ProgramStatus::Completed),
                },
                read = io.stderr.read(&mut chunk), if !stderr_closed => {
                    let count = read?;
                    stderr_closed = count == 0;
                    if self.stdout.len() + self.stderr.len() + count > limits.output_bytes {
                        return Err(Error::Adapter("Python output limit exceeded".into()));
                    }
                    self.stderr.extend_from_slice(&chunk[..count]);
                }
            }
        }
    }
    async fn drain_stderr(&mut self, stderr: &mut ChildStderr, limit: usize) -> Result<()> {
        let mut chunk = [0; 8192];
        loop {
            let count = stderr.read(&mut chunk).await?;
            if count == 0 {
                return Ok(());
            }
            if self.stdout.len() + self.stderr.len() + count > limit {
                return Err(Error::Adapter("Python output limit exceeded".into()));
            }
            self.stderr.extend_from_slice(&chunk[..count]);
        }
    }
}
pub(super) async fn run(
    process: &PythonProcess,
    program: &PythonProgram,
    view: ScopedToolbox,
    parent: Option<&ToolRunContext>,
    cancel: CancellationToken,
) -> Result<ProgramReport> {
    let limits = &process.limits.0;
    let sdk = view.try_python_sdk()?;
    let definitions: BTreeMap<_, _> = sdk
        .definitions()
        .iter()
        .map(|d| (d.name.clone(), d.clone()))
        .collect();
    let (driver, handle) = match parent {
        Some(parent) => {
            ToolScheduleDriver::try_nested(view, parent, limits.parallel, limits.queue_capacity)?
        }
        None => ToolScheduleDriver::try_new(
            view,
            limits.parallel,
            limits.queue_capacity,
            cancel.clone(),
        )?,
    };
    let run = RUN
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Error::Integrity)?;
    // Correlation is carried by the execution context. Embedding the parent's
    // already bounded ID would make a valid 256-byte parent unusable here.
    let prefix = format!("program:{run}");
    let parent_cancel = parent.map_or_else(CancellationToken::new, ToolRunContext::cancellation);
    if cancel.is_cancelled() || parent_cancel.is_cancelled() {
        return Ok(ProgramReport {
            status: ProgramStatus::Cancelled,
            stdout: String::new(),
            stderr: String::new(),
            dispatches: vec![],
        });
    }
    let journal = if let Some(journal) = &process.journal {
        let context = ProgramJournalContext::try_new(ProgramJournalContextData {
            root_call_id: parent.map(|p| p.execution().root_call_id().to_owned()),
            parent: parent.map(|p| p.execution().call().clone()),
        })?;
        Some(
            journal
                .open(&context)
                .await
                .map_err(|_| Error::Adapter("program dispatch journal unavailable".into()))?,
        )
    } else {
        None
    };
    let mut child = Command::new(&process.executable)
        .args(["-I", "-u", "-c", include_str!("python.py")])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut io = Io {
        stdin: child.stdin.take().expect("piped stdin"),
        frames: Frames {
            reader: BufReader::new(child.stdout.take().expect("piped stdout")),
            partial: vec![],
        },
        stderr: child.stderr.take().expect("piped stderr"),
    };
    let start = json!({"code": program.code(), "names": definitions.keys().collect::<Vec<_>>()});
    let evaluation = async {
        let mut session = Session {
            stdout: String::new(),
            stderr: vec![],
            pending: FuturesUnordered::new(),
            settled: vec![],
            submitted: 0,
            journal: journal.clone(),
            log_work: FuturesUnordered::new(),
            journal_failed: Arc::new(AtomicBool::new(false)),
        };
        let bindings = Bindings {
            definitions: &definitions,
            handle: &handle,
            limits,
            prefix: &prefix,
        };
        let mut status = tokio::select! {
            biased;
            _ = cancel.cancelled() => ProgramStatus::Cancelled,
            _ = parent_cancel.cancelled() => ProgramStatus::Cancelled,
            _ = tokio::time::sleep(limits.timeout) => ProgramStatus::TimedOut,
            result = session.evaluate(&mut io, &start, &bindings) => {
                result.unwrap_or_else(|error| ProgramStatus::Failed(error.to_string()))
            }
        };
        // Settlement stops every new program call and abandons queued work.
        // Driver remains polled by join! until started bodies and finalizers drain.
        handle.cancel();
        drop(handle);
        drop(io.stdin);
        if let Err(error) = child.kill().await {
            status = ProgramStatus::Failed(format!("Python process cleanup: {error}"));
        }
        while let Some(settled) = session.pending.next().await {
            let _ = session.settle(settled);
            while session.log_work.len() >= limits.parallel {
                let _ = session.log_one().await;
            }
        }
        while !session.log_work.is_empty() {
            let _ = session.log_one().await;
        }
        // A child may emit stderr immediately before its done frame. Read the
        // remaining pipe after reaping it. A descendant holding the pipe open
        // must not keep the adapter alive indefinitely.
        match tokio::time::timeout(
            Duration::from_millis(100),
            session.drain_stderr(&mut io.stderr, limits.output_bytes),
        )
        .await
        {
            Ok(Ok(())) => (),
            Ok(Err(error)) => status = ProgramStatus::Failed(error.to_string()),
            Err(_) => status = ProgramStatus::Failed("Python stderr did not close".into()),
        }
        session.settled.sort_by_key(|(id, _)| *id);
        let mut stderr = String::from_utf8_lossy(&session.stderr).into_owned();
        let remaining = limits.output_bytes - session.stdout.len();
        if stderr.len() > remaining {
            let mut end = remaining;
            while !stderr.is_char_boundary(end) {
                end -= 1;
            }
            stderr.truncate(end);
            status = ProgramStatus::Failed("Python output limit exceeded".into());
        }
        let journal_failed = session.journal_failed.load(Ordering::SeqCst);
        if journal_failed {
            status = ProgramStatus::Failed("program dispatch journal failed".into());
        }
        (
            ProgramReport {
                status,
                stdout: session.stdout,
                stderr,
                dispatches: session
                    .settled
                    .into_iter()
                    .map(|(_, dispatch)| dispatch)
                    .collect(),
            },
            journal_failed,
        )
    };
    let (driven, (mut report, journal_failed)) = tokio::join!(driver.run(), evaluation);
    if let Err(error) = driven {
        report.status = ProgramStatus::Failed(format!("tool scheduler: {error}"));
    }
    if !journal_failed
        && let Some(journal) = journal
        && journal
            .finish((&report.status).into(), report.dispatches.len())
            .await
            .is_err()
    {
        report.status = ProgramStatus::Failed("program dispatch journal failed".into());
    }
    Ok(report)
}
