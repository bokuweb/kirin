//! Owned post-execute decisions over an immutable, normalized tool result.
use super::tools::RegisteredTool;
use async_trait::async_trait;
use futures::{FutureExt, future::BoxFuture};
use kirin_core::{Error, Result, ToolCall, ToolContext, ToolResult, ToolResultData};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    panic::AssertUnwindSafe,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Decision {
    Accept {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "present_content"
        )]
        content: Option<Vec<Value>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "present_json"
        )]
        value: Option<Value>,
        #[serde(
            default,
            rename = "additionalContexts",
            alias = "additional_contexts",
            skip_serializing_if = "Vec::is_empty"
        )]
        additional_contexts: Vec<ToolContext>,
    },
    Block {
        feedback: Vec<Value>,
        #[serde(
            default,
            rename = "additionalContexts",
            alias = "additional_contexts",
            skip_serializing_if = "Vec::is_empty"
        )]
        additional_contexts: Vec<ToolContext>,
    },
}
fn present_content<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Vec<Value>>, D::Error> {
    Vec::<Value>::deserialize(d).map(Some)
}
fn present_json<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

/// Checked, immutable decision. Accept may replace presentation or canonical
/// native value, never both. JSON null is a value replacement, not absence.
/// Replacement values are bounded here and checked against the captured native
/// tool's output schema before rendering. Failed results cannot gain a value.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct ToolPostDecision(Decision);
impl ToolPostDecision {
    pub fn is_blocked(&self) -> bool {
        matches!(self.0, Decision::Block { .. })
    }
    pub fn replacement_content(&self) -> Option<&[Value]> {
        match &self.0 {
            Decision::Accept { content, .. } => content.as_deref(),
            _ => None,
        }
    }
    pub fn replacement_value(&self) -> Option<&Value> {
        match &self.0 {
            Decision::Accept { value, .. } => value.as_ref(),
            _ => None,
        }
    }
    pub fn feedback(&self) -> Option<&[Value]> {
        match &self.0 {
            Decision::Block { feedback, .. } => Some(feedback),
            _ => None,
        }
    }
    pub fn additional_contexts(&self) -> &[ToolContext] {
        match &self.0 {
            Decision::Accept {
                additional_contexts,
                ..
            }
            | Decision::Block {
                additional_contexts,
                ..
            } => additional_contexts,
        }
    }
    pub fn try_with_contexts(mut self, contexts: Vec<ToolContext>) -> Result<Self> {
        let checked = ToolResult::text("").try_with_contexts(contexts)?;
        match &mut self.0 {
            Decision::Accept {
                additional_contexts,
                ..
            }
            | Decision::Block {
                additional_contexts,
                ..
            } => *additional_contexts = checked.into_data().additional_contexts,
        }
        Ok(self)
    }
    pub fn try_accept(content: Option<Vec<Value>>, value: Option<Value>) -> Result<Self> {
        if content.is_some() && value.is_some() {
            return Err(Error::Invalid(
                "post decision replaces both content and value".into(),
            ));
        }
        let content = content.map(checked_content).transpose()?;
        let value = value.map(checked_json).transpose()?;
        Ok(Self(Decision::Accept {
            content,
            value,
            additional_contexts: vec![],
        }))
    }
    pub fn try_block(feedback: Vec<Value>) -> Result<Self> {
        Ok(Self(Decision::Block {
            feedback: checked_content(feedback)?,
            additional_contexts: vec![],
        }))
    }
}
// Validate owned JSON before cloning or traversing it recursively. The checked
// result's native value validator supplies the shared encoded-size/depth bounds.
fn checked_json(value: Value) -> Result<Value> {
    Ok(ToolResult::try_new(ToolResultData {
        value: Some(value),
        ..ToolResult::text("").into_data()
    })?
    .into_data()
    .value
    .expect("present checked value"))
}
fn checked_content(content: Vec<Value>) -> Result<Vec<Value>> {
    let Value::Array(content) = checked_json(Value::Array(content))? else {
        unreachable!("checked array")
    };
    Ok(ToolResult::try_new(ToolResultData {
        content,
        ..ToolResult::text("").into_data()
    })?
    .into_data()
    .content)
}
impl<'de> Deserialize<'de> for ToolPostDecision {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        match Decision::deserialize(d)? {
            Decision::Accept {
                content,
                value,
                additional_contexts,
            } => Self::try_accept(content, value)
                .and_then(|v| v.try_with_contexts(additional_contexts)),
            Decision::Block {
                feedback,
                additional_contexts,
            } => Self::try_block(feedback).and_then(|v| v.try_with_contexts(additional_contexts)),
        }
        .map_err(serde::de::Error::custom)
    }
}

/// Registration-order waterfall over the same original result. Only the final
/// decision is applied; `next` consumes the remaining listeners and defaults to
/// accept. Callbacks are trusted host adapters: do not detach work or abandon an
/// in-flight continuation. Cancellation awaits settlement before returning.
/// Errors and panics become generic error results, never pre-dispatch denials.
/// The Engine may enforce an outer deadline; this adapter cannot join detached
/// work or guarantee settlement when its owning future is dropped by a caller.
#[async_trait]
pub trait ToolPostPolicy: Send + Sync {
    async fn decide(
        &self,
        call: &ToolCall,
        result: &ToolResult,
        cancel: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision>;
}

pub struct ToolPostNext<'a> {
    state: &'a PostDispatch<'a>,
}
struct PostDispatch<'a> {
    execution: &'a super::ToolExecution,
    call: &'a ToolCall,
    result: &'a ToolResult,
    cancel: CancellationToken,
    policies: &'a [Arc<dyn ToolPostPolicy>],
    cursor: AtomicUsize,
}
impl ToolPostNext<'_> {
    pub fn execution(&self) -> &super::ToolExecution {
        self.state.execution
    }
    pub fn run(&self) -> BoxFuture<'_, Result<ToolPostDecision>> {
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
                            self.state.result,
                            self.state.cancel.clone(),
                            Self { state: self.state },
                        )
                        .await
                }
                None => ToolPostDecision::try_accept(None, None),
            }
        })
    }
}

pub(super) async fn finish(
    tool: &RegisteredTool,
    execution: &super::ToolExecution,
    outcome: Result<ToolResult>,
    cancel: CancellationToken,
    policies: &[Arc<dyn ToolPostPolicy>],
) -> Result<ToolResult> {
    let (result, failure) = match outcome {
        Ok(result) => (result, None),
        Err(error) => {
            let result =
                super::tool_output::failure_result(&error, tool.definition.policy.read_only());
            let identity = result.identity();
            (result, Some((error, identity)))
        }
    };
    let projected = match &tool.output {
        Some(output) => output.project(execution, result),
        None => Ok(result),
    };
    let result = match projected {
        Ok(result) => finish_result(tool, execution, result, cancel, policies).await?,
        Err(_) => super::tool_output::projection_failure(),
    };
    super::tool_output::restore_failure(failure, result)
}

async fn finish_result(
    tool: &RegisteredTool,
    execution: &super::ToolExecution,
    result: ToolResult,
    cancel: CancellationToken,
    policies: &[Arc<dyn ToolPostPolicy>],
) -> Result<ToolResult> {
    let call = execution.call();
    if policies.is_empty() {
        return super::tool_middleware::settle_cancellation(Ok(result), &cancel);
    }
    let state = PostDispatch {
        execution,
        call,
        result: &result,
        cancel: cancel.clone(),
        policies,
        cursor: AtomicUsize::new(0),
    };
    let resolve = async {
        let decision = (ToolPostNext { state: &state }).run().await?;
        let mut contexts = result.additional_contexts.clone();
        if !decision.is_blocked() {
            contexts.extend_from_slice(decision.additional_contexts());
        }
        match decision.0 {
            Decision::Block {
                feedback,
                additional_contexts,
            } => ToolResult::try_new(ToolResultData {
                content: feedback,
                additional_contexts,
                ..ToolResult::error("").into_data()
            }),
            Decision::Accept {
                value: Some(value), ..
            } => {
                if result.is_error {
                    return Err(Error::Invalid("cannot replace failed tool value".into()));
                }
                let output = tool
                    .output
                    .as_ref()
                    .ok_or_else(|| Error::Invalid("tool has no native output contract".into()))?;
                let normalized = output.normalize(call, value).try_with_contexts(contexts)?;
                if normalized.is_error {
                    Ok(normalized)
                } else {
                    normalized.try_with_conclusion(result.concludes_turn)
                }
            }
            Decision::Accept {
                content: Some(content),
                ..
            } => ToolResult::try_new(ToolResultData {
                content,
                model_text: None,
                additional_contexts: contexts,
                ..result.to_data()
            }),
            Decision::Accept { .. } if contexts == result.additional_contexts => Ok(result.clone()),
            Decision::Accept { .. } => result.clone().try_with_contexts(contexts),
        }
    };
    let finalized = match AssertUnwindSafe(resolve).catch_unwind().await {
        Ok(Ok(result)) => result,
        _ => ToolResult::error("tool post-execute policy failed"),
    };
    super::tool_middleware::settle_cancellation(Ok(finalized), &cancel)
}
