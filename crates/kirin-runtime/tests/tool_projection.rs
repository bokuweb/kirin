use async_trait::async_trait;
use kirin_core::{Error, Result, ToolCall, ToolDenial, ToolResult, ToolSpec, Toolbox};
use kirin_runtime::{
    NativeTool, ScopedRuntime, ToolOutput, ToolPostDecision, ToolPostNext, ToolPostPolicy,
    ToolPreDecision, ToolPreNext, ToolPrePolicy, ToolPresentation, ToolValueExecutor,
};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Trace = Arc<Mutex<Vec<String>>>;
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
fn call() -> ToolCall {
    ToolCall::try_call("c", "read", json!({})).unwrap()
}
struct Body;
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        Ok(json!(3))
    }
}
struct Output {
    trace: Trace,
    mode: &'static str,
}
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        self.trace.lock().unwrap().push(format!("render:{value}"));
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            Some(json!({"kind":"number"})),
            Some("old projection".into()),
        )
    }
    fn project_content(&self, _: &ToolCall, result: &ToolResult) -> Result<Option<Vec<Value>>> {
        self.trace
            .lock()
            .unwrap()
            .push(format!("project:{}", result.is_error));
        match self.mode {
            "none" => Ok(None),
            "throw" => Err(Error::Adapter("PRIVATE_PROJECTION".into())),
            "panic" => panic!("PRIVATE_PROJECTION"),
            "invalid" => Ok(Some(vec![json!(17)])),
            _ => Ok(Some(vec![json!({"type":"text","text":"prepared"})])),
        }
    }
    fn finalize_content(&self, _: &ToolCall, result: &ToolResult) -> Result<Option<Vec<Value>>> {
        self.trace
            .lock()
            .unwrap()
            .push(format!("final:{}", result.is_error));
        Ok(None)
    }
}
struct Post {
    trace: Trace,
    value: bool,
}
#[async_trait]
impl ToolPostPolicy for Post {
    async fn decide(
        &self,
        _: &ToolCall,
        result: &ToolResult,
        _: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        self.trace.lock().unwrap().push(format!(
            "post:{}:{}",
            result.is_error,
            result.text_content()
        ));
        if self.value {
            ToolPostDecision::try_accept(None, Some(json!(9)))
        } else {
            ToolPostDecision::try_accept(Some(vec![json!({"type":"text","text":"reviewed"})]), None)
        }
    }
}
struct Pre(bool);
#[async_trait]
impl ToolPrePolicy for Pre {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        _: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        if self.0 {
            Ok(ToolPreDecision::Deny(ToolDenial::try_new("policy")?))
        } else {
            Err(Error::Adapter("PRIVATE_PRE".into()))
        }
    }
}
async fn setup(
    mode: &'static str,
    pre: Option<bool>,
    value: bool,
) -> (impl Toolbox, Trace, kirin_runtime::RuntimeScope) {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let trace = Trace::default();
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                spec(),
                Arc::new(Body),
                Arc::new(Output {
                    trace: trace.clone(),
                    mode,
                }),
            )
            .unwrap(),
        )
        .unwrap();
    owner
        .after_tools(
            &registry,
            Arc::new(Post {
                trace: trace.clone(),
                value,
            }),
        )
        .unwrap();
    if let Some(deny) = pre {
        owner.before_tools(&registry, Arc::new(Pre(deny))).unwrap();
    }
    (registry.view(&owner).unwrap(), trace, owner)
}
#[tokio::test]
async fn projection_precedes_post_and_value_replacement_does_not_project_again() {
    for value in [false, true] {
        let (view, trace, _owner) = setup("replace", None, value).await;
        let result = view
            .execute(&call(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.text_content(), if value { "9" } else { "reviewed" });
        assert_eq!(result.value, Some(json!(if value { 9 } else { 3 })));
        assert_eq!(result.meta, Some(json!({"kind":"number"})));
        assert_eq!(
            *trace.lock().unwrap(),
            if value {
                vec![
                    "render:3",
                    "project:false",
                    "post:false:prepared",
                    "render:9",
                    "final:false",
                ]
            } else {
                vec![
                    "render:3",
                    "project:false",
                    "post:false:prepared",
                    "final:false",
                ]
            }
        );
    }
}
#[tokio::test]
async fn denial_enters_projection_and_post_but_policy_exceptions_bypass_both() {
    for deny in [false, true] {
        let (view, trace, _owner) = setup("replace", Some(deny), false).await;
        let error = view
            .execute(&call(), CancellationToken::new())
            .await
            .unwrap_err();
        assert!(error.guarantees_no_tool_dispatch());
        if deny {
            assert_eq!(
                error.into_tool_parts().1.unwrap().text_content(),
                "reviewed"
            );
            assert_eq!(
                *trace.lock().unwrap(),
                vec!["project:true", "post:true:prepared", "final:true"]
            );
        } else {
            assert_eq!(*trace.lock().unwrap(), vec!["final:true"]);
        }
    }
}
#[tokio::test]
async fn failed_projection_skips_post_and_redacts_all_success_fields() {
    for mode in ["throw", "panic", "invalid"] {
        let (view, trace, _owner) = setup(mode, None, false).await;
        let result = view
            .execute(&call(), CancellationToken::new())
            .await
            .unwrap();
        assert!(result.is_error);
        assert_eq!(result.text_content(), "tool content projection failed");
        assert!(result.value.is_none() && result.meta.is_none() && result.model_text.is_none());
        assert!(result.additional_contexts.is_empty() && !result.concludes_turn);
        assert_eq!(
            *trace.lock().unwrap(),
            vec!["render:3", "project:false", "final:true"]
        );
    }
}

#[tokio::test]
async fn direct_and_checked_projection_preserve_model_text_only_for_no_replacement() {
    for checked in [false, true] {
        for mode in ["replace", "none", "invalid"] {
            let trace = Trace::default();
            let tool = NativeTool::try_new(
                spec(),
                Arc::new(Body),
                Arc::new(Output {
                    trace: trace.clone(),
                    mode,
                }),
            )
            .unwrap();
            let result = if checked {
                tool.execute_checked(tool.definition(), &call(), CancellationToken::new())
                    .await
            } else {
                tool.execute(&call(), CancellationToken::new()).await
            }
            .unwrap();
            assert_eq!(result.is_error, mode == "invalid");
            assert_eq!(
                result.text_content(),
                match mode {
                    "none" => "3",
                    "invalid" => "tool content projection failed",
                    _ => "prepared",
                }
            );
            assert_eq!(
                result.model_text.as_deref(),
                if mode == "none" {
                    Some("old projection")
                } else {
                    None
                }
            );
            assert_eq!(
                *trace.lock().unwrap(),
                vec![
                    "render:3",
                    "project:false",
                    if mode == "invalid" {
                        "final:true"
                    } else {
                        "final:false"
                    }
                ]
            );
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
async fn captured_projection_survives_replacement_and_drop_does_not_project() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let finish = Arc::new(tokio::sync::Notify::new());
    let old = Trace::default();
    let new = Trace::default();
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
                    trace: old.clone(),
                    mode: "replace",
                }),
            )
            .unwrap(),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    let task = tokio::spawn(async move { view.execute(&call(), CancellationToken::new()).await });
    started.notified().await;
    registration.dispose().unwrap();
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                spec(),
                Arc::new(Body),
                Arc::new(Output {
                    trace: new.clone(),
                    mode: "invalid",
                }),
            )
            .unwrap(),
        )
        .unwrap();
    finish.notify_one();
    assert_eq!(task.await.unwrap().unwrap().text_content(), "prepared");
    assert_eq!(
        *old.lock().unwrap(),
        vec!["render:3", "project:false", "final:false"]
    );
    assert!(new.lock().unwrap().is_empty());
    let tool = NativeTool::try_new(
        spec(),
        Arc::new(Suspended {
            started: started.clone(),
            finish,
        }),
        Arc::new(Output {
            trace: new.clone(),
            mode: "replace",
        }),
    )
    .unwrap();
    let task = tokio::spawn(async move { tool.execute(&call(), CancellationToken::new()).await });
    started.notified().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(new.lock().unwrap().is_empty());
}

struct HistoryPre(u8);
#[async_trait]
impl ToolPrePolicy for HistoryPre {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        _: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        match self.0 {
            0 => Ok(ToolPreDecision::Allow),
            1 => Ok(ToolPreDecision::Deny(ToolDenial::try_new("history")?)),
            2 => Ok(ToolPreDecision::Cancel),
            _ => Err(Error::ToolDenied(ToolDenial::try_new(
                "typed callback error",
            )?)),
        }
    }
}
#[derive(Clone, Debug)]
enum Command {
    Register(u8),
    Remove,
    SetPre(u8),
    RemovePre,
    Execute {
        checked: bool,
        cancelled: bool,
        stale: bool,
    },
}
use proptest::prelude::*;
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        2 => (0u8..3).prop_map(Command::Register),
        1 => Just(Command::Remove),
        2 => (0u8..4).prop_map(Command::SetPre),
        1 => Just(Command::RemovePre),
        5 => (any::<bool>(), any::<bool>(), any::<bool>()).prop_map(|(checked,cancelled,stale)| Command::Execute {checked,cancelled,stale}),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn projection_histories_match_independent_stage_model(commands in prop::collection::vec(command(),1..50)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let runtime = ScopedRuntime::try_new(1,0).unwrap();
            let registry = runtime.try_tool_registry(4).unwrap();
            let owner = runtime.try_scope(SkillLayer::try_new(vec![]).unwrap(),64).unwrap();
            let post_trace = Trace::default();
            owner.after_tools(&registry, Arc::new(Post {trace: post_trace.clone(),value:false})).unwrap();
            let mut current = None;
            let mut pre_registration = None;
            let mut model_route: Option<(usize,u8)> = None;
            let mut model_pre = 0;
            let mut histories: Vec<Trace> = vec![];
            let mut expected: Vec<Vec<String>> = vec![];
            let mut expected_posts: Vec<String> = vec![];
            for (step, command) in commands.iter().enumerate() {
                match *command {
                    Command::Register(mode) => {
                        if let Some(registration) = current.take() { kirin_runtime::ScopeRegistration::dispose(&registration).unwrap(); }
                        let trace = Trace::default();
                        current = Some(owner.register_value_tool(&registry,NativeTool::try_new(spec(),Arc::new(Body),Arc::new(Output {trace:trace.clone(),mode:["replace","throw","invalid"][mode as usize]})).unwrap()).unwrap());
                        model_route = Some((histories.len(),mode));
                        histories.push(trace); expected.push(vec![]);
                    }
                    Command::Remove => {
                        if let Some(registration) = current.take() { registration.dispose().unwrap(); }
                        model_route = None;
                    }
                    Command::SetPre(mode) => {
                        if let Some(registration) = pre_registration.take() { kirin_runtime::ScopeRegistration::dispose(&registration).unwrap(); }
                        pre_registration = Some(owner.before_tools(&registry,Arc::new(HistoryPre(mode))).unwrap());
                        model_pre = mode;
                    }
                    Command::RemovePre => {
                        if let Some(registration) = pre_registration.take() { registration.dispose().unwrap(); }
                        model_pre = 0;
                    }
                    Command::Execute {checked,cancelled,stale} => {
                        let cancel = CancellationToken::new(); if cancelled {cancel.cancel();}
                        let mut expected_spec = spec().into_data();
                        if stale {expected_spec.description = "stale".into();}
                        let expected_spec = ToolSpec::try_new(expected_spec).unwrap();
                        let view = registry.view(&owner).unwrap();
                        let result = if checked {view.execute_checked(&expected_spec,&call(),cancel).await} else {view.execute(&call(),cancel).await};
                        if let Some((index,mode)) = model_route {
                            let failed_before_body = cancelled || (checked && stale) || model_pre != 0;
                            let enters_post = !(cancelled || (checked && stale) || model_pre == 3);
                            if !failed_before_body {expected[index].push("render:3".into());}
                            if enters_post {expected[index].push(format!("project:{failed_before_body}"));}
                            if enters_post && mode == 0 {expected_posts.push(format!("post:{failed_before_body}:prepared"));}
                            expected[index].push(format!("final:{}",failed_before_body || (enters_post && mode != 0)));
                            assert_eq!(result.is_err(),failed_before_body,"step {step}: {command:?}");
                            if let Err(error) = result {
                                let expected_cause = if cancelled {
                                    matches!(error.tool_cause(), Error::Cancelled)
                                } else if checked && stale {
                                    matches!(error.tool_cause(), Error::ToolDefinitionChanged)
                                } else if model_pre == 2 {
                                    matches!(error.tool_cause(), Error::ToolCancelledBeforeDispatch)
                                } else {
                                    matches!(error.tool_cause(), Error::ToolDenied(_))
                                };
                                assert!(expected_cause,"step {step}: {command:?}, pre {model_pre}: {error:?}");
                                assert!(error.guarantees_no_tool_dispatch() || cancelled,"step {step}: {command:?}: {error:?}");
                            }
                        } else {
                            let expected_cause = if checked && cancelled {
                                matches!(result, Err(Error::Cancelled))
                            } else {
                                matches!(result, Err(Error::ToolDefinitionChanged))
                            };
                            assert!(expected_cause,"step {step}: {command:?}: {result:?}");
                        }
                    }
                }
                for (trace,expected) in histories.iter().zip(&expected) {assert_eq!(*trace.lock().unwrap(),*expected,"step {step}: {command:?}");}
                assert_eq!(*post_trace.lock().unwrap(),expected_posts,"step {step}: {command:?}");
            }
        });
    }
}

struct CancellingOutput(CancellationToken);
impl ToolOutput for CancellingOutput {
    fn render(&self, _: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(vec![json!({"type":"text","text":"success"})], None, None)
    }
    fn project_content(&self, _: &ToolCall, _: &ToolResult) -> Result<Option<Vec<Value>>> {
        self.0.cancel();
        Ok(None)
    }
}
#[tokio::test]
async fn direct_projection_cancellation_is_settled_before_finalization() {
    for checked in [false, true] {
        let cancel = CancellationToken::new();
        let tool = NativeTool::try_new(
            spec(),
            Arc::new(Body),
            Arc::new(CancellingOutput(cancel.clone())),
        )
        .unwrap();
        let result = if checked {
            tool.execute_checked(tool.definition(), &call(), cancel)
                .await
        } else {
            tool.execute(&call(), cancel).await
        };
        assert!(
            matches!(result, Err(Error::Cancelled)),
            "{checked}: {result:?}"
        );
    }
}

#[tokio::test]
async fn direct_rejections_skip_projection_and_still_finalize() {
    for checked in [false, true] {
        for scenario in ["arguments", "stale", "cancelled"] {
            if !checked && scenario == "stale" {
                continue;
            }
            let trace = Trace::default();
            let tool = NativeTool::try_new(
                spec(),
                Arc::new(Body),
                Arc::new(Output {
                    trace: trace.clone(),
                    mode: "replace",
                }),
            )
            .unwrap();
            let call = if scenario == "arguments" {
                ToolCall::try_call("c", "read", json!({"marker":"invalid"})).unwrap()
            } else {
                call()
            };
            let mut expected = tool.definition().to_data();
            if scenario == "stale" {
                expected.description = "changed".into();
            }
            let expected = ToolSpec::try_new(expected).unwrap();
            let cancel = CancellationToken::new();
            if scenario == "cancelled" {
                cancel.cancel();
            }
            let result = if checked {
                tool.execute_checked(&expected, &call, cancel).await
            } else {
                tool.execute(&call, cancel).await
            };
            assert!(result.is_err(), "{checked}: {scenario}");
            assert_eq!(
                *trace.lock().unwrap(),
                vec!["final:true"],
                "{checked}: {scenario}"
            );
        }
    }
}

#[tokio::test]
async fn rejected_call_cannot_gain_value_or_lose_cause_through_post_policy() {
    let (view, trace, _owner) = setup("replace", Some(true), true).await;
    let error = view
        .execute(&call(), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(error.guarantees_no_tool_dispatch());
    assert!(matches!(error.tool_cause(), Error::ToolDenied(_)));
    let result = error.into_tool_parts().1.unwrap();
    assert!(result.is_error && result.value.is_none() && result.meta.is_none());
    assert!(result.additional_contexts.is_empty() && !result.concludes_turn);
    assert_eq!(result.text_content(), "tool post-execute policy failed");
    assert_eq!(
        *trace.lock().unwrap(),
        vec!["project:true", "post:true:prepared", "final:true"]
    );
}
