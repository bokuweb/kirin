//! Definition-owned validation and rendering of canonical native JSON values.
use async_trait::async_trait;
use futures::FutureExt;
use kirin_core::{
    Error, Result, ToolCall, ToolContext, ToolFailurePresentation, ToolResult, ToolResultData,
    ToolResultIdentity, ToolSpec, Toolbox, canonical_tool_definition, validate_arguments,
    validate_output,
};
use serde_json::Value;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

/// Trusted host body. Observe cancellation and await all effects to quiescence.
#[async_trait]
pub trait ToolValueExecutor: Send + Sync {
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<Value>;
    /// Per-dispatch control; retained handles expire when execution settles.
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        _context: &ToolRunContext,
    ) -> Result<Value> {
        self.execute(call, cancel).await
    }
}
/// Registry-minted context for one native dispatch. Clones share append and turn
/// control requests, which expire together. Read-only identity and cancellation
/// remain available afterward; routing authority belongs to the host's toolbox.
/// No public constructor can forge an execution context.
#[derive(Clone)]
pub struct ToolRunContext {
    execution: super::ToolExecution,
    state: Arc<std::sync::atomic::AtomicU8>,
    deferred: Arc<Mutex<Vec<ToolContext>>>,
    cancel: CancellationToken,
}
impl ToolRunContext {
    pub(crate) fn try_new(
        execution: &super::ToolExecution,
        cancel: CancellationToken,
    ) -> Result<Self> {
        execution.call().validate()?;
        Ok(Self {
            execution: execution.clone(),
            state: Arc::new(std::sync::atomic::AtomicU8::new(0)),
            deferred: Arc::new(Mutex::new(Vec::new())),
            cancel,
        })
    }
    pub fn execution(&self) -> &super::ToolExecution {
        &self.execution
    }
    /// Current body signal, including cancellation added by dispatch wrappers.
    pub fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }
    /// Attach a checked user context to this dispatch's final result. Calls are
    /// ordered across clones, including cancellation cleanup while still live.
    /// An overflow leaves the previously accepted queue unchanged.
    pub fn defer_context(&self, context: ToolContext) -> Result<()> {
        let mut deferred = self.deferred.lock().map_err(|_| Error::Integrity)?;
        if self.state.load(std::sync::atomic::Ordering::SeqCst) > 1 {
            return Err(Error::Invalid("tool execution has settled".into()));
        }
        let mut candidate = deferred.clone();
        candidate.push(context);
        let checked = ToolResult::text("").try_with_contexts(candidate)?;
        *deferred = checked.into_data().additional_contexts;
        Ok(())
    }
    pub fn conclude_turn(&self) -> Result<()> {
        use std::sync::atomic::Ordering;
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.state
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |state| match state {
                0 | 1 => Some(1),
                _ => None,
            })
            .map(|_| ())
            .map_err(|_| Error::Invalid("tool execution has settled".into()))
    }
    pub(crate) fn requested(&self) -> bool {
        self.state.load(std::sync::atomic::Ordering::SeqCst) == 1
    }
    pub(crate) fn guard(&self) -> ToolRunGuard {
        ToolRunGuard(self.clone())
    }
    fn close(&self) -> Vec<ToolContext> {
        // All queue writers hold this mutex and no user callback runs under it.
        // Closing and taking the queue share one linearization point with defer.
        let mut deferred = self.deferred.lock().unwrap_or_else(|e| e.into_inner());
        self.state.store(2, std::sync::atomic::Ordering::SeqCst);
        std::mem::take(&mut *deferred)
    }
    pub(super) fn finish_contexts(&self, result: Result<ToolResult>) -> Result<ToolResult> {
        let mut deferred = self.close();
        if deferred.is_empty() {
            return result;
        }
        let result = match result {
            Ok(result) => result,
            Err(Error::Cancelled) => ToolResult::error("tool execution cancelled"),
            Err(error) => return Err(error),
        };
        deferred.extend_from_slice(&result.additional_contexts);
        Ok(result
            .try_with_contexts(deferred)
            .unwrap_or_else(|_| ToolResult::error("tool deferred contexts exceeded limits")))
    }
}
pub(crate) struct ToolRunGuard(ToolRunContext);
impl Drop for ToolRunGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}
/// Pure synchronous presentation of a schema-validated value. Implementations
/// must not perform external effects. Errors and panics produce a redacted tool
/// failure, including when a middleware-authored success is normalized.
pub trait ToolOutput: Send + Sync {
    /// Execution-aware variant; existing content projectors remain supported.
    fn project_execution(
        &self,
        execution: &super::ToolExecution,
        result: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        self.project_content(execution.call(), result)
    }
    /// Execution-aware finalizer, including failures that bypass post policies.
    fn finalize_execution(
        &self,
        execution: &super::ToolExecution,
        result: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        self.finalize_content(execution.call(), result)
    }
    fn render(&self, arguments: &Value, value: &Value) -> Result<ToolPresentation>;
    /// Prepare content once before post policies. Policy replacements remain
    /// authoritative. Pipeline failures that bypass post policies skip this hook.
    /// None preserves the result; replacement clears the model_text projection.
    fn project_content(
        &self,
        _call: &ToolCall,
        _result: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        Ok(None)
    }
    /// Last-mile content transform, called once after post-policy, including
    /// normalized failures that bypass post-policy. The captured definition owns
    /// this callback. None preserves the result; replacement clears model_text.
    /// Other fields and dispatch authority remain registry-owned. Failures and
    /// panics produce a redacted error without invoking this callback again.
    fn finalize_content(
        &self,
        _call: &ToolCall,
        _result: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        Ok(None)
    }
}
/// Checked presentation; neither content nor metadata can replace canonical data.
#[derive(Debug, Clone)]
pub struct ToolPresentation {
    content: Vec<Value>,
    meta: Option<Value>,
    model_text: Option<String>,
    additional_contexts: Vec<ToolContext>,
}
impl ToolPresentation {
    pub fn try_new(
        content: Vec<Value>,
        meta: Option<Value>,
        model_text: Option<String>,
    ) -> Result<Self> {
        let checked = ToolResult::try_new(ToolResultData {
            content,
            meta,
            model_text,
            ..ToolResult::text("").into_data()
        })?
        .into_data();
        Ok(Self {
            content: checked.content,
            meta: checked.meta,
            model_text: checked.model_text,
            additional_contexts: vec![],
        })
    }
    pub fn try_with_contexts(mut self, contexts: Vec<ToolContext>) -> Result<Self> {
        let checked = ToolResult::text("").try_with_contexts(contexts)?;
        self.additional_contexts = checked.into_data().additional_contexts;
        Ok(self)
    }
}
/// Immutable definition, body and output contract. Output schemas are required;
/// arbitrary JSON values are distinct from MCP's object-only structured content.
#[derive(Clone)]
pub struct NativeTool {
    definition: ToolSpec,
    body: Arc<dyn ToolValueExecutor>,
    output: Arc<dyn ToolOutput>,
}
impl NativeTool {
    pub fn try_new(
        definition: ToolSpec,
        body: Arc<dyn ToolValueExecutor>,
        output: Arc<dyn ToolOutput>,
    ) -> Result<Self> {
        let definition = canonical_tool_definition(definition)?;
        if definition.output_schema.is_none() || definition.local {
            return Err(Error::Invalid(
                "native tool requires an output schema and external dispatch".into(),
            ));
        }
        Ok(Self {
            definition,
            body,
            output,
        })
    }
    pub fn definition(&self) -> &ToolSpec {
        &self.definition
    }
    pub(super) fn normalize(&self, call: &ToolCall, value: Value) -> ToolResult {
        let result = catch_unwind(AssertUnwindSafe(|| -> Result<ToolResult> {
            let checked = ToolResult::try_new(ToolResultData {
                value: Some(value),
                ..ToolResult::text("").into_data()
            })?;
            validate_output(&self.definition, &checked)?;
            let presentation = self.output.render(
                &call.arguments,
                checked.value.as_ref().expect("checked value"),
            )?;
            ToolResult::try_new(ToolResultData {
                content: presentation.content,
                meta: presentation.meta,
                model_text: presentation.model_text,
                additional_contexts: presentation.additional_contexts,
                ..checked.into_data()
            })
        }));
        match result {
            Ok(Ok(result)) => result,
            _ => ToolResult::error("native tool output failed"),
        }
    }
}
impl NativeTool {
    pub(super) fn project(
        &self,
        execution: &super::ToolExecution,
        result: ToolResult,
    ) -> Result<ToolResult> {
        match catch_unwind(AssertUnwindSafe(|| -> Result<ToolResult> {
            match self.output.project_execution(execution, &result)? {
                None => Ok(result),
                Some(content) => ToolResult::try_new(ToolResultData {
                    content,
                    model_text: None,
                    ..result.into_data()
                }),
            }
        })) {
            Ok(Ok(result)) => Ok(result),
            _ => Err(Error::Adapter("tool content projection failed".into())),
        }
    }
    fn project_dispatch(
        &self,
        execution: &super::ToolExecution,
        outcome: Result<ToolResult>,
        cancel: &CancellationToken,
    ) -> Result<ToolResult> {
        let (result, failure) = match outcome {
            Ok(result) => (result, None),
            Err(error) if matches!(error.tool_cause(), Error::Cancelled) => {
                let result = failure_result(&error, self.definition.policy.read_only());
                let identity = result.identity();
                (result, Some((error, identity)))
            }
            error => return error,
        };
        let result = self
            .project(execution, result)
            .unwrap_or_else(|_| projection_failure());
        let result = super::tool_middleware::settle_cancellation(Ok(result), cancel)?;
        restore_failure(failure, result)
    }
    pub(super) fn finalize(
        &self,
        execution: &super::ToolExecution,
        outcome: Result<ToolResult>,
    ) -> Result<ToolResult> {
        let candidate = match &outcome {
            Ok(result) => result.clone(),
            Err(error) => failure_result(error, self.definition.policy.read_only()),
        };
        let replacement = catch_unwind(AssertUnwindSafe(|| {
            self.output
                .finalize_execution(execution, &candidate)?
                .map(|content| {
                    ToolResult::try_new(ToolResultData {
                        content,
                        model_text: None,
                        ..candidate.to_data()
                    })
                })
                .transpose()
        }));
        let result = match replacement {
            Ok(Ok(None)) => return outcome,
            Ok(Ok(Some(result))) => result,
            _ => ToolResult::error("tool content finalization failed"),
        };
        match outcome {
            Ok(_) => Ok(result),
            Err(error) => Err(Error::ToolPresented(Box::new(
                ToolFailurePresentation::try_new(error, result)?,
            ))),
        }
    }
    pub(super) async fn execute_dispatch(
        &self,
        execution: &super::ToolExecution,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        let call = execution.call();
        if call.name != self.definition.name {
            return Err(Error::ToolDefinitionChanged);
        }
        validate_arguments(&self.definition, &call.arguments)?;
        if cancel.is_cancelled() {
            return Err(Error::ToolCancelledBeforeDispatch);
        }
        let context = ToolRunContext::try_new(execution, cancel.clone())?;
        let _guard = context.guard();
        let result = self.execute_in_context(call, cancel, &context).await;
        context.finish_contexts(result)
    }
    pub(super) async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<ToolResult> {
        if call.name != self.definition.name {
            return Err(Error::ToolDefinitionChanged);
        }
        validate_arguments(&self.definition, &call.arguments)?;
        if cancel.is_cancelled() {
            return Err(Error::ToolCancelledBeforeDispatch);
        }
        let mut context = context.clone();
        context.cancel = cancel.clone();
        let result = AssertUnwindSafe(self.body.execute_in_context(call, cancel.clone(), &context))
            .catch_unwind()
            .await;
        let result = match result {
            Ok(Ok(value)) => {
                let result = self.normalize(call, value);
                if result.is_error {
                    result
                } else {
                    result.try_with_conclusion(context.requested())?
                }
            }
            _ => ToolResult::error("native tool execution failed"),
        };
        match super::tool_middleware::settle_cancellation(Ok(result), &cancel) {
            // A started body with deferred context has a materialized failure
            // for wrappers to inspect. The outer dispatch adds its FIFO once.
            Err(Error::Cancelled)
                if !context
                    .deferred
                    .lock()
                    .map_err(|_| Error::Integrity)?
                    .is_empty() =>
            {
                Ok(ToolResult::error("tool execution cancelled"))
            }
            result => result,
        }
    }
}

#[async_trait]
impl Toolbox for NativeTool {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.definition.clone()])
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        if expected == &self.definition {
            Ok(())
        } else {
            Err(Error::ToolDefinitionChanged)
        }
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        let execution = super::ToolExecution::try_new(
            call,
            (call.name == self.definition.name).then_some(&self.definition),
            None,
        )?;
        let result = if cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else if expected != &self.definition {
            Err(Error::ToolDefinitionChanged)
        } else {
            let result = self.execute_dispatch(&execution, cancel.clone()).await;
            self.project_dispatch(&execution, result, &cancel)
        };
        self.finalize(&execution, result)
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        let execution = super::ToolExecution::try_new(
            call,
            (call.name == self.definition.name).then_some(&self.definition),
            None,
        )?;
        let result = self.execute_dispatch(&execution, cancel.clone()).await;
        let result = self.project_dispatch(&execution, result, &cancel);
        self.finalize(&execution, result)
    }
}

pub(super) fn projection_failure() -> ToolResult {
    ToolResult::error("tool content projection failed")
}
pub(super) fn failure_result(error: &Error, read_only: bool) -> ToolResult {
    if let Error::ToolPresented(presentation) = error {
        return presentation.result().clone();
    }
    ToolResult::error(match error.tool_cause() {
        Error::ToolDenied(reason) => format!("TOOL_DENIED: {reason}"),
        Error::ToolDefinitionChanged => {
            "TOOL_DEFINITION_CHANGED: request a new call using the current definition".into()
        }
        Error::Cancelled | Error::ToolCancelledBeforeDispatch => "CANCELLED".into(),
        _ if read_only => "TOOL_TRANSPORT_ERROR".into(),
        _ => "TOOL_OUTCOME_UNKNOWN: verify external state".into(),
    })
}
pub(super) fn restore_failure(
    failure: Option<(Error, ToolResultIdentity)>,
    result: ToolResult,
) -> Result<ToolResult> {
    match failure {
        None => Ok(result),
        Some((error, identity)) if identity == result.identity() => Err(error),
        Some((error, _)) => Err(Error::ToolPresented(Box::new(
            ToolFailurePresentation::try_new(error, result)?,
        ))),
    }
}
