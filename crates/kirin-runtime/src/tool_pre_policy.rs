//! Owned asynchronous admission before monotonic guards and body dispatch.
use async_trait::async_trait;
use futures::{FutureExt, future::BoxFuture};
use kirin_core::{Error, Result, ScopePath, ToolCall, ToolDenial};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    panic::AssertUnwindSafe,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

/// Audited reason and optional localized prompt text. Nonempty translations
/// require an English fallback. Locale tags and reasons are bounded single-line
/// values, checked on both construction and decoding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ToolApprovalRequest {
    reason: Option<ToolDenial>,
    display_reason: BTreeMap<String, ToolDenial>,
}
impl ToolApprovalRequest {
    pub fn try_new(
        reason: Option<ToolDenial>,
        display_reason: BTreeMap<String, ToolDenial>,
    ) -> Result<Self> {
        if display_reason.len() > 16
            || !display_reason.is_empty() && !display_reason.contains_key("en")
            || display_reason.keys().any(|locale| {
                locale.is_empty()
                    || locale.len() > 32
                    || !locale
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    || locale.starts_with('-')
                    || locale.ends_with('-')
                    || locale.contains("--")
            })
        {
            return Err(Error::Invalid("tool approval display reason".into()));
        }
        Ok(Self {
            reason,
            display_reason,
        })
    }
    pub fn reason(&self) -> Option<&ToolDenial> {
        self.reason.as_ref()
    }
    pub fn display_reason(&self) -> &BTreeMap<String, ToolDenial> {
        &self.display_reason
    }
}
impl<'de> Deserialize<'de> for ToolApprovalRequest {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            reason: Option<ToolDenial>,
            #[serde(default)]
            display_reason: BTreeMap<String, ToolDenial>,
        }
        let input = Input::deserialize(deserializer)?;
        Self::try_new(input.reason, input.display_reason).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ToolPreDecision {
    Allow,
    Deny(ToolDenial),
    Cancel,
    Ask(ToolApprovalRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolApprovalOutcome {
    AllowedOnce,
    Rejected,
    Cancelled,
    Unavailable,
}

/// Trusted host approval channel. Each ask is bound to this immutable call,
/// scope and admitted request; a grant is for this one execution only. Observe
/// cancellation and settle all owned work before returning. No adapter is
/// called for a global call without an agent scope.
#[async_trait]
pub trait ToolApproval: Send + Sync {
    async fn request(
        &self,
        call: &ToolCall,
        scope: &ScopePath,
        request: &ToolApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ToolApprovalOutcome>;
}

/// Extensible admission in registration order across the visible ancestry.
/// `next` defaults to allow. Mandatory policy belongs in `ToolGuard`, which is
/// checked after this waterfall and approval. Call identity is immutable.
/// Callbacks must not dispatch external effects, detach work or abandon an
/// in-flight continuation. Cancellation waits for their futures to settle.
/// Errors and panics fail closed with a generic reason, never their payload.
/// Cached reads and harness controls do not enter the external tool pipeline.
#[async_trait]
pub trait ToolPrePolicy: Send + Sync {
    async fn decide(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision>;
}

/// Registry-owned immutable continuation. Repeated delegation consumes the
/// remaining listeners rather than restarting them (Cordis waterfall order).
pub struct ToolPreNext<'a> {
    state: &'a PreDispatch<'a>,
}
struct PreDispatch<'a> {
    execution: &'a super::ToolExecution,
    call: &'a ToolCall,
    cancel: CancellationToken,
    policies: &'a [Arc<dyn ToolPrePolicy>],
    cursor: AtomicUsize,
}
impl ToolPreNext<'_> {
    pub fn execution(&self) -> &super::ToolExecution {
        self.state.execution
    }
    pub fn run(&self) -> BoxFuture<'_, Result<ToolPreDecision>> {
        Box::pin(async move {
            let index = self
                .state
                .cursor
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                    Some(n.saturating_add(1).min(self.state.policies.len()))
                })
                .expect("total update");
            match self.state.policies.get(index) {
                Some(policy) => {
                    policy
                        .decide(
                            self.state.call,
                            self.state.cancel.clone(),
                            ToolPreNext { state: self.state },
                        )
                        .await
                }
                None => Ok(ToolPreDecision::Allow),
            }
        })
    }
}

/// A checked policy/guard decision enters post processing. A callback/approval
/// exception bypasses it, even if the callback returned a typed denial error.
pub(super) enum PreFailure {
    Decision(Error),
    Pipeline(Error),
}
impl PreFailure {
    pub(super) fn into_error(self) -> Error {
        match self {
            Self::Decision(error) | Self::Pipeline(error) => error,
        }
    }
}
pub(super) async fn prepare(
    execution: &super::ToolExecution,
    scope: &ScopePath,
    cancel: CancellationToken,
    policies: &[Arc<dyn ToolPrePolicy>],
    approval: Option<&dyn ToolApproval>,
) -> std::result::Result<(), PreFailure> {
    let call = execution.call();
    if cancel.is_cancelled() {
        return Err(PreFailure::Decision(Error::ToolCancelledBeforeDispatch));
    }
    let state = PreDispatch {
        execution,
        call,
        cancel: cancel.clone(),
        policies,
        cursor: AtomicUsize::new(0),
    };
    let resolve = async {
        let decision = ToolPreNext { state: &state }.run().await?;
        let (decision, approval_cancelled) = match decision {
            ToolPreDecision::Ask(request) => match approval {
                None => (
                    ToolPreDecision::Deny(request.reason().cloned().unwrap_or(denial(format!(
                        "tool \"{}\" requires approval (not yet supported)",
                        call.name
                    ))?)),
                    false,
                ),
                Some(_) if scope.components().is_empty() => (
                    ToolPreDecision::Deny(denial(format!(
                        "tool \"{}\" requires approval, but the call has no agent to route it through",
                        call.name
                    ))?),
                    false,
                ),
                Some(adapter) => match adapter
                    .request(call, scope, &request, cancel.clone())
                    .await?
                {
                    ToolApprovalOutcome::AllowedOnce => (ToolPreDecision::Allow, false),
                    ToolApprovalOutcome::Rejected => (
                        ToolPreDecision::Deny(denial(format!(
                            "the user rejected tool \"{}\"",
                            call.name
                        ))?),
                        false,
                    ),
                    ToolApprovalOutcome::Cancelled => (
                        ToolPreDecision::Deny(denial(format!(
                            "approval for tool \"{}\" was cancelled",
                            call.name
                        ))?),
                        true,
                    ),
                    ToolApprovalOutcome::Unavailable => (
                        ToolPreDecision::Deny(denial(format!(
                            "tool \"{}\" requires approval, but no approval channel is available",
                            call.name
                        ))?),
                        false,
                    ),
                },
            },
            decision => (decision, false),
        };
        Ok::<_, Error>((decision, approval_cancelled))
    };
    match AssertUnwindSafe(resolve).catch_unwind().await {
        Ok(Ok((decision, approval_cancelled))) => match decision {
            _ if approval_cancelled && cancel.is_cancelled() => {
                Err(PreFailure::Decision(Error::ToolCancelledBeforeDispatch))
            }
            ToolPreDecision::Allow => Ok(()),
            ToolPreDecision::Deny(reason) => Err(PreFailure::Decision(Error::ToolDenied(reason))),
            ToolPreDecision::Cancel => {
                Err(PreFailure::Decision(Error::ToolCancelledBeforeDispatch))
            }
            ToolPreDecision::Ask(_) => Err(PreFailure::Pipeline(Error::Integrity)),
        },
        Ok(Err(error @ (Error::ToolDenied(_) | Error::ToolCancelledBeforeDispatch))) => {
            Err(PreFailure::Pipeline(error))
        }
        _ => Err(PreFailure::Pipeline(Error::ToolDenied(
            denial("tool pre-execute policy failed".into()).expect("static valid denial"),
        ))),
    }
}
fn denial(reason: String) -> Result<ToolDenial> {
    ToolDenial::try_new(reason)
}
