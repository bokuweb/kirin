//! Scope-owned around-dispatch waterfall with immutable call identity.
use super::tools::RegisteredTool;
use async_trait::async_trait;
use futures::{FutureExt, future::BoxFuture};
use kirin_core::{Error, Result, ToolCall, ToolResult, ToolResultIdentity};
use std::{
    panic::AssertUnwindSafe,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

/// Trusted host wrappers for retries, deadlines, metrics or result shaping.
/// Visible registrations run in registration order, regardless of ancestor
/// distance. Use guards for mandatory policy: a wrapper may short-circuit or
/// consume later wrappers by delegating repeatedly. Call data is immutable.
///
/// Wrappers must observe cancellation and await all delegated work to quiescence;
/// do not drop an in-flight `next` future or detach work. The registry never
/// abandons an execution when its own cancellation relay fires. Panics are
/// converted to a generic adapter failure. Cached reads and harness controls do
/// not dispatch and therefore do not run these wrappers.
/// `ToolDenied`, `ToolDefinitionChanged` and `ToolCancelledBeforeDispatch`
/// must only describe rejection before external effects; the dispatcher prevents
/// them from hiding a delegated body.
#[async_trait]
pub trait ToolMiddleware: Send + Sync {
    async fn execute(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult>;
}

/// A registry-minted continuation tied to this exact call, route and snapshot.
/// Each delegation consumes the next remaining wrapper. Once all wrappers have
/// been consumed, repeated delegation invokes the same captured backend again.
/// This matches Cordis waterfall semantics; it does not restart inner wrappers.
/// No public constructor can mint or replace a call's continuation.
pub struct ToolNext<'a> {
    state: &'a Dispatch<'a>,
    cancel: CancellationToken,
}
struct Dispatch<'a> {
    execution: &'a super::ToolExecution,
    route: &'a RegisteredTool,
    context: Option<super::ToolRunContext>,
    call: &'a ToolCall,
    middleware: &'a [Arc<dyn ToolMiddleware>],
    cursor: AtomicUsize,
    // Includes dropped in-flight futures conservatively. Only explicit adapter
    // no-dispatch guarantees withdraw an attempted body's effect possibility.
    possible_effects: AtomicUsize,
    canonical: Mutex<Vec<ToolResultIdentity>>,
}
impl ToolNext<'_> {
    pub fn execution(&self) -> &super::ToolExecution {
        self.state.execution
    }
    pub async fn run(&self) -> Result<ToolResult> {
        self.run_stage(self.cancel.child_token()).await
    }
    /// Add cancellation without detaching the inherited caller/delegator token.
    /// Cancellation signals the body, then waits for it to settle. A wrapper can
    /// use a timed token for a deadline and still retain caller cancellation.
    pub async fn run_with_cancellation(&self, additional: CancellationToken) -> Result<ToolResult> {
        let fused = self.cancel.child_token();
        if additional.is_cancelled() {
            fused.cancel();
        }
        let execution = self.run_stage(fused.clone());
        tokio::pin!(execution);
        tokio::select! {
            biased;
            _ = additional.cancelled() => { fused.cancel(); execution.await }
            result = &mut execution => result,
        }
    }
    fn run_stage(&self, cancel: CancellationToken) -> BoxFuture<'_, Result<ToolResult>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            // Saturation keeps the exhausted cursor stable even after repeated
            // terminal delegation; registry capacity bounds the upper value.
            let index = self
                .state
                .cursor
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                    Some(n.saturating_add(1).min(self.state.middleware.len()))
                })
                .expect("total update");
            let outcome = if let Some(wrapper) = self.state.middleware.get(index) {
                let next = ToolNext {
                    state: self.state,
                    cancel: cancel.clone(),
                };
                wrapper.execute(self.state.call, cancel.clone(), next).await
            } else {
                self.state
                    .possible_effects
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_add(1))
                    .map_err(|_| Error::Integrity)?;
                let result = if let Some(native) = &self.state.route.output {
                    native
                        .execute_in_context(
                            self.state.call,
                            cancel.clone(),
                            self.state
                                .context
                                .as_ref()
                                .expect("native dispatch context"),
                        )
                        .await
                } else {
                    self.state
                        .route
                        .backend
                        .execute_checked(
                            &self.state.route.definition,
                            self.state.call,
                            cancel.clone(),
                        )
                        .await
                };
                if result
                    .as_ref()
                    .is_err_and(|error| error.guarantees_no_tool_dispatch())
                {
                    self.state.possible_effects.fetch_sub(1, Ordering::SeqCst);
                }
                if self.state.route.output.is_some()
                    && let Ok(result) = &result
                {
                    self.state
                        .canonical
                        .lock()
                        .map_err(|_| Error::Integrity)?
                        .push(result.identity());
                }
                result
            };
            settle_cancellation(outcome, &cancel)
        })
    }
}

pub(super) async fn dispatch(
    route: &RegisteredTool,
    execution: &super::ToolExecution,
    cancel: CancellationToken,
    middleware: &[Arc<dyn ToolMiddleware>],
) -> Result<ToolResult> {
    let call = execution.call();
    if middleware.is_empty() {
        if let Some(output) = &route.output {
            return output.execute_dispatch(execution, cancel).await;
        }
        return route
            .backend
            .execute_checked(&route.definition, call, cancel)
            .await;
    }
    let context = route
        .output
        .as_ref()
        .map(|_| super::ToolRunContext::try_new(execution, cancel.clone()))
        .transpose()?;
    let _guard = context.as_ref().map(super::ToolRunContext::guard);
    let state = Dispatch {
        execution,
        context,
        route,
        call,
        middleware,
        cursor: AtomicUsize::new(0),
        possible_effects: AtomicUsize::new(0),
        canonical: Mutex::new(Vec::new()),
    };
    let next = ToolNext {
        state: &state,
        cancel,
    };
    let result = AssertUnwindSafe(next.run())
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(Error::Adapter("tool middleware failed".into())));
    let result = if state.possible_effects.load(Ordering::SeqCst) > 0
        && result
            .as_ref()
            .is_err_and(|error| error.guarantees_no_tool_dispatch())
    {
        // These variants promise no external effects. A wrapper cannot erase
        // an already admitted mutation/verification by returning any of them.
        Err(Error::Adapter(
            "tool middleware reported no dispatch after body invocation".into(),
        ))
    } else {
        match (result, &route.output) {
            (Ok(result), Some(output)) if !result.is_error => {
                let canonical = state.canonical.lock().map_err(|_| Error::Integrity)?;
                let is_canonical = canonical.contains(&result.identity());
                drop(canonical);
                if is_canonical {
                    Ok(result)
                } else {
                    Ok(match &result.value {
                        Some(value) => {
                            let normalized = output
                                .normalize(call, value.clone())
                                .try_with_contexts(result.additional_contexts.clone())?;
                            if normalized.is_error {
                                normalized
                            } else {
                                normalized.try_with_conclusion(
                                    state
                                        .context
                                        .as_ref()
                                        .is_some_and(super::ToolRunContext::requested),
                                )?
                            }
                        }
                        None => ToolResult::error("native tool output failed"),
                    })
                }
            }
            (result, _) => result,
        }
    };
    match &state.context {
        Some(context) => context.finish_contexts(result),
        None => result,
    }
}

// An admitted body may have produced durable user context before cancellation.
// Keep it on an error result, without exposing a successful native value.
pub(super) fn settle_cancellation(
    outcome: Result<ToolResult>,
    cancel: &CancellationToken,
) -> Result<ToolResult> {
    match outcome {
        Ok(result) if cancel.is_cancelled() && !result.is_error => {
            if result.additional_contexts.is_empty() {
                Err(Error::Cancelled)
            } else {
                ToolResult::error("tool execution cancelled")
                    .try_with_contexts(result.into_data().additional_contexts)
            }
        }
        outcome => outcome,
    }
}
