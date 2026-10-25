//! Owned, consuming stages for hosts that order policy separately from bodies.
use super::{
    ToolExecution, ToolGuard, ToolMiddleware, ToolPostPolicy, ToolPrePolicy, tool_middleware,
    tool_output::NativeTool,
    tool_post_policy,
    tool_pre_policy::{self, ToolApproval},
    tools::RegisteredTool,
};
use kirin_core::{
    Error, Result, ScopePath, ToolDenial, ToolResult, ToolSpec, canonical_tool_definition,
    validate_arguments,
};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub(super) struct StageCapture {
    pub execution: ToolExecution,
    pub cancel: CancellationToken,
    pub route: Option<Arc<RegisteredTool>>,
    pub path: ScopePath,
    pub guards: Vec<Arc<dyn ToolGuard>>,
    pub middleware: Vec<Arc<dyn ToolMiddleware>>,
    pub pre_policies: Vec<Arc<dyn ToolPrePolicy>>,
    pub post_policies: Vec<Arc<dyn ToolPostPolicy>>,
    pub approval: Option<Arc<dyn ToolApproval>>,
}
struct CapturedExecution {
    execution: ToolExecution,
    cancel: CancellationToken,
    output: Option<Arc<NativeTool>>,
}
enum Completion {
    Post {
        route: Arc<RegisteredTool>,
        policies: Vec<Arc<dyn ToolPostPolicy>>,
        outcome: Result<ToolResult>,
    },
    Final(Result<ToolResult>),
}
enum Preparation {
    Dispatch {
        route: Arc<RegisteredTool>,
        middleware: Vec<Arc<dyn ToolMiddleware>>,
        policies: Vec<Arc<dyn ToolPostPolicy>>,
    },
    Settled(Completion),
}

/// Registry-minted admission, owning the definition and callbacks captured at
/// entry. No body or post-policy has run yet. Consume with `dispatch`, then
/// consume its result with `finish`, including rejected admissions.
///
/// This type cannot be cloned, deserialized or constructed outside the registry.
/// A host scheduler may overlap dispatch futures, while calling preparation and
/// finish in its ordered lane. It must drain dispatched work before returning.
/// Dropping a stage does not run asynchronous policies or finalization.
///
/// ```compile_fail
/// # use kirin_runtime::PreparedTool;
/// async fn replay(prepared: PreparedTool) {
///     let first = prepared.dispatch().await;
///     let second = prepared.dispatch().await;
/// }
/// ```
#[must_use = "consume the admission with dispatch, then finish the dispatched outcome"]
pub struct PreparedTool {
    captured: CapturedExecution,
    preparation: Preparation,
}
/// One settled dispatch, awaiting ordered projection, post-policy and captured
/// output finalization. The body cannot be replayed, and no intermediate result
/// is exposed for a caller to mistake for an accepted final result.
///
/// ```compile_fail
/// # use kirin_runtime::DispatchedTool;
/// async fn replay(dispatched: DispatchedTool) {
///     let first = dispatched.finish().await;
///     let second = dispatched.finish().await;
/// }
/// ```
#[must_use = "consume the dispatched outcome with finish before publishing a result"]
pub struct DispatchedTool {
    captured: CapturedExecution,
    completion: Completion,
}
impl PreparedTool {
    pub fn execution(&self) -> &ToolExecution {
        &self.captured.execution
    }
    /// Whether admission selected the body stage. Later cancellation can still
    /// prevent dispatch; rejected admissions still require `dispatch().finish()`.
    pub fn requires_dispatch(&self) -> bool {
        matches!(self.preparation, Preparation::Dispatch { .. })
    }
    pub async fn dispatch(self) -> DispatchedTool {
        let completion = match self.preparation {
            Preparation::Settled(completion) => completion,
            Preparation::Dispatch {
                route,
                middleware,
                policies,
            } => {
                // Cancellation while a prepared call waits in a scheduler must
                // skip wrappers and body, but still pass ordered post-policy.
                if self.captured.cancel.is_cancelled() {
                    Completion::Post {
                        route,
                        policies,
                        outcome: Err(Error::ToolCancelledBeforeDispatch),
                    }
                } else {
                    let outcome = tool_middleware::dispatch(
                        &route,
                        &self.captured.execution,
                        self.captured.cancel.clone(),
                        &middleware,
                    )
                    .await;
                    if outcome
                        .as_ref()
                        .is_err_and(|error| !matches!(error.tool_cause(), Error::Cancelled))
                    {
                        Completion::Final(outcome)
                    } else {
                        Completion::Post {
                            route,
                            policies,
                            outcome,
                        }
                    }
                }
            }
        };
        DispatchedTool {
            captured: self.captured,
            completion,
        }
    }
}
impl DispatchedTool {
    pub fn execution(&self) -> &ToolExecution {
        &self.captured.execution
    }
    pub async fn finish(self) -> Result<ToolResult> {
        let captured = self.captured;
        let outcome = match self.completion {
            Completion::Post {
                route,
                policies,
                outcome,
            } => {
                tool_post_policy::finish(
                    &route,
                    &captured.execution,
                    outcome,
                    captured.cancel,
                    &policies,
                )
                .await
            }
            Completion::Final(outcome) => outcome,
        };
        match captured.output {
            Some(output) => output.finalize(&captured.execution, outcome),
            None => outcome,
        }
    }
}
pub(super) async fn prepare(capture: StageCapture, expected: Option<&ToolSpec>) -> PreparedTool {
    let StageCapture {
        execution,
        cancel,
        route,
        path,
        guards,
        middleware,
        pre_policies,
        post_policies,
        approval,
    } = capture;
    let captured = CapturedExecution {
        output: route.as_ref().and_then(|route| route.output.clone()),
        execution,
        cancel,
    };
    let admitted = (|| {
        if expected.is_some() && captured.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let route = route.ok_or(Error::ToolDefinitionChanged)?;
        let call = captured.execution.call();
        if let Some(expected) = expected {
            if call.name != expected.name {
                return Err(Error::ToolDefinitionChanged);
            }
            validate_arguments(expected, &call.arguments)?;
            if canonical_tool_definition(expected.clone())? != route.definition {
                return Err(Error::ToolDefinitionChanged);
            }
        } else {
            validate_arguments(&route.definition, &call.arguments)?;
        }
        if captured.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(route)
    })();
    let preparation = match admitted {
        Err(error) => Preparation::Settled(Completion::Final(Err(error))),
        Ok(route) => {
            let admitted = match tool_pre_policy::prepare(
                &captured.execution,
                &path,
                captured.cancel.clone(),
                &pre_policies,
                approval.as_deref(),
            )
            .await
            {
                Ok(()) => check_guards(&guards, &captured.execution),
                Err(error) => Err(error),
            };
            match admitted {
                Err(tool_pre_policy::PreFailure::Pipeline(error)) => {
                    Preparation::Settled(Completion::Final(Err(error)))
                }
                Err(tool_pre_policy::PreFailure::Decision(error)) => {
                    Preparation::Settled(Completion::Post {
                        route,
                        policies: post_policies,
                        outcome: Err(error),
                    })
                }
                Ok(()) if captured.cancel.is_cancelled() => {
                    Preparation::Settled(Completion::Post {
                        route,
                        policies: post_policies,
                        outcome: Err(Error::ToolCancelledBeforeDispatch),
                    })
                }
                Ok(()) => Preparation::Dispatch {
                    route,
                    middleware,
                    policies: post_policies,
                },
            }
        }
    };
    PreparedTool {
        captured,
        preparation,
    }
}
pub(super) fn check_guards(
    guards: &[Arc<dyn ToolGuard>],
    execution: &ToolExecution,
) -> std::result::Result<(), tool_pre_policy::PreFailure> {
    for guard in guards {
        let denial = catch_unwind(AssertUnwindSafe(|| guard.denial_in_context(execution)))
            .map_err(|_| {
                tool_pre_policy::PreFailure::Pipeline(Error::ToolDenied(
                    ToolDenial::try_new("tool guard failed").expect("static valid reason"),
                ))
            })?;
        if let Some(reason) = denial {
            return Err(tool_pre_policy::PreFailure::Decision(Error::ToolDenied(
                reason,
            )));
        }
    }
    Ok(())
}
