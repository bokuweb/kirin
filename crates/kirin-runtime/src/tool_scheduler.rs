//! One ordered admission/commit lane with a live bounded body pool.
use super::{DispatchedTool, ScopedToolbox, ToolExecution, ToolExecutionToken, ToolRunContext};
use futures::{FutureExt, future::BoxFuture};
use kirin_core::{Error, Result, ToolCall, ToolResult, ToolSpec};
use std::{collections::VecDeque, future::poll_fn, panic::AssertUnwindSafe, sync::Arc};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

/// Trusted registration metadata, never inferred from model-authored arguments
/// or read-only policy. Must be synchronous and side-effect-free. Only `true`
/// admits overlap; a panic is contained and schedules exclusively.
pub trait ToolConcurrency: Send + Sync {
    fn is_concurrency_safe(&self, call: &ToolCall) -> bool;
}
impl<F: Fn(&ToolCall) -> bool + Send + Sync> ToolConcurrency for F {
    fn is_concurrency_safe(&self, call: &ToolCall) -> bool {
        self(call)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolExecutionMode {
    Parallel,
    Exclusive,
}

/// Host-only ordered start observation, before preparation and pre-policy.
/// Queued calls abandoned before admission never invoke it. Implementations
/// must cooperate: normal cancellation waits for an accepted observation.
#[async_trait::async_trait]
pub trait ToolScheduleStart: Send + Sync {
    async fn before_prepare(&self) -> Result<()>;
}

/// Host observation of a normalized settlement. Capture a bounded owned snapshot
/// synchronously; the returned future runs after publishing the ticket result.
/// Admission and later commits wait for that future, even during cancellation.
/// Dropped tickets still invoke it; abandoned queued calls do not.
pub trait ToolScheduleCommit: Send + Sync {
    fn after_settlement(
        &self,
        call: &ToolCall,
        result: &Result<ToolResult>,
    ) -> BoxFuture<'static, Result<()>>;
}

struct Request {
    call: ToolCall,
    expected: Option<ToolSpec>,
    start: Option<Arc<dyn ToolScheduleStart>>,
    commit: Option<Arc<dyn ToolScheduleCommit>>,
    reply: oneshot::Sender<Result<ToolResult>>,
    _permit: OwnedSemaphorePermit,
}
/// A single consumable result. Dropping it does not revoke an accepted call.
#[must_use = "await result, and drain the driver before closing its outer execution"]
pub struct ToolScheduleTicket {
    reply: oneshot::Receiver<Result<ToolResult>>,
    cancel: CancellationToken,
}
impl ToolScheduleTicket {
    /// Host-only observation of the committed, post-policy/finalizer outcome.
    /// Later queue cancellation does not replace this outcome. It can contain
    /// context from a cancelled body; it does not undo cancellation applied by
    /// the tool pipeline, recover raw body values or imply successful effects.
    /// Queued calls abandoned before admission still return `Cancelled`.
    /// Program bindings must independently stop delivery when their run ends.
    pub async fn settled_result(self) -> Result<ToolResult> {
        self.reply.await.map_err(|_| Error::Cancelled)?
    }
    pub async fn result(self) -> Result<ToolResult> {
        let result = self.reply.await.map_err(|_| Error::Cancelled)?;
        if self.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            result
        }
    }
}
/// Cloneable submission endpoint. FIFO means accepted-send order. Capacity
/// covers queued, running and awaiting-commit requests, not just the channel.
/// Submission backpressure releases only after commit or abandonment.
#[derive(Clone)]
pub struct ToolScheduleHandle {
    tx: mpsc::UnboundedSender<Request>,
    slots: Arc<Semaphore>,
    cancel: CancellationToken,
}
impl ToolScheduleHandle {
    pub async fn submit(&self, call: ToolCall) -> Result<ToolScheduleTicket> {
        self.send(None, call, None, None).await
    }
    pub async fn submit_checked(
        &self,
        expected: ToolSpec,
        call: ToolCall,
    ) -> Result<ToolScheduleTicket> {
        self.send(Some(expected), call, None, None).await
    }
    /// A failed or panicking start observation rejects this call and cancels
    /// the queue, preserving already started cleanup. Private errors are hidden.
    pub async fn submit_checked_with_start(
        &self,
        expected: ToolSpec,
        call: ToolCall,
        start: Arc<dyn ToolScheduleStart>,
    ) -> Result<ToolScheduleTicket> {
        call.validate()?;
        self.send(Some(expected), call, Some(start), None).await
    }
    /// Observe ordered start and settlement. Commit observation failures cancel
    /// queued work and are reported by the driver after started cleanup drains;
    /// the already published tool result remains intact. Private causes are hidden.
    pub async fn submit_checked_with_observers(
        &self,
        expected: ToolSpec,
        call: ToolCall,
        start: Arc<dyn ToolScheduleStart>,
        commit: Arc<dyn ToolScheduleCommit>,
    ) -> Result<ToolScheduleTicket> {
        call.validate()?;
        self.send(Some(expected), call, Some(start), Some(commit))
            .await
    }
    async fn send(
        &self,
        expected: Option<ToolSpec>,
        call: ToolCall,
        start: Option<Arc<dyn ToolScheduleStart>>,
        commit: Option<Arc<dyn ToolScheduleCommit>>,
    ) -> Result<ToolScheduleTicket> {
        let permit = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Err(Error::Cancelled),
            permit = self.slots.clone().acquire_owned() => permit.map_err(|_| Error::Cancelled)?,
        };
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let (reply, receive) = oneshot::channel();
        self.tx
            .send(Request {
                call,
                expected,
                start,
                commit,
                reply,
                _permit: permit,
            })
            .map_err(|_| Error::Cancelled)?;
        Ok(ToolScheduleTicket {
            reply: receive,
            cancel: self.cancel.clone(),
        })
    }
    /// Cancel this run and its children, never the parent. The owner must still
    /// await `ToolScheduleDriver::run` to drain body and policy cleanup.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }
}
enum Parked {
    Running(ToolExecutionToken),
    Settled(Box<DispatchedTool>),
    Rejected(Error),
}
struct Entry {
    request: Request,
    mode: ToolExecutionMode,
    parked: Parked,
}

/// Owned driver. Call `run` once (usually in an owned Tokio task), submit through
/// its handle, then drop all handles to drain normally or cancel and await the
/// driver. Only bodies overlap. Admission and commit share this single lane.
/// An exclusive entry holds the barrier through projection/post/finalization.
///
/// Dropping/aborting the driver aborts Tokio body tasks; it cannot await async
/// cleanup. Normal cancellation instead drains every started pipeline. Hosts
/// must await it before their parent body/turn settles. This is an in-memory
/// scheduler, not a program evaluator or persistent dispatch log.
#[must_use = "run and await the driver; cancellation must drain started executions"]
pub struct ToolScheduleDriver {
    view: ScopedToolbox,
    parent: Option<ToolExecution>,
    max_parallel: usize,
    rx: mpsc::UnboundedReceiver<Request>,
    slots: Arc<Semaphore>,
    cancel: CancellationToken,
}
impl ToolScheduleDriver {
    /// Validate limits before creating either endpoint: 1..=32 bodies,
    /// max_parallel..=4096 total outstanding admissions.
    pub fn try_new(
        view: ScopedToolbox,
        max_parallel: usize,
        capacity: usize,
        cancel: CancellationToken,
    ) -> Result<(Self, ToolScheduleHandle)> {
        Self::create(view, None, max_parallel, capacity, cancel.child_token())
    }
    /// Child dispatches preserve the parent's root/opaque token and actual body
    /// cancellation. Results still belong to the composite: its host must
    /// forward contexts/conclusion and cover nested effects in its policy.
    pub fn try_nested(
        view: ScopedToolbox,
        parent: &ToolRunContext,
        max_parallel: usize,
        capacity: usize,
    ) -> Result<(Self, ToolScheduleHandle)> {
        Self::create(
            view,
            Some(parent.execution().clone()),
            max_parallel,
            capacity,
            parent.cancellation().child_token(),
        )
    }
    fn create(
        view: ScopedToolbox,
        parent: Option<ToolExecution>,
        max_parallel: usize,
        capacity: usize,
        cancel: CancellationToken,
    ) -> Result<(Self, ToolScheduleHandle)> {
        if !(1..=32).contains(&max_parallel) || !(max_parallel..=4096).contains(&capacity) {
            return Err(Error::Invalid("tool scheduler limits".into()));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let slots = Arc::new(Semaphore::new(capacity));
        let handle = ToolScheduleHandle {
            tx,
            slots: slots.clone(),
            cancel: cancel.clone(),
        };
        Ok((
            Self {
                view,
                parent,
                max_parallel,
                rx,
                slots,
                cancel,
            },
            handle,
        ))
    }
    pub async fn run(mut self) -> Result<()> {
        let mut bodies = JoinSet::new();
        let mut commits: VecDeque<Entry> = VecDeque::new();
        let mut pending: Option<Request> = None;
        let mut exclusive = false;
        let mut closed = false;
        let mut cancelled = false;
        let mut observation_failed = false;
        loop {
            if self.cancel.is_cancelled() && !cancelled {
                cancelled = true;
                closed = true;
                self.rx.close();
                self.slots.close();
                if let Some(request) = pending.take() {
                    abandon(request);
                }
                while let Ok(request) = self.rx.try_recv() {
                    abandon(request);
                }
            }
            while let Some(completed) = bodies.try_join_next() {
                park(completed, &mut commits)?;
            }
            if let Some(entry) =
                commits.pop_front_if(|entry| !matches!(entry.parked, Parked::Running(_)))
            {
                let result = match entry.parked {
                    Parked::Settled(dispatched) => (*dispatched).finish().await,
                    Parked::Rejected(error) => Err(error),
                    Parked::Running(_) => unreachable!("checked phase"),
                };
                // Keep the normalized settlement for host observation. The
                // ordinary ticket result still checks cancellation on delivery.
                let observation = entry.request.commit.as_ref().map(|commit| {
                    std::panic::catch_unwind(AssertUnwindSafe(|| {
                        commit.after_settlement(&entry.request.call, &result)
                    }))
                });
                let _ = entry.request.reply.send(result);
                if let Some(observation) = observation {
                    let observed = match observation {
                        Ok(future) => AssertUnwindSafe(future).catch_unwind().await,
                        Err(panic) => Err(panic),
                    };
                    if !matches!(observed, Ok(Ok(()))) {
                        observation_failed = true;
                        self.cancel.cancel();
                    }
                }
                if entry.mode == ToolExecutionMode::Exclusive {
                    exclusive = false;
                }
                continue;
            }
            if pending.is_none() && !closed {
                match self.rx.try_recv() {
                    Ok(request) => pending = Some(request),
                    Err(mpsc::error::TryRecvError::Disconnected) => closed = true,
                    Err(mpsc::error::TryRecvError::Empty) => (),
                }
            }
            if let Some(request) = pending.as_ref() {
                // Re-capture on every pending pass. Classification and the
                // eventual admission share this route/policy snapshot so a
                // concurrent replacement cannot swap an exclusive body into
                // an already granted parallel slot.
                let capture = self.view.capture_snapshot(
                    &request.call,
                    self.cancel.child_token(),
                    self.parent.as_ref(),
                );
                let mode = capture
                    .as_ref()
                    .map_or(ToolExecutionMode::Exclusive, |capture| {
                        super::tools::execution_mode(capture.route.as_deref(), &request.call)
                    });
                let capacity = !exclusive
                    && if mode == ToolExecutionMode::Exclusive {
                        bodies.is_empty()
                    } else {
                        bodies.len() < self.max_parallel
                    };
                if capacity {
                    let request = pending.take().expect("checked request");
                    if mode == ToolExecutionMode::Exclusive {
                        exclusive = true;
                    }
                    let observed = if let Some(start) = &request.start {
                        // This accepted observation remains owned by the lane
                        // even when cancellation arrives during its await.
                        match AssertUnwindSafe(async { start.before_prepare().await })
                            .catch_unwind()
                            .await
                        {
                            Ok(Ok(())) => Ok(()),
                            _ => {
                                self.cancel.cancel();
                                Err(Error::Adapter("tool start observation failed".into()))
                            }
                        }
                    } else {
                        Ok(())
                    };
                    let prepared = match observed.and(capture) {
                        Ok(capture) => Ok(super::tool_stages::prepare(
                            capture,
                            request.expected.as_ref(),
                        )
                        .await),
                        Err(error) => Err(error),
                    };
                    let parked = match prepared {
                        Ok(prepared) if prepared.requires_dispatch() => {
                            let token = prepared.execution().token().clone();
                            let returned_token = token.clone();
                            let (started, first_poll) = oneshot::channel();
                            bodies.spawn(async move {
                                let mut dispatch = Box::pin(prepared.dispatch());
                                let mut started = Some(started);
                                let result = AssertUnwindSafe(poll_fn(move |cx| {
                                    let result = dispatch.as_mut().poll(cx);
                                    if let Some(started) = started.take() {
                                        let _ = started.send(());
                                    }
                                    result
                                }))
                                .catch_unwind()
                                .await
                                .map_err(|_| Error::Adapter("tool dispatch failed".into()));
                                (returned_token, result)
                            });
                            // Launch the first dispatch poll in submission order
                            // before the next admission, without awaiting its body.
                            let _ = first_poll.await;
                            Parked::Running(token)
                        }
                        Ok(prepared) => Parked::Settled(Box::new(prepared.dispatch().await)),
                        Err(error) => Parked::Rejected(error),
                    };
                    commits.push_back(Entry {
                        request,
                        mode,
                        parked,
                    });
                    continue;
                }
            }
            if closed && pending.is_none() && commits.is_empty() && bodies.is_empty() {
                return if observation_failed {
                    Err(Error::Adapter("tool commit observation failed".into()))
                } else {
                    Ok(())
                };
            }
            tokio::select! {
                _ = self.cancel.cancelled(), if !cancelled => (),
                completed = bodies.join_next(), if !bodies.is_empty() => {
                    if let Some(completed) = completed { park(completed, &mut commits)?; }
                }
                request = self.rx.recv(), if pending.is_none() && !closed => {
                    match request { Some(request) => pending = Some(request), None => closed = true }
                }
            }
        }
    }
}
fn abandon(request: Request) {
    let _ = request.reply.send(Err(Error::Cancelled));
}
type BodyResult =
    std::result::Result<(ToolExecutionToken, Result<DispatchedTool>), tokio::task::JoinError>;
fn park(completed: BodyResult, commits: &mut VecDeque<Entry>) -> Result<()> {
    let (token, result) =
        completed.map_err(|_| Error::Adapter("tool scheduler task failed".into()))?;
    let entry = commits
        .iter_mut()
        .find(|entry| matches!(&entry.parked, Parked::Running(current) if current == &token))
        .ok_or_else(|| Error::Invalid("tool scheduler execution correlation".into()))?;
    entry.parked = match result {
        Ok(dispatched) => Parked::Settled(Box::new(dispatched)),
        Err(error) => Parked::Rejected(error),
    };
    Ok(())
}
