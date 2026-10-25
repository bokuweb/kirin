use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

struct Body {
    case: Value,
    retained: Arc<Mutex<Vec<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        panic!("context dispatch required")
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        self.retained.lock().unwrap().push(context.clone());
        if self.case["request"] == true {
            context.conclude_turn()?;
            context.conclude_turn()?;
        }
        if self.case["cancel"] == true {
            cancel.cancel();
            assert!(context.conclude_turn().is_err());
        }
        match self.case["body"].as_str().unwrap() {
            "error" => Err(Error::Adapter("PRIVATE".into())),
            "panic" => panic!("PRIVATE"),
            "invalid" => Ok(json!("invalid")),
            _ => Ok(json!(3)),
        }
    }
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )
    }
}
struct Wrapper(String);
#[async_trait]
impl ToolMiddleware for Wrapper {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        if self.0 == "short" {
            return ToolResult::try_new(ToolResultData {
                value: Some(json!(3)),
                ..ToolResult::text("forged")
                    .try_with_conclusion(true)?
                    .into_data()
            });
        }
        let result = next.run().await?;
        if self.0 == "revive" {
            return ToolResult::try_new(ToolResultData {
                value: Some(json!(3)),
                ..ToolResult::text("revived").into_data()
            });
        }
        if self.0 == "forge" {
            return result.try_with_conclusion(true);
        }
        ToolResult::try_new(result.into_data())
    }
}
struct Post(String);
#[async_trait]
impl ToolPostPolicy for Post {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        match self.0.as_str() {
            "block" => ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})]),
            "content" => ToolPostDecision::try_accept(
                Some(vec![json!({"type":"text","text":"reviewed"})]),
                None,
            ),
            "value" => ToolPostDecision::try_accept(None, Some(json!(7))),
            "throw" => Err(Error::Adapter("PRIVATE".into())),
            _ => ToolPostDecision::try_accept(None, None),
        }
    }
}
#[tokio::test]
async fn actual_runtime_conclusion_fixtures_and_expired_handles() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_conclusion.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let mut spec = ToolSpec::try_read("end", json!({"type":"object"}))
            .unwrap()
            .into_data();
        spec.output_schema = Some(json!({"type":"integer"}));
        let spec = ToolSpec::try_new(spec).unwrap();
        let retained = Arc::new(Mutex::new(vec![]));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    spec.clone(),
                    Arc::new(Body {
                        case: case.clone(),
                        retained: retained.clone(),
                    }),
                    Arc::new(Output),
                )
                .unwrap(),
            )
            .unwrap();
        if case["wrapper"] != "none" {
            owner
                .wrap_tools(
                    &registry,
                    Arc::new(Wrapper(case["wrapper"].as_str().unwrap().into())),
                )
                .unwrap();
        }
        owner
            .after_tools(
                &registry,
                Arc::new(Post(case["post"].as_str().unwrap().into())),
            )
            .unwrap();
        let result = registry
            .view(&owner)
            .unwrap()
            .execute_checked(
                &spec,
                &ToolCall::try_call("call", "end", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await;
        match result {
            Ok(result) => {
                assert_eq!(
                    result.concludes_turn,
                    case["expected"].as_bool().unwrap(),
                    "{case}"
                );
                assert_eq!(result.is_error, case["error"].as_bool().unwrap(), "{case}");
                assert!(!result.text_content().contains("PRIVATE"));
            }
            Err(Error::Cancelled) if case["cancel"] == true => {}
            result => panic!("unexpected {result:?}: {case}"),
        }
        for handle in retained.lock().unwrap().iter() {
            assert!(
                handle.conclude_turn().is_err(),
                "settled handles cannot conclude a later execution"
            );
        }
    }
}

struct PendingBody(Arc<Mutex<Option<ToolRunContext>>>);
#[async_trait]
impl ToolValueExecutor for PendingBody {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        *self.0.lock().unwrap() = Some(context.clone());
        std::future::pending().await
    }
}
#[tokio::test]
async fn dropping_a_native_future_expires_its_control_handle() {
    let retained = Arc::new(Mutex::new(None));
    let mut spec = ToolSpec::try_read("end", json!({"type":"object"}))
        .unwrap()
        .into_data();
    spec.output_schema = Some(json!({"type":"integer"}));
    let native = NativeTool::try_new(
        ToolSpec::try_new(spec).unwrap(),
        Arc::new(PendingBody(retained.clone())),
        Arc::new(Output),
    )
    .unwrap();
    let call = ToolCall::try_call("call", "end", json!({})).unwrap();
    let mut execution = Box::pin(native.execute(&call, CancellationToken::new()));
    assert!(futures::poll!(&mut execution).is_pending());
    let handle = retained.lock().unwrap().clone().unwrap();
    handle.conclude_turn().unwrap();
    drop(execution);
    assert!(handle.conclude_turn().is_err());
}

#[tokio::test]
async fn direct_native_cancellation_cannot_publish_a_successful_conclusion() {
    let mut spec = ToolSpec::try_read("end", json!({"type":"object"}))
        .unwrap()
        .into_data();
    spec.output_schema = Some(json!({"type":"integer"}));
    let retained = Arc::new(Mutex::new(vec![]));
    let native = NativeTool::try_new(
        ToolSpec::try_new(spec).unwrap(),
        Arc::new(Body {
            case: json!({"request":true,"cancel":true,"body":"success"}),
            retained: retained.clone(),
        }),
        Arc::new(Output),
    )
    .unwrap();
    let result = native
        .execute(
            &ToolCall::try_call("call", "end", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await;
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(retained.lock().unwrap()[0].conclude_turn().is_err());
}
