use async_trait::async_trait;
use kirin_core::{
    Error, Result, ToolCall, ToolContext, ToolContextData, ToolDenial, ToolResult, ToolSpec,
    Toolbox,
};
use kirin_runtime::{
    NativeTool, ScopedRuntime, ToolMiddleware, ToolNext, ToolOutput, ToolPostDecision,
    ToolPostNext, ToolPostPolicy, ToolPreDecision, ToolPreNext, ToolPrePolicy, ToolPresentation,
    ToolRunContext, ToolValueExecutor,
};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

fn spec() -> ToolSpec {
    let mut data = ToolSpec::try_read(
        "read",
        json!({"type":"object","properties":{"marker":{"type":"integer"}}}),
    )
    .unwrap()
    .into_data();
    data.output_schema = Some(json!({"type":"integer"}));
    ToolSpec::try_new(data).unwrap()
}
fn context() -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: "deferred".into(),
        content: vec![json!({"type":"text","text":"deferred"})],
        source: json!({"kind":"example","form":"notice","summary":"deferred"}),
    })
    .unwrap()
}
struct Output {
    mode: String,
    project: String,
    projected: Arc<Mutex<Vec<ToolResult>>>,
    observed: Arc<Mutex<Vec<ToolResult>>>,
}
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            Some(json!({"view":"integer"})),
            Some("projected".into()),
        )
    }
    fn project_content(&self, _: &ToolCall, result: &ToolResult) -> Result<Option<Vec<Value>>> {
        self.projected.lock().unwrap().push(result.clone());
        match self.project.as_str() {
            "none" => Ok(None),
            "empty" => Ok(Some(vec![])),
            "throw" => Err(Error::Adapter("PRIVATE_PROJECTION".into())),
            "panic" => panic!("PRIVATE_PROJECTION"),
            _ => Ok(Some(vec![
                json!({"type":"text","text":if result.is_error {"prepared:error"} else {"prepared:success"}}),
            ])),
        }
    }
    fn finalize_content(&self, call: &ToolCall, result: &ToolResult) -> Result<Option<Vec<Value>>> {
        assert_eq!(call.name, "read");
        self.observed.lock().unwrap().push(result.clone());
        match self.mode.as_str() {
            "none" => Ok(None),
            "empty" => Ok(Some(vec![])),
            "throw" => Err(Error::Adapter("PRIVATE_FINALIZER".into())),
            "panic" => panic!("PRIVATE_FINALIZER"),
            "invalid" => Ok(Some(vec![json!(17)])),
            _ => Ok(Some(vec![
                json!({"type":"text","text":if result.is_error {"final:error"} else {"final:success"}}),
            ])),
        }
    }
}
struct Body(String);
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        ctx: &ToolRunContext,
    ) -> Result<Value> {
        match self.0.as_str() {
            "error" => return Err(Error::Adapter("PRIVATE_BODY".into())),
            "panic" => panic!("PRIVATE_BODY"),
            "invalid" => return Ok(json!("invalid")),
            "cancel" => cancel.cancel(),
            "conclude" => ctx.conclude_turn()?,
            "defer" => ctx.defer_context(context())?,
            _ => (),
        }
        Ok(json!(3))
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
        let result = next.run().await?;
        match self.0.as_str() {
            "throw" => Err(Error::Adapter("PRIVATE_WRAPPER".into())),
            "replace" => ToolResult::try_new(kirin_core::ToolResultData {
                value: Some(json!(7)),
                ..ToolResult::text("").into_data()
            }),
            _ => Ok(result),
        }
    }
}
struct Pre(String);
#[async_trait]
impl ToolPrePolicy for Pre {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        _: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        match self.0.as_str() {
            "deny" => Ok(ToolPreDecision::Deny(ToolDenial::try_new("policy")?)),
            "cancel" => Ok(ToolPreDecision::Cancel),
            _ => Err(Error::Adapter("PRIVATE_PRE".into())),
        }
    }
}
struct Post(String, Arc<Mutex<Vec<ToolResult>>>);
#[async_trait]
impl ToolPostPolicy for Post {
    async fn decide(
        &self,
        _: &ToolCall,
        result: &ToolResult,
        _: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        self.1.lock().unwrap().push(result.clone());
        match self.0.as_str() {
            "" => ToolPostDecision::try_accept(None, None),
            "throw" => Err(Error::Adapter("PRIVATE_POST".into())),
            "block" => ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})]),
            "value" => ToolPostDecision::try_accept(None, Some(json!(9))),
            _ => ToolPostDecision::try_accept(
                Some(vec![json!({"type":"text","text":"reviewed"})]),
                None,
            ),
        }
    }
}
#[tokio::test]
async fn shared_actual_projection_outcomes() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_projection.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
            .unwrap();
        let observed = Arc::new(Mutex::new(vec![]));
        let projected = Arc::new(Mutex::new(vec![]));
        let posted = Arc::new(Mutex::new(vec![]));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    spec(),
                    Arc::new(Body(case["body"].as_str().unwrap_or("").into())),
                    Arc::new(Output {
                        mode: case["finalizer"].as_str().unwrap_or("none").into(),
                        project: case["project"].as_str().unwrap().into(),
                        projected: projected.clone(),
                        observed: observed.clone(),
                    }),
                )
                .unwrap(),
            )
            .unwrap();
        if let Some(mode) = case["wrapper"].as_str() {
            owner
                .wrap_tools(&registry, Arc::new(Wrapper(mode.into())))
                .unwrap();
        }
        if let Some(mode) = case["pre"].as_str() {
            owner
                .before_tools(&registry, Arc::new(Pre(mode.into())))
                .unwrap();
        }
        owner
            .after_tools(
                &registry,
                Arc::new(Post(
                    case["post"].as_str().unwrap_or("").into(),
                    posted.clone(),
                )),
            )
            .unwrap();
        if let Some(mode) = case["guard"].as_str() {
            let throws = mode == "throw";
            owner
                .guard_tools(
                    &registry,
                    Arc::new(move |_: &ToolCall| {
                        if throws {
                            panic!("PRIVATE_GUARD");
                        }
                        Some(ToolDenial::try_new("guard").unwrap())
                    }),
                )
                .unwrap();
        }
        let call = ToolCall::try_call(
            "c",
            "read",
            if case["bad_args"] == true {
                json!({"marker":"invalid"})
            } else {
                json!({})
            },
        )
        .unwrap();
        let cancel = CancellationToken::new();
        if case["preaborted"] == true {
            cancel.cancel();
        }
        let raw = registry.view(&owner).unwrap().execute(&call, cancel).await;
        let cause = raw.as_ref().err().map(|e| e.tool_cause());
        if case["pre"] == "deny" {
            assert!(matches!(cause, Some(Error::ToolDenied(_))));
        }
        if case["pre"] == "cancel" {
            assert!(matches!(cause, Some(Error::ToolCancelledBeforeDispatch)));
        }
        if case["body"] == "cancel" {
            assert!(matches!(cause, Some(Error::Cancelled)));
        }
        let result = match raw {
            Ok(result) => result,
            Err(error) => error
                .into_tool_parts()
                .1
                .unwrap_or_else(|| ToolResult::error("untransformed pipeline failure")),
        };
        let observed = observed.lock().unwrap();
        assert_eq!(observed.len(), 1, "{}", case["name"]);
        let projected = projected.lock().unwrap();
        let posted = posted.lock().unwrap();
        assert_eq!(
            projected.len(),
            case["project_calls"].as_u64().unwrap() as usize,
            "{}",
            case["name"]
        );
        assert_eq!(
            posted.len(),
            case["post_calls"].as_u64().unwrap() as usize,
            "{}",
            case["name"]
        );
        if let Some(input) = projected.first() {
            assert_eq!(
                input.is_error,
                case["input_error"] == true,
                "{}",
                case["name"]
            );
        }
        if let Some(text) = case["post_text"].as_str() {
            assert_eq!(posted[0].text_content(), text, "{}", case["name"]);
        }
        assert_eq!(
            result.is_error,
            case["error"].as_bool().unwrap(),
            "{}",
            case["name"]
        );
        assert_eq!(result.value, case.get("value").cloned(), "{}", case["name"]);
        if let Some(text) = case["text"].as_str() {
            assert_eq!(result.text_content(), text, "{}", case["name"]);
        }
        assert_eq!(result.meta, case.get("meta").cloned(), "{}", case["name"]);
        assert_eq!(
            result.additional_contexts.len(),
            case["contexts"].as_u64().unwrap() as usize,
            "{}",
            case["name"]
        );
        assert_eq!(
            result.concludes_turn,
            case["concludes"] == true,
            "{}",
            case["name"]
        );
        if case["project"] == "none" {
            assert_eq!(result.identity(), projected[0].identity());
            assert_eq!(result.model_text.as_deref(), Some("projected"));
        } else if case["post"] == "value" {
            assert_eq!(result.model_text.as_deref(), Some("projected"));
        } else {
            assert!(result.model_text.is_none(), "{}", case["name"]);
        }
        if case["finalizer"] == "replace" {
            assert!(result.model_text.is_none());
        } else if case["project_calls"] != 0 {
            assert_eq!(result.identity(), observed[0].identity());
        }
    }
}
