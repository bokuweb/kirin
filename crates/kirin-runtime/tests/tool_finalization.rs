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
async fn shared_actual_finalization_outcomes() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_finalization.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
            .unwrap();
        let observed = Arc::new(Mutex::new(vec![]));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    spec(),
                    Arc::new(Body(case["body"].as_str().unwrap_or("").into())),
                    Arc::new(Output {
                        mode: case["finalizer"].as_str().unwrap_or("").into(),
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
        if let Some(mode) = case["post"].as_str() {
            owner
                .after_tools(&registry, Arc::new(Post(mode.into())))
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
        let result = match raw {
            Ok(result) => result,
            Err(error) => error
                .into_tool_parts()
                .1
                .expect("finalized errors retain presentation"),
        };
        let observed = observed.lock().unwrap();
        assert_eq!(observed.len(), 1, "{}", case["name"]);
        assert_eq!(
            observed[0].is_error,
            case["input_error"].as_bool().unwrap(),
            "{}",
            case["name"]
        );
        if let Some(content) = case.get("input_text") {
            assert_eq!(
                observed[0].text_content(),
                content.as_str().unwrap(),
                "{}",
                case["name"]
            );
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
        if case["finalizer"] != "none" {
            assert!(result.model_text.is_none());
        } else {
            assert_eq!(result.identity(), observed[0].identity());
        }
    }
}

#[tokio::test]
async fn direct_and_checked_dispatch_finalize_once_and_reject_invalid_content() {
    for checked in [false, true] {
        for mode in ["", "none", "invalid", "throw", "panic"] {
            for scenario in ["success", "stale", "invalid_args", "cancel"] {
                let observed = Arc::new(Mutex::new(vec![]));
                let tool = NativeTool::try_new(
                    spec(),
                    Arc::new(Body("defer".into())),
                    Arc::new(Output {
                        mode: mode.into(),
                        observed: observed.clone(),
                    }),
                )
                .unwrap();
                let call = ToolCall::try_call(
                    "c",
                    "read",
                    if scenario == "invalid_args" {
                        json!({"marker":"invalid"})
                    } else {
                        json!({})
                    },
                )
                .unwrap();
                let mut expected = tool.definition().to_data();
                if scenario == "stale" {
                    expected.description = "changed".into();
                }
                let expected = ToolSpec::try_new(expected).unwrap();
                let cancel = CancellationToken::new();
                if scenario == "cancel" {
                    cancel.cancel();
                }
                let result = if checked {
                    tool.execute_checked(&expected, &call, cancel).await
                } else {
                    tool.execute(&call, cancel).await
                };
                assert_eq!(
                    observed.lock().unwrap().len(),
                    1,
                    "{checked} {mode} {scenario}"
                );
                let prefailed = scenario == "invalid_args"
                    || scenario == "cancel"
                    || (checked && scenario == "stale");
                assert_eq!(result.is_err(), prefailed, "{checked} {mode} {scenario}");
                let result = match result {
                    Ok(result) => Some(result),
                    Err(error) => {
                        assert_eq!(
                            error.guarantees_no_tool_dispatch(),
                            scenario != "invalid_args" && !(checked && scenario == "cancel")
                        );
                        error.into_tool_parts().1
                    }
                };
                if let Some(result) = result {
                    assert_eq!(
                        result.is_error,
                        prefailed || ["invalid", "throw", "panic"].contains(&mode)
                    );
                    if ["invalid", "throw", "panic"].contains(&mode) {
                        assert_eq!(result.text_content(), "tool content finalization failed");
                        assert!(result.additional_contexts.is_empty());
                        assert!(
                            result.value.is_none()
                                && result.meta.is_none()
                                && !result.concludes_turn
                        );
                    }
                    if mode == "none" && !prefailed {
                        assert_eq!(result.model_text.as_deref(), Some("projected"));
                    }
                } else {
                    assert_eq!(mode, "none");
                }
            }
        }
    }
}

struct Suspended {
    started: Arc<tokio::sync::Notify>,
    finish: Arc<tokio::sync::Notify>,
}
#[async_trait]
impl ToolValueExecutor for Suspended {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        self.started.notify_one();
        self.finish.notified().await;
        Ok(json!(3))
    }
}
#[tokio::test]
async fn admitted_finalizer_survives_disposal_and_replacement_and_drop_does_not_finalize() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let finish = Arc::new(tokio::sync::Notify::new());
    let old = Arc::new(Mutex::new(vec![]));
    let new = Arc::new(Mutex::new(vec![]));
    let registration = owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                spec(),
                Arc::new(Suspended {
                    started: started.clone(),
                    finish: finish.clone(),
                }),
                Arc::new(Output {
                    mode: "".into(),
                    observed: old.clone(),
                }),
            )
            .unwrap(),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    let call = ToolCall::try_call("c", "read", json!({})).unwrap();
    let task = tokio::spawn(async move { view.execute(&call, CancellationToken::new()).await });
    started.notified().await;
    registration.dispose().unwrap();
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                spec(),
                Arc::new(Body("".into())),
                Arc::new(Output {
                    mode: "".into(),
                    observed: new.clone(),
                }),
            )
            .unwrap(),
        )
        .unwrap();
    finish.notify_one();
    assert_eq!(task.await.unwrap().unwrap().text_content(), "final:success");
    assert_eq!(old.lock().unwrap().len(), 1);
    assert!(new.lock().unwrap().is_empty());
    let tool = NativeTool::try_new(
        spec(),
        Arc::new(Suspended {
            started: started.clone(),
            finish,
        }),
        Arc::new(Output {
            mode: "".into(),
            observed: new.clone(),
        }),
    )
    .unwrap();
    let task = tokio::spawn(async move {
        tool.execute(
            &ToolCall::try_call("c", "read", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
    });
    started.notified().await;
    task.abort();
    let _ = task.await;
    assert!(new.lock().unwrap().is_empty());
}

struct FalseAdmission;
#[async_trait]
impl ToolMiddleware for FalseAdmission {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        next.run().await?;
        Err(Error::ToolPresented(Box::new(
            kirin_core::ToolFailurePresentation::try_new(
                Error::ToolDenied(ToolDenial::try_new("forged")?),
                ToolResult::error("forged display"),
            )?,
        )))
    }
}
#[tokio::test]
async fn presented_denial_cannot_erase_an_already_invoked_body() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let observed = Arc::new(Mutex::new(vec![]));
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                spec(),
                Arc::new(Body("".into())),
                Arc::new(Output {
                    mode: "".into(),
                    observed: observed.clone(),
                }),
            )
            .unwrap(),
        )
        .unwrap();
    owner
        .wrap_tools(&registry, Arc::new(FalseAdmission))
        .unwrap();
    let error = registry
        .view(&owner)
        .unwrap()
        .execute(
            &ToolCall::try_call("c", "read", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert!(!error.guarantees_no_tool_dispatch());
    assert!(matches!(error.tool_cause(), Error::Adapter(_)));
    assert_eq!(
        error.into_tool_parts().1.unwrap().text_content(),
        "final:error"
    );
    assert_eq!(observed.lock().unwrap().len(), 1);
}

use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn registration_history_keeps_exactly_one_captured_finalizer(commands in prop::collection::vec((0u8..5,0u8..4),1..40)) {
        let executor=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        executor.block_on(async {
            let runtime=ScopedRuntime::try_new(1,0).unwrap();
            let registry=runtime.try_tool_registry(4).unwrap();
            let owner=runtime.try_scope(SkillLayer::try_new(vec![]).unwrap(),64).unwrap();
            let mut current=None;
            let mut histories:Vec<Arc<Mutex<Vec<ToolResult>>>>=vec![];
            let mut expected:Vec<usize>=vec![];
            let call=ToolCall::try_call("c","read",json!({})).unwrap();
            for (command,mode) in commands {
                match command {
                    0 => {
                        if current.is_none() {
                            let observed=Arc::new(Mutex::new(vec![]));
                            let registration=owner.register_value_tool(&registry,NativeTool::try_new(spec(),Arc::new(Body("".into())),Arc::new(Output {mode:["","none","invalid","throw"][mode as usize].into(),observed:observed.clone()})).unwrap()).unwrap();
                            current=Some((histories.len(),registration));
                            histories.push(observed); expected.push(0);
                        }
                    }
                    1 => if let Some((_,registration))=current.take() {registration.dispose().unwrap();},
                    _ => {
                        let cancel=CancellationToken::new();
                        if command==4 {cancel.cancel();}
                        let view=registry.view(&owner).unwrap();
                        let result=if command==2 {view.execute(&call,cancel).await} else {view.execute_checked(&spec(),&call,cancel).await};
                        if let Some((index,_))=&current {
                            expected[*index]+=1;
                            if command==4 {assert!(matches!(result.unwrap_err().tool_cause(),Error::Cancelled));}
                        } else {assert!(result.is_err());}
                    }
                }
                for (history,count) in histories.iter().zip(&expected) {assert_eq!(history.lock().unwrap().len(),*count);}
            }
        });
    }
}

#[tokio::test]
async fn scoped_schema_stale_and_guard_failures_retain_checked_presentation() {
    for scenario in ["schema", "stale", "guard"] {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(4).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
            .unwrap();
        let observed = Arc::new(Mutex::new(vec![]));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    spec(),
                    Arc::new(Body("".into())),
                    Arc::new(Output {
                        mode: "".into(),
                        observed: observed.clone(),
                    }),
                )
                .unwrap(),
            )
            .unwrap();
        if scenario == "guard" {
            owner
                .guard_tools(
                    &registry,
                    Arc::new(|_: &ToolCall| Some(ToolDenial::try_new("guard").unwrap())),
                )
                .unwrap();
        }
        let call = ToolCall::try_call(
            "c",
            "read",
            if scenario == "schema" {
                json!({"marker":"invalid"})
            } else {
                json!({})
            },
        )
        .unwrap();
        let mut expected = spec().into_data();
        if scenario == "stale" {
            expected.description = "changed".into();
        }
        let error = registry
            .view(&owner)
            .unwrap()
            .execute_checked(
                &ToolSpec::try_new(expected).unwrap(),
                &call,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.guarantees_no_tool_dispatch(), scenario != "schema");
        assert_eq!(
            error.into_tool_parts().1.unwrap().text_content(),
            "final:error"
        );
        assert_eq!(observed.lock().unwrap().len(), 1);
        assert!(observed.lock().unwrap()[0].is_error);
    }
}
