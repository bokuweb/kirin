use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Observations = Arc<Mutex<Vec<(&'static str, ToolExecution)>>>;
fn observe(seen: &Observations, stage: &'static str, execution: &ToolExecution) {
    seen.lock().unwrap().push((stage, execution.clone()));
}
struct Hooks(Observations, &'static str);
#[async_trait]
impl ToolPrePolicy for Hooks {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        observe(&self.0, "pre", next.execution());
        if self.1 == "pre_deny" {
            return Ok(ToolPreDecision::Deny(ToolDenial::try_new("blocked")?));
        }
        if self.1 == "pre_throw" {
            return Err(Error::Adapter("PRIVATE".into()));
        }
        next.run().await
    }
}
impl ToolGuard for Hooks {
    fn denial(&self, _: &ToolCall) -> Option<ToolDenial> {
        panic!("execution-aware guard required")
    }
    fn denial_in_context(&self, execution: &ToolExecution) -> Option<ToolDenial> {
        observe(&self.0, "guard", execution);
        assert_eq!(execution.scope().unwrap().components(), &["child"]);
        if self.1 == "guard_throw" {
            panic!("PRIVATE");
        }
        (self.1 == "guard_deny").then(|| ToolDenial::try_new("blocked").unwrap())
    }
}
#[async_trait]
impl ToolMiddleware for Hooks {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        observe(&self.0, "before", next.execution());
        let result = if self.1 == "short" {
            ToolResult::try_new(ToolResultData {
                value: Some(json!(7)),
                ..ToolResult::text("authored").into_data()
            })
        } else {
            if self.1 == "repeat" {
                next.run().await?;
            }
            next.run().await
        };
        observe(&self.0, "after", next.execution());
        result
    }
}
#[async_trait]
impl ToolValueExecutor for Hooks {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        panic!("context required")
    }
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        observe(&self.0, "body", context.execution());
        assert_eq!(context.execution().call(), call);
        assert_eq!(context.cancellation().is_cancelled(), cancel.is_cancelled());
        if self.1 == "body_throw" {
            return Err(Error::Adapter("PRIVATE".into()));
        }
        Ok(json!(7))
    }
}
impl ToolOutput for Hooks {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )
    }
    fn project_execution(
        &self,
        execution: &ToolExecution,
        _: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        observe(&self.0, "project", execution);
        if self.1 == "project_throw" {
            return Err(Error::Adapter("PRIVATE".into()));
        }
        Ok(None)
    }
    fn finalize_execution(
        &self,
        execution: &ToolExecution,
        _: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        observe(&self.0, "final", execution);
        if self.1 == "final_throw" {
            return Err(Error::Adapter("PRIVATE".into()));
        }
        Ok(None)
    }
}
#[async_trait]
impl ToolPostPolicy for Hooks {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        observe(&self.0, "post", next.execution());
        if self.1 == "post_block" {
            return ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})]);
        }
        next.run().await
    }
}
fn spec() -> ToolSpec {
    let mut data = ToolSpec::try_read(
        "probe",
        json!({"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]}),
    )
    .unwrap()
    .into_data();
    data.output_schema = Some(json!({"type":"integer"}));
    ToolSpec::try_new(data).unwrap()
}
fn tool(seen: &Observations) -> NativeTool {
    NativeTool::try_new(
        spec(),
        Arc::new(Hooks(seen.clone(), "pass")),
        Arc::new(Hooks(seen.clone(), "pass")),
    )
    .unwrap()
}
fn check(
    seen: &Observations,
    call: &ToolCall,
    scope: Option<&ScopePath>,
    stages: &[&str],
) -> ToolExecutionToken {
    let seen = seen.lock().unwrap();
    assert_eq!(seen.iter().map(|(s, _)| *s).collect::<Vec<_>>(), stages);
    let first = seen[0].1.token();
    for (_, execution) in seen.iter() {
        assert_eq!(execution.token(), first);
        assert_eq!(execution.call(), call);
        assert_eq!(execution.root_call_id(), call.id);
        assert_eq!(execution.parent(), None);
        assert_eq!(execution.scope(), scope);
        assert_eq!(execution.definition(), Some(&spec()));
    }
    // Identity remains readable after settlement; it grants no live authority.
    first.clone()
}
#[tokio::test]
async fn identity_is_shared_across_the_scoped_pipeline_and_fresh_for_replayed_call_ids() {
    let runtime = ScopedRuntime::try_new(32, 32).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let child = runtime
        .try_scope(SkillLayer::try_new(vec!["child".into()]).unwrap(), 16)
        .unwrap();
    let registry = runtime.try_tool_registry(32).unwrap();
    let seen: Observations = Default::default();
    let hooks = Arc::new(Hooks(seen.clone(), "pass"));
    owner.register_value_tool(&registry, tool(&seen)).unwrap();
    owner.before_tools(&registry, hooks.clone()).unwrap();
    owner.guard_tools(&registry, hooks.clone()).unwrap();
    owner.wrap_tools(&registry, hooks.clone()).unwrap();
    owner.after_tools(&registry, hooks).unwrap();
    let view = registry.view(&child).unwrap();
    let scope = ScopePath::try_new(vec!["child".into()]).unwrap();
    let call = ToolCall::try_call("reused", "probe", json!({"n":1})).unwrap();
    let mut prior = Vec::new();
    for _ in 0..2 {
        let result = view.execute(&call, CancellationToken::new()).await.unwrap();
        assert_eq!(result.value, Some(json!(7)));
        let token = check(
            &seen,
            &call,
            Some(&scope),
            &[
                "pre", "guard", "before", "body", "after", "project", "post", "final",
            ],
        );
        assert!(!prior.contains(&token));
        prior.push(token);
        seen.lock().unwrap().clear();
    }
    let invalid = ToolCall::try_call("invalid", "probe", json!({})).unwrap();
    assert!(
        view.execute(&invalid, CancellationToken::new())
            .await
            .is_err()
    );
    check(&seen, &invalid, Some(&scope), &["final"]);
}
#[tokio::test]
async fn direct_native_execution_has_identity_without_fabricating_a_scope() {
    let seen: Observations = Default::default();
    let tool = tool(&seen);
    let call = ToolCall::try_call("direct", "probe", json!({"n":2})).unwrap();
    tool.execute_checked(&spec(), &call, CancellationToken::new())
        .await
        .unwrap();
    check(&seen, &call, None, &["body", "project", "final"]);
    seen.lock().unwrap().clear();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(tool.execute_checked(&spec(), &call, cancel).await.is_err());
    check(&seen, &call, None, &["final"]);
}

#[tokio::test]
async fn shared_actual_runtime_identity_histories() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_execution.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        // Cases are a fixed, hash-pinned corpus rather than unbounded user input.
        let mode: &'static str = match case["name"].as_str().unwrap() {
            "pass" => "pass",
            "pre_deny" => "pre_deny",
            "pre_throw" => "pre_throw",
            "guard_deny" => "guard_deny",
            "guard_throw" => "guard_throw",
            "short" => "short",
            "repeat" => "repeat",
            "body_throw" => "body_throw",
            "post_block" => "post_block",
            "project_throw" => "project_throw",
            "final_throw" => "final_throw",
            "cancel_before" => "cancel_before",
            other => panic!("unrecognized case {other}"),
        };
        let runtime = ScopedRuntime::try_new(32, 32).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let child = runtime
            .try_scope(SkillLayer::try_new(vec!["child".into()]).unwrap(), 16)
            .unwrap();
        let registry = runtime.try_tool_registry(32).unwrap();
        let seen: Observations = Default::default();
        let hooks = Arc::new(Hooks(seen.clone(), mode));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(spec(), hooks.clone(), hooks.clone()).unwrap(),
            )
            .unwrap();
        owner.before_tools(&registry, hooks.clone()).unwrap();
        owner.guard_tools(&registry, hooks.clone()).unwrap();
        owner.wrap_tools(&registry, hooks.clone()).unwrap();
        owner.after_tools(&registry, hooks).unwrap();
        let view = registry.view(&child).unwrap();
        let call = ToolCall::try_call("reused", "probe", json!({"n":1})).unwrap();
        let cancel = CancellationToken::new();
        if mode == "cancel_before" {
            cancel.cancel();
        }
        let result = view.execute(&call, cancel).await;
        assert_eq!(
            result.as_ref().map_or(true, |r| r.is_error),
            case["error"].as_bool().unwrap(),
            "{case}"
        );
        let expected = case["stages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect::<Vec<_>>();
        check(
            &seen,
            &call,
            Some(&ScopePath::try_new(vec!["child".into()]).unwrap()),
            &expected,
        );
    }
}

use proptest::prelude::*;
#[derive(Clone, Debug)]
enum Command {
    Register,
    Dispose,
    SetDenied(bool),
    Call { valid: bool, cancelled: bool },
    Check,
}
fn commands() -> impl Strategy<Value = Command> {
    prop_oneof![
        1 => Just(Command::Register), 1 => Just(Command::Dispose),
        1 => any::<bool>().prop_map(Command::SetDenied),
        4 => (any::<bool>(), any::<bool>()).prop_map(|(valid,cancelled)| Command::Call {valid,cancelled}),
        1 => Just(Command::Check),
    ]
}
struct Gate {
    seen: Observations,
    denied: Arc<std::sync::atomic::AtomicBool>,
}
impl ToolGuard for Gate {
    fn denial(&self, _: &ToolCall) -> Option<ToolDenial> {
        None
    }
    fn denial_in_context(&self, execution: &ToolExecution) -> Option<ToolDenial> {
        observe(&self.seen, "guard", execution);
        self.denied
            .load(std::sync::atomic::Ordering::SeqCst)
            .then(|| ToolDenial::try_new("blocked").unwrap())
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn execution_identity_survives_mixed_registration_and_admission_histories(history in prop::collection::vec(commands(), 1..41)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
            .block_on(execution_history(history));
    }
}
async fn execution_history(history: Vec<Command>) {
    let runtime = ScopedRuntime::try_new(32, 32).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let child = runtime
        .try_scope(SkillLayer::try_new(vec!["child".into()]).unwrap(), 16)
        .unwrap();
    let registry = runtime.try_tool_registry(32).unwrap();
    let seen: Observations = Default::default();
    let hooks = Arc::new(Hooks(seen.clone(), "pass"));
    let denied = Arc::new(std::sync::atomic::AtomicBool::new(false));
    owner.before_tools(&registry, hooks.clone()).unwrap();
    owner
        .guard_tools(
            &registry,
            Arc::new(Gate {
                seen: seen.clone(),
                denied: denied.clone(),
            }),
        )
        .unwrap();
    owner.wrap_tools(&registry, hooks.clone()).unwrap();
    owner.after_tools(&registry, hooks).unwrap();
    let mut receipt = owner.register_value_tool(&registry, tool(&seen)).unwrap();
    let view = registry.view(&child).unwrap();
    let scope = ScopePath::try_new(vec!["child".into()]).unwrap();
    let mut present = true;
    let mut blocked = false;
    let mut tokens = Vec::new();
    for (index, command) in history.iter().enumerate() {
        seen.lock().unwrap().clear();
        let mut expected_stages: &[&str] = &[];
        let call = ToolCall::try_call(
            "same-id",
            "probe",
            match command {
                Command::Call { valid: false, .. } => json!({}),
                _ => json!({"n":1}),
            },
        )
        .unwrap();
        match command {
            Command::Register => {
                let result = owner.register_value_tool(&registry, tool(&seen));
                assert_eq!(result.is_ok(), !present, "step {index}: {command:?}");
                match result {
                    Ok(new_receipt) => receipt = new_receipt,
                    Err(error) => assert!(
                        matches!(error, Error::Invalid(ref reason) if reason == "duplicate scoped tool name"),
                        "step {index}: {command:?}: {error:?}"
                    ),
                }
                present = true;
            }
            Command::Dispose => {
                assert_eq!(
                    receipt.dispose().unwrap(),
                    present,
                    "step {index}: {command:?}"
                );
                present = false;
            }
            Command::SetDenied(value) => {
                blocked = *value;
                denied.store(*value, std::sync::atomic::Ordering::SeqCst);
            }
            Command::Call { valid, cancelled } => {
                let cancel = CancellationToken::new();
                if *cancelled {
                    cancel.cancel();
                }
                let result = view.execute(&call, cancel).await;
                let expected = if !present {
                    "missing route"
                } else if !valid {
                    "invalid arguments"
                } else if *cancelled {
                    "cancelled"
                } else if blocked {
                    "denied"
                } else {
                    "success"
                };
                let observed = match &result {
                    Ok(result) if !result.is_error => "success",
                    Err(error) => match error.tool_cause() {
                        Error::ToolDefinitionChanged => "missing route",
                        Error::Invalid(reason) if reason == "arguments for probe" => {
                            "invalid arguments"
                        }
                        Error::Cancelled => "cancelled",
                        Error::ToolDenied(reason) if reason.reason() == "blocked" => "denied",
                        other => panic!("step {index}: {command:?}: unexpected error {other:?}"),
                    },
                    other => panic!("step {index}: {command:?}: unexpected result {other:?}"),
                };
                assert_eq!(observed, expected, "step {index}: {command:?}: {result:?}");
                if present {
                    expected_stages = if !valid || *cancelled {
                        &["final"]
                    } else if blocked {
                        &["pre", "guard", "project", "post", "final"]
                    } else {
                        &[
                            "pre", "guard", "before", "body", "after", "project", "post", "final",
                        ]
                    };
                }
            }
            Command::Check => {
                let result = view.check_call(&call);
                assert_eq!(
                    result.is_ok(),
                    !blocked,
                    "step {index}: {command:?}: {result:?}"
                );
                if let Err(error) = result {
                    assert!(
                        matches!(error.tool_cause(), Error::ToolDenied(reason) if reason.reason() == "blocked"),
                        "step {index}: {command:?}: {error:?}"
                    );
                }
                expected_stages = &["guard"];
            }
        }
        {
            let events = seen.lock().unwrap();
            assert_eq!(
                events.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
                expected_stages,
                "step {index}: {command:?}"
            );
            if let Some((_, first)) = events.first() {
                assert!(!tokens.contains(first.token()), "step {index}: {command:?}");
                tokens.push(first.token().clone());
                for (_, execution) in events.iter() {
                    assert_eq!(execution.token(), first.token());
                    assert_eq!(execution.call(), &call);
                    assert_eq!(execution.scope(), Some(&scope));
                    assert_eq!(execution.definition(), present.then(spec).as_ref());
                }
            }
        }
        assert_eq!(
            view.catalog().await.unwrap().len(),
            usize::from(present),
            "step {index}: {command:?}"
        );
    }
}

struct PausedBody {
    started: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
    contexts: Arc<Mutex<Vec<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for PausedBody {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        self.contexts.lock().unwrap().push(context.clone());
        self.started.wait().await;
        self.release.wait().await;
        Ok(json!(7))
    }
}
#[tokio::test]
async fn concurrent_calls_keep_distinct_identity_and_the_captured_definition_after_replacement() {
    let runtime = ScopedRuntime::try_new(32, 32).unwrap();
    let registry = runtime.try_tool_registry(32).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let seen: Observations = Default::default();
    let started = Arc::new(tokio::sync::Barrier::new(3));
    let release = Arc::new(tokio::sync::Barrier::new(3));
    let contexts = Arc::new(Mutex::new(Vec::new()));
    let receipt = owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                spec(),
                Arc::new(PausedBody {
                    started: started.clone(),
                    release: release.clone(),
                    contexts: contexts.clone(),
                }),
                Arc::new(Hooks(seen.clone(), "pass")),
            )
            .unwrap(),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    let call = ToolCall::try_call("same-id", "probe", json!({"n":1})).unwrap();
    let original = spec();
    let (first, second, ()) = tokio::join!(
        view.execute(&call, CancellationToken::new()),
        view.execute(&call, CancellationToken::new()),
        async {
            started.wait().await;
            assert!(receipt.dispose().unwrap());
            let mut replacement = spec().into_data();
            replacement.description = "replacement".into();
            owner
                .register_value_tool(
                    &registry,
                    NativeTool::try_new(
                        ToolSpec::try_new(replacement).unwrap(),
                        Arc::new(Hooks(seen.clone(), "pass")),
                        Arc::new(Hooks(seen.clone(), "pass")),
                    )
                    .unwrap(),
                )
                .unwrap();
            release.wait().await;
        }
    );
    assert!(first.is_ok() && second.is_ok());
    {
        let contexts = contexts.lock().unwrap();
        assert_eq!(contexts.len(), 2);
        assert_ne!(
            contexts[0].execution().token(),
            contexts[1].execution().token()
        );
        for context in contexts.iter() {
            assert_eq!(context.execution().call(), &call);
            assert_eq!(context.execution().definition(), Some(&original));
            assert!(context.conclude_turn().is_err());
            let events = seen.lock().unwrap();
            let stages = events
                .iter()
                .filter(|(_, e)| e.token() == context.execution().token())
                .collect::<Vec<_>>();
            assert_eq!(
                stages.iter().map(|(s, _)| *s).collect::<Vec<_>>(),
                ["project", "final"]
            );
            assert!(
                stages
                    .iter()
                    .all(|(_, e)| e.definition() == Some(&original))
            );
        }
    }
    assert_eq!(view.catalog().await.unwrap()[0].description, "replacement");
}
struct CancelBody;
#[async_trait]
impl ToolValueExecutor for CancelBody {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        context.cancellation().cancel();
        assert!(cancel.is_cancelled());
        assert!(matches!(context.conclude_turn(), Err(Error::Cancelled)));
        Ok(json!(7))
    }
}
struct FusedWrapper;
#[async_trait]
impl ToolMiddleware for FusedWrapper {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        next.run_with_cancellation(CancellationToken::new()).await
    }
}
#[tokio::test]
async fn context_exposes_the_body_signal_after_middleware_fusion() {
    let runtime = ScopedRuntime::try_new(32, 32).unwrap();
    let registry = runtime.try_tool_registry(32).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let seen: Observations = Default::default();
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(spec(), Arc::new(CancelBody), Arc::new(Hooks(seen, "pass")))
                .unwrap(),
        )
        .unwrap();
    owner.wrap_tools(&registry, Arc::new(FusedWrapper)).unwrap();
    let caller = CancellationToken::new();
    let call = ToolCall::try_call("cancel", "probe", json!({"n":1})).unwrap();
    assert!(matches!(
        registry
            .view(&owner)
            .unwrap()
            .execute(&call, caller.clone())
            .await,
        Err(Error::Cancelled)
    ));
    assert!(!caller.is_cancelled());
}
