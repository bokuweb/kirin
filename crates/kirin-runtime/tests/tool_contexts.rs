use async_trait::async_trait;
use kirin_core::{Result, ToolCall, ToolContext, ToolContextData, ToolResult, ToolSpec, Toolbox};
use kirin_runtime::{
    NativeTool, ScopedRuntime, ToolMiddleware, ToolNext, ToolOutput, ToolPostDecision,
    ToolPostNext, ToolPostPolicy, ToolPresentation, ToolValueExecutor,
};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
fn context(id: &str) -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: id.into(),
        content: vec![json!({"type":"text","text":id})],
        source: json!({"kind":"example","form":"notice","summary":id}),
    })
    .unwrap()
}
fn contexts(value: &Value) -> Vec<ToolContext> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| context(v.as_str().unwrap()))
        .collect()
}
struct Body;
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        Ok(json!(3))
    }
}
struct Output(bool);
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        let presentation = ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )?;
        if self.0 {
            presentation.try_with_contexts(vec![context("render")])
        } else {
            Ok(presentation)
        }
    }
}
struct Wrapper {
    body: Vec<ToolContext>,
    failed: bool,
}
#[async_trait]
impl ToolMiddleware for Wrapper {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        let mut result = next.run().await?.into_data();
        result.is_error = self.failed;
        if self.failed {
            result.value = None;
        }
        result.additional_contexts = self.body.clone();
        ToolResult::try_new(result)
    }
}
struct Policy {
    mode: String,
    contexts: Vec<ToolContext>,
}
#[async_trait]
impl ToolPostPolicy for Policy {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        let decision = match self.mode.as_str() {
            "block" => ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})]),
            "content" => ToolPostDecision::try_accept(
                Some(vec![json!({"type":"text","text":"reviewed"})]),
                None,
            ),
            "value" => ToolPostDecision::try_accept(None, Some(json!(7))),
            "throw" => return Err(kirin_core::Error::Adapter("PRIVATE".into())),
            _ => ToolPostDecision::try_accept(None, None),
        }?;
        decision.try_with_contexts(self.contexts.clone())
    }
}
#[tokio::test]
async fn actual_runtime_context_composition_fixtures() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_contexts.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let mut spec = ToolSpec::try_read("read", json!({"type":"object"}))
            .unwrap()
            .into_data();
        spec.output_schema = Some(json!({"type":"integer"}));
        let spec = ToolSpec::try_new(spec).unwrap();
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(spec.clone(), Arc::new(Body), Arc::new(Output(false))).unwrap(),
            )
            .unwrap();
        owner
            .wrap_tools(
                &registry,
                Arc::new(Wrapper {
                    body: contexts(&case["body"]),
                    failed: case["failed"].as_bool().unwrap(),
                }),
            )
            .unwrap();
        owner
            .after_tools(
                &registry,
                Arc::new(Policy {
                    mode: case["mode"].as_str().unwrap().into(),
                    contexts: contexts(&case["policy"]),
                }),
            )
            .unwrap();
        let result = registry
            .view(&owner)
            .unwrap()
            .execute_checked(
                &spec,
                &ToolCall::try_call("c", "read", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, case["error"].as_bool().unwrap(), "{case}");
        assert_eq!(
            result.additional_contexts,
            contexts(&case["expected"]),
            "{case}"
        );
        assert!(
            !result
                .model_content()
                .unwrap()
                .contains("additionalContexts")
        );
    }
}
#[tokio::test]
async fn native_presentation_preserves_checked_contexts() {
    let mut spec = ToolSpec::try_read("read", json!({"type":"object"}))
        .unwrap()
        .into_data();
    spec.output_schema = Some(json!({"type":"integer"}));
    let tool = NativeTool::try_new(
        ToolSpec::try_new(spec).unwrap(),
        Arc::new(Body),
        Arc::new(Output(true)),
    )
    .unwrap();
    let result = tool
        .execute(
            &ToolCall::try_call("c", "read", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.additional_contexts, vec![context("render")]);
    assert!(
        ToolPresentation::try_new(vec![], None, None)
            .unwrap()
            .try_with_contexts(vec![context("x"); 257])
            .is_err()
    );
}
#[test]
fn policy_contexts_are_checked_on_wire_and_construction() {
    let checked = ToolPostDecision::try_accept(None, None)
        .unwrap()
        .try_with_contexts(vec![context("p")])
        .unwrap();
    let wire = serde_json::to_value(&checked).unwrap();
    assert_eq!(
        serde_json::from_value::<ToolPostDecision>(wire).unwrap(),
        checked
    );
    assert!(
        ToolPostDecision::try_block(vec![])
            .unwrap()
            .try_with_contexts(vec![context("x"); 257])
            .is_err()
    );
    assert!(
        serde_json::from_value::<ToolPostDecision>(
            json!({"kind":"accept","additional_contexts":[{"id":"x","content":[],"source":{}}]})
        )
        .is_err()
    );
}

struct CancelBody;
#[async_trait]
impl ToolValueExecutor for CancelBody {
    async fn execute(&self, _: &ToolCall, cancel: CancellationToken) -> Result<Value> {
        cancel.cancel();
        Ok(json!(3))
    }
}
struct Pass;
#[async_trait]
impl ToolMiddleware for Pass {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        next.run().await
    }
}
struct CancelPolicy;
#[async_trait]
impl ToolPostPolicy for CancelPolicy {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        cancel: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        cancel.cancel();
        ToolPostDecision::try_accept(None, None)?.try_with_contexts(vec![context("policy")])
    }
}
#[tokio::test]
async fn cancellation_after_settlement_retains_contexts_without_successful_value() {
    for (wrapper, post) in [(false, false), (true, false), (false, true), (true, true)] {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let mut data = ToolSpec::try_read("read", json!({"type":"object"}))
            .unwrap()
            .into_data();
        data.output_schema = Some(json!({"type":"integer"}));
        let spec = ToolSpec::try_new(data).unwrap();
        let body: Arc<dyn ToolValueExecutor> = if post {
            Arc::new(Body)
        } else {
            Arc::new(CancelBody)
        };
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(spec.clone(), body, Arc::new(Output(true))).unwrap(),
            )
            .unwrap();
        if wrapper {
            owner.wrap_tools(&registry, Arc::new(Pass)).unwrap();
        }
        if post {
            owner
                .after_tools(&registry, Arc::new(CancelPolicy))
                .unwrap();
        }
        let result = registry
            .view(&owner)
            .unwrap()
            .execute_checked(
                &spec,
                &ToolCall::try_call("c", "read", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert!(result.value.is_none());
        assert_eq!(
            result.additional_contexts,
            if post {
                vec![context("render"), context("policy")]
            } else {
                vec![context("render")]
            }
        );
    }
}
