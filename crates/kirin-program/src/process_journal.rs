//! Owned journal work shared by the ordered scheduler and process transport.
use super::*;
use futures::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use kirin_runtime::{ToolScheduleCommit, ToolScheduleStart};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{mpsc, oneshot};

type Ack = oneshot::Sender<Result<()>>;
struct Write {
    record: ProgramDispatchRecord,
    ack: Ack,
}
#[derive(Clone)]
pub(super) struct JournalLog {
    journal: Arc<dyn ProgramRunJournal>,
    tx: mpsc::UnboundedSender<Write>,
    pub(super) failed: CancellationToken,
}
pub(super) struct JournalWorker {
    journal: Arc<dyn ProgramRunJournal>,
    rx: mpsc::UnboundedReceiver<Write>,
    failed: CancellationToken,
    parallel: usize,
}
fn failure() -> Error {
    Error::Adapter("program dispatch journal failed".into())
}
impl JournalWorker {
    pub(super) fn try_new(
        journal: Arc<dyn ProgramRunJournal>,
        parallel: usize,
    ) -> Result<(Self, JournalLog)> {
        if !(1..=32).contains(&parallel) {
            return Err(Error::Invalid("program journal parallelism".into()));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let failed = CancellationToken::new();
        Ok((
            Self {
                journal: journal.clone(),
                rx,
                failed: failed.clone(),
                parallel,
            },
            JournalLog {
                journal,
                tx,
                failed,
            },
        ))
    }
    fn observe(&self, result: Result<()>) {
        if result.is_err() {
            self.failed.cancel();
        }
    }
    pub(super) async fn run(mut self) {
        let mut work: FuturesUnordered<BoxFuture<'static, Result<()>>> = FuturesUnordered::new();
        let mut closed = false;
        loop {
            if closed && work.is_empty() {
                return;
            }
            tokio::select! {
                biased;
                result = work.next(), if !work.is_empty() => self.observe(result.expect("nonempty journal work")),
                command = self.rx.recv(), if !closed => match command {
                    None => closed = true,
                    Some(Write { record, ack }) => {
                        let journal = self.journal.clone();
                        work.push(async move {
                            match std::panic::AssertUnwindSafe(async { journal.append(&record).await }).catch_unwind().await {
                                Ok(result) => result,
                                Err(_) => Err(failure()),
                            }
                        }.boxed());
                        // Poll accepted writes before acknowledging the lane,
                        // including immediately ready failures. Keep ownership
                        // of pending futures when next() returns Pending.
                        while let Some(Some(result)) = work.next().now_or_never() {
                            self.observe(result);
                        }
                        // Match the reference's strict `> maxParallel` rule.
                        // Binding publication precedes this acknowledgment.
                        while work.len() > self.parallel {
                            self.observe(work.next().await.expect("overfull journal work"));
                        }
                        let _ = ack.send(if self.failed.is_cancelled() { Err(failure()) } else { Ok(()) });
                    }
                }
            }
        }
    }
}
impl JournalLog {
    fn capture(
        &self,
        sequence: usize,
        call: &ToolCall,
        result: &Result<ToolResult>,
    ) -> Result<ProgramDispatchRecord> {
        ProgramDispatchRecord::capture(sequence, call, result).map_err(|_| {
            self.failed.cancel();
            failure()
        })
    }
    fn enqueue(&self, record: ProgramDispatchRecord) -> Result<oneshot::Receiver<Result<()>>> {
        let (ack, reply) = oneshot::channel();
        self.tx.send(Write { record, ack }).map_err(|_| {
            self.failed.cancel();
            failure()
        })?;
        Ok(reply)
    }
    /// Queued calls abandoned by the scheduler have no commit observer. Retain
    /// their raw settlements too; the owned worker is drained before finish.
    pub(super) fn abandoned(&self, sequence: usize, dispatch: &ProgramDispatch) -> Result<()> {
        let record = self.capture(sequence, &dispatch.call, &dispatch.result)?;
        self.enqueue(record).map(drop)
    }
    pub(super) fn observer(
        &self,
        start: ProgramDispatchStart,
        observed: Arc<AtomicBool>,
    ) -> Arc<DispatchLog> {
        Arc::new(DispatchLog {
            log: self.clone(),
            start,
            observed,
        })
    }
}
pub(super) struct DispatchLog {
    log: JournalLog,
    start: ProgramDispatchStart,
    observed: Arc<AtomicBool>,
}
#[async_trait::async_trait]
impl ToolScheduleStart for DispatchLog {
    async fn before_prepare(&self) -> Result<()> {
        if self.log.failed.is_cancelled() {
            return Err(failure());
        }
        match std::panic::AssertUnwindSafe(async { self.log.journal.start(&self.start).await })
            .catch_unwind()
            .await
        {
            Ok(Ok(())) => Ok(()),
            _ => {
                self.log.failed.cancel();
                Err(failure())
            }
        }
    }
}
impl ToolScheduleCommit for DispatchLog {
    fn after_settlement(
        &self,
        call: &ToolCall,
        result: &Result<ToolResult>,
    ) -> BoxFuture<'static, Result<()>> {
        self.observed.store(true, Ordering::SeqCst);
        let record = self.log.capture(self.start.data().sequence, call, result);
        let log = self.log.clone();
        async move {
            log.enqueue(record?)?.await.map_err(|_| {
                log.failed.cancel();
                failure()
            })?
        }
        .boxed()
    }
}
