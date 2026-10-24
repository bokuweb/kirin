//! Definition-owned validation and rendering of canonical native JSON values.
use async_trait::async_trait;
use futures::FutureExt;
use kirin_core::{
    Error, Result, ToolCall, ToolContext, ToolResult, ToolResultData, ToolSpec, Toolbox,
    canonical_tool_definition, validate_arguments, validate_output,
};
use serde_json::Value;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

/// Trusted host body. Observe cancellation and await all effects to quiescence.
#[async_trait]
pub trait ToolValueExecutor: Send + Sync {
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<Value>;
}
/// Pure synchronous presentation of a schema-validated value. Implementations
/// must not perform external effects. Errors and panics produce a redacted tool
/// failure, including when a middleware-authored success is normalized.
pub trait ToolOutput: Send + Sync {
    fn render(&self, arguments: &Value, value: &Value) -> Result<ToolPresentation>;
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
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        if call.name != self.definition.name {
            return Err(Error::ToolDefinitionChanged);
        }
        validate_arguments(&self.definition, &call.arguments)?;
        if cancel.is_cancelled() {
            return Err(Error::ToolCancelledBeforeDispatch);
        }
        let result = AssertUnwindSafe(self.body.execute(call, cancel))
            .catch_unwind()
            .await;
        Ok(match result {
            Ok(Ok(value)) => self.normalize(call, value),
            _ => ToolResult::error("native tool execution failed"),
        })
    }
}
