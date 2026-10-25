use super::process_journal::{JournalLog, JournalWorker};
use super::*;
use futures::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use kirin_core::ToolSpec;
use kirin_runtime::{ToolScheduleDriver, ToolScheduleHandle};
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
    OutputBytes {
        bytes: Vec<u8>,
    },
    Failed {
        error: String,
    },
    Returned {
        value: Value,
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
                    "program exited before a settlement frame".into(),
                ));
            }
            let end = available.iter().position(|b| *b == b'\n');
            let take = end.map_or(available.len(), |n| n + 1);
            if self.partial.len() + take > MAX_FRAME {
                return Err(Error::Adapter(
                    "program protocol frame limit exceeded".into(),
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
            "program protocol frame limit exceeded".into(),
        ));
    }
    bytes.push(b'\n');
    stdin.write_all(&bytes).await?;
    stdin.flush().await?;
    Ok(())
}
type Settled = (usize, ProgramDispatch, Arc<AtomicBool>);
struct Session {
    stdout: String,
    stdout_tail: Vec<u8>,
    returned_value: Option<Value>,
    returned_bytes: usize,
    stderr: Vec<u8>,
    pending: FuturesUnordered<BoxFuture<'static, Settled>>,
    settled: Vec<Settled>,
    submitted: usize,
    journal: Option<JournalLog>,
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
    /// Decode complete UTF-8 prefixes, retaining at most three incomplete bytes
    /// in the host across frames, including process timeout and cancellation.
    fn append_stdout(&mut self, bytes: &[u8], limit: usize) -> Result<()> {
        let mut joined = self.stdout_tail.clone();
        joined.extend_from_slice(bytes);
        let mut end = 0;
        while end < joined.len() {
            match std::str::from_utf8(&joined[end..]) {
                Ok(_) => {
                    end = joined.len();
                    break;
                }
                Err(error) => {
                    end += error.valid_up_to();
                    match error.error_len() {
                        Some(length) => end += length,
                        None => break,
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&joined[..end]);
        if self.stdout.len() + self.stderr.len() + self.returned_bytes + text.len() + joined.len()
            - end
            > limit
        {
            return Err(Error::Adapter("program output limit exceeded".into()));
        }
        self.stdout.push_str(&text);
        self.stdout_tail = joined[end..].to_vec();
        Ok(())
    }
    fn finish_stdout(&mut self, limit: usize) -> Result<()> {
        if !self.stdout_tail.is_empty() {
            self.stdout_tail.clear();
            if self.stdout.len() + self.stderr.len() + self.returned_bytes + '\u{fffd}'.len_utf8()
                > limit
            {
                return Err(Error::Adapter("program output limit exceeded".into()));
            }
            self.stdout.push('\u{fffd}');
        }
        Ok(())
    }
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
        let logged = match &self.journal {
            Some(log) if !settled.2.load(Ordering::SeqCst) => log.abandoned(settled.0, &settled.1),
            _ => Ok(()),
        };
        self.settled.push(settled);
        logged?;
        Ok(response)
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
        let journal_failure = self
            .journal
            .as_ref()
            .map_or_else(CancellationToken::new, |log| log.failed.clone());
        send(&mut io.stdin, start).await?;
        loop {
            tokio::select! {
                biased;
                _ = journal_failure.cancelled() => return Err(Error::Adapter("program dispatch journal failed".into())),
                settled = self.pending.next(), if !self.pending.is_empty() => {
                    let response = self.settle(settled.expect("nonempty pending"))?;
                    send(&mut io.stdin, &response).await?;
                }
                event = io.frames.next() => match event? {
                    Event::Call {id, name, arguments} => {
                        if id != self.submitted + 1 || id > limits.calls {
                            return Err(Error::Adapter("program tool call limit or sequence violated".into()));
                        }
                        let expected = definitions.get(&name).ok_or_else(|| Error::Adapter("undeclared program tool binding".into()))?;
                        let call = ToolCall::try_call(&format!("{prefix}:{id}"), &name, arguments)?;
                        let observed = Arc::new(AtomicBool::new(false));
                        let ticket = if let Some(log) = &self.journal {
                            let start = ProgramDispatchStart::try_new(ProgramDispatchStartData { sequence: id, call: call.clone() })?;
                            let observer = log.observer(start, observed.clone());
                            handle.submit_checked_with_observers(expected.clone(), call.clone(), observer.clone(), observer).await?
                        } else {
                            handle.submit_checked(expected.clone(), call.clone()).await?
                        };
                        self.submitted = id;
                        self.pending.push(Box::pin(async move { (id, ProgramDispatch { call, result: ticket.settled_result().await }, observed) }));
                    }
                    Event::Output {text} => {
                        self.append_stdout(text.as_bytes(), limits.output_bytes)?;
                    }
                    Event::OutputBytes {bytes} => {
                        self.append_stdout(&bytes, limits.output_bytes)?;
                    }
                    Event::Returned {value} => {
                        if self.returned_value.is_some() { return Err(Error::Adapter("duplicate program return value".into())); }
                        let mut checked = ToolResult::text("").into_data();
                        checked.value = Some(value.clone());
                        ToolResult::try_new(checked)?;
                        let bytes = serde_json::to_vec(&value)?.len();
                        if self.stdout.len() + self.stdout_tail.len() + self.stderr.len() + bytes > limits.output_bytes { return Err(Error::Adapter("program output limit exceeded".into())); }
                        self.returned_bytes = bytes;
                        self.returned_value = Some(value);
                    }
                    Event::Failed {error} => return Ok(ProgramStatus::Failed(error)),
                    Event::Done => return Ok(ProgramStatus::Completed),
                },
                read = io.stderr.read(&mut chunk), if !stderr_closed => {
                    let count = read?;
                    stderr_closed = count == 0;
                    if self.stdout.len() + self.stdout_tail.len() + self.stderr.len() + self.returned_bytes + count > limits.output_bytes {
                        return Err(Error::Adapter("program output limit exceeded".into()));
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
            if self.stdout.len()
                + self.stdout_tail.len()
                + self.stderr.len()
                + self.returned_bytes
                + count
                > limit
            {
                return Err(Error::Adapter("program output limit exceeded".into()));
            }
            self.stderr.extend_from_slice(&chunk[..count]);
        }
    }
}
pub(super) async fn run(
    process: &ProcessConfig,
    code: &str,
    options: &ProgramRunOptions,
    view: ScopedToolbox,
    parent: Option<&ToolRunContext>,
    cancel: CancellationToken,
) -> Result<ProgramReport> {
    let limits = &process.limits.data;
    let timeout = options
        .timeout()
        .map_or(process.limits.default_timeout(), |timeout| {
            timeout.capped_at(process.limits.maximum_timeout())
        });
    let specs = match process.interpreter {
        Interpreter::Python => view.try_python_sdk()?.definitions().to_vec(),
        Interpreter::TypeScript => view
            .try_typescript_sdk(kirin_runtime::ProgramFormat::FunctionBody)?
            .definitions()
            .to_vec(),
    };
    let definitions: BTreeMap<_, _> = specs.iter().map(|d| (d.name.clone(), d.clone())).collect();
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
            returned_value: None,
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
    let (journal_worker, journal_log) = match &journal {
        Some(journal) => {
            let (worker, log) = JournalWorker::try_new(journal.clone(), limits.parallel)?;
            (Some(worker), Some(log))
        }
        None => (None, None),
    };
    let journal_failure = journal_log
        .as_ref()
        .map_or_else(CancellationToken::new, |log| log.failed.clone());
    let deadline = tokio::time::Instant::now() + timeout;
    // Keep only native startup paths, matching the reference PTC bootstrap.
    // The program bootstrap clears these before exposing the checked selection.
    let startup_environment = std::env::vars_os().filter(|(name, _)| {
        name.to_str().is_some_and(|name| {
            matches!(
                name.to_ascii_uppercase().as_str(),
                "PATH" | "PATHEXT" | "SYSTEMROOT" | "WINDIR" | "TEMP" | "TMP"
            )
        })
    });
    let arguments: &[&str] = match process.interpreter {
        Interpreter::Python => &["-I", "-u", "-c", include_str!("python.py")],
        Interpreter::TypeScript => &[
            "--disable-warning=ExperimentalWarning",
            "--input-type=module",
            "--eval",
            include_str!("typescript.mjs"),
        ],
    };
    let mut child = Command::new(&process.executable)
        .current_dir(
            options
                .working_directory()
                .unwrap_or(&process.working_directory),
        )
        .env_clear()
        .envs(startup_environment)
        .args(arguments)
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
    let start = json!({"code": code, "names": definitions.keys().collect::<Vec<_>>(), "environment": process.environment});
    let evaluation = async {
        let mut session = Session {
            stdout: String::new(),
            stdout_tail: vec![],
            returned_value: None,
            returned_bytes: 0,
            stderr: vec![],
            pending: FuturesUnordered::new(),
            settled: vec![],
            submitted: 0,
            journal: journal_log,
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
            _ = tokio::time::sleep_until(deadline) => ProgramStatus::TimedOut,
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
            status = ProgramStatus::Failed(format!("program process cleanup: {error}"));
        }
        while let Some(settled) = session.pending.next().await {
            let _ = session.settle(settled);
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
            Err(_) => status = ProgramStatus::Failed("program stderr did not close".into()),
        }
        if let Err(error) = session.finish_stdout(limits.output_bytes) {
            status = ProgramStatus::Failed(error.to_string());
        }
        session.settled.sort_by_key(|(id, _, _)| *id);
        let mut stderr = String::from_utf8_lossy(&session.stderr).into_owned();
        let remaining = limits.output_bytes - session.stdout.len() - session.returned_bytes;
        if stderr.len() > remaining {
            let mut end = remaining;
            while !stderr.is_char_boundary(end) {
                end -= 1;
            }
            stderr.truncate(end);
            status = ProgramStatus::Failed("program output limit exceeded".into());
        }
        ProgramReport {
            status,
            returned_value: session.returned_value,
            stdout: session.stdout,
            stderr,
            dispatches: session
                .settled
                .into_iter()
                .map(|(_, dispatch, _)| dispatch)
                .collect(),
        }
    };
    // All accepted writes stay owned here. Normal cancellation never detaches
    // or aborts storage, including records for abandoned queue entries.
    let work = async {
        if let Some(worker) = journal_worker {
            worker.run().await;
        }
    };
    let (driven, mut report, ()) = tokio::join!(driver.run(), evaluation, work);
    if let Err(error) = driven {
        report.status = ProgramStatus::Failed(format!("tool scheduler: {error}"));
    }
    let journal_failed = journal_failure.is_cancelled();
    if journal_failed {
        report.status = ProgramStatus::Failed("program dispatch journal failed".into());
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
    if report.status != ProgramStatus::Completed {
        report.returned_value = None;
    }
    Ok(report)
}
