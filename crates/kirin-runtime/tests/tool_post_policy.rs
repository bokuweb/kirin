use async_trait::async_trait;
use kirin_core::{Error, Result, ToolCall, ToolResult, ToolSpec, Toolbox};
use kirin_runtime::{
    NativeTool, ScopedRuntime, ToolOutput, ToolPostDecision, ToolPostNext, ToolPostPolicy,
    ToolPresentation, ToolValueExecutor,
};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Trace = Arc<Mutex<Vec<String>>>;
struct Body {
    fail: bool,
    trace: Trace,
}
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        self.trace.lock().unwrap().push("body".into());
        if self.fail {
            Err(Error::Adapter("PRIVATE_BODY".into()))
        } else {
            Ok(json!(3))
        }
    }
}
struct Output {
    trace: Trace,
}
impl ToolOutput for Output {
    fn render(&self, args: &Value, value: &Value) -> Result<ToolPresentation> {
        self.trace.lock().unwrap().push("render".into());
        ToolPresentation::try_new(
            vec![
                json!({"type":"text","text":format!("{}:{value}",args["prefix"].as_str().unwrap())}),
            ],
            Some(json!({"value":value})),
            Some("old model projection".into()),
        )
    }
}
fn spec() -> ToolSpec {
    let mut data = ToolSpec::try_read("read", json!({"type":"object"}))
        .unwrap()
        .into_data();
    data.output_schema = Some(json!({"oneOf":[{"type":"integer"},{"type":"null"}]}));
    ToolSpec::try_new(data).unwrap()
}
fn call() -> ToolCall {
    ToolCall::try_call("original", "read", json!({"prefix":"p"})).unwrap()
}
fn layer(name: &str) -> SkillLayer {
    SkillLayer::try_new(if name.is_empty() {
        vec![]
    } else {
        vec![name.into()]
    })
    .unwrap()
}
fn accept() -> ToolPostDecision {
    ToolPostDecision::try_accept(None, None).unwrap()
}
fn tool(trace: Trace, fail: bool) -> NativeTool {
    NativeTool::try_new(
        spec(),
        Arc::new(Body {
            fail,
            trace: trace.clone(),
        }),
        Arc::new(Output { trace }),
    )
    .unwrap()
}
struct Policy {
    mode: String,
    trace: Trace,
}
#[async_trait]
impl ToolPostPolicy for Policy {
    async fn decide(
        &self,
        call: &ToolCall,
        result: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        assert_eq!(call.id, "original");
        self.trace
            .lock()
            .unwrap()
            .push(format!("post:{}", self.mode));
        match self.mode.as_str() {
            "content" | "content-error" => ToolPostDecision::try_accept(
                Some(vec![json!({"type":"text","text":"reviewed"})]),
                None,
            ),
            "empty" => ToolPostDecision::try_accept(Some(vec![]), None),
            "value" | "value-error" => ToolPostDecision::try_accept(None, Some(json!(7))),
            "null" => ToolPostDecision::try_accept(None, Some(Value::Null)),
            "invalid" => ToolPostDecision::try_accept(None, Some(json!("wrong type"))),
            "block" => ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})]),
            "empty-block" => ToolPostDecision::try_block(vec![]),
            "throw" => Err(Error::ToolCancelledBeforeDispatch),
            "panic" => panic!("PRIVATE_POST_PAYLOAD"),
            "delegate" => next.run().await,
            "twice" => {
                let _ = next.run().await?;
                next.run().await
            }
            "observe" => {
                assert_eq!(result.value, Some(json!(3)));
                next.run().await
            }
            _ => Ok(accept()),
        }
    }
}
#[test]
fn decisions_validate_constructor_and_wire_inputs() {
    assert!(ToolPostDecision::try_accept(Some(vec![]), Some(Value::Null)).is_err());
    assert!(ToolPostDecision::try_block(vec![json!({"type":"text","text":9})]).is_err());
    assert!(ToolPostDecision::try_accept(None, Some(json!("x".repeat(2_000_000)))).is_err());
    let mut deep = json!(0);
    for _ in 0..65 {
        deep = json!([deep]);
    }
    assert!(ToolPostDecision::try_accept(None, Some(deep)).is_err());
    assert!(
        ToolPostDecision::try_block(vec![json!({"type":"text","text":"x".repeat(2_000_000)})])
            .is_err()
    );
    for raw in [
        json!({"kind":"accept","value":null}),
        json!({"kind":"accept","content":[]}),
        json!({"kind":"block","feedback":[]}),
    ] {
        let checked: ToolPostDecision = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(checked.is_blocked(), raw["kind"] == "block");
        assert_eq!(
            checked.replacement_content().is_some(),
            raw.get("content").is_some()
        );
        assert_eq!(checked.replacement_value(), raw.get("value"));
        assert_eq!(checked.feedback().is_some(), raw.get("feedback").is_some());
        assert_eq!(serde_json::to_value(checked).unwrap(), raw);
    }
    for raw in [
        json!({"kind":"accept","content":[],"value":null}),
        json!({"kind":"block","feedback":[],"value":1}),
        json!({"kind":"accept","unknown":true}),
        json!({"kind":"accept","content":null,"value":1}),
        json!({"kind":"block","feedback":[{"type":"text","text":9}]}),
    ] {
        assert!(serde_json::from_value::<ToolPostDecision>(raw).is_err());
    }
}
#[tokio::test]
async fn pinned_post_policy_fixtures() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_post_policy.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime.try_scope(layer(""), 8).unwrap();
        let trace = Trace::default();
        let mode = case["mode"].as_str().unwrap();
        owner
            .register_value_tool(&registry, tool(trace.clone(), mode.ends_with("-error")))
            .unwrap();
        owner
            .after_tools(
                &registry,
                Arc::new(Policy {
                    mode: mode.into(),
                    trace: trace.clone(),
                }),
            )
            .unwrap();
        if matches!(mode, "delegate" | "twice") {
            owner
                .after_tools(
                    &registry,
                    Arc::new(Policy {
                        mode: "observe".into(),
                        trace: trace.clone(),
                    }),
                )
                .unwrap();
            owner
                .after_tools(
                    &registry,
                    Arc::new(Policy {
                        mode: "value".into(),
                        trace: trace.clone(),
                    }),
                )
                .unwrap();
        }
        let result = registry
            .view(&owner)
            .unwrap()
            .execute_checked(&spec(), &call(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.is_error, case["error"].as_bool().unwrap(), "{case}");
        assert_eq!(
            trace
                .lock()
                .unwrap()
                .iter()
                .filter(|x| x.as_str() == "render")
                .count(),
            case["renders"].as_u64().unwrap() as usize,
            "{case}"
        );
        if let Some(text) = case["text"].as_str() {
            assert_eq!(result.text_content(), text, "{case}");
        }
        if result.is_error {
            assert!(result.value.is_none());
            assert!(!result.text_content().contains("PRIVATE"));
        } else {
            assert_eq!(result.value, Some(case["value"].clone()), "{case}");
            assert_eq!(result.meta, Some(json!({"value":case["value"]})), "{case}");
            if matches!(mode, "content" | "empty") {
                assert!(result.model_text.is_none());
            }
        }
        if matches!(mode, "block" | "empty-block") {
            assert!(result.meta.is_none());
            assert!(result.model_text.is_none());
        }
    }
}

use tokio::sync::Notify;
struct Paused {
    entered: Notify,
    release: Notify,
    block: bool,
}
#[async_trait]
impl ToolPostPolicy for Paused {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        self.entered.notify_one();
        self.release.notified().await;
        if self.block {
            ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})])
        } else {
            ToolPostDecision::try_accept(None, Some(json!(7)))
        }
    }
}
#[tokio::test]
async fn admitted_post_policy_retains_output_contract_and_settles_before_cancellation() {
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        for cancelled in [false, true] {
            for block in [false, true] {
                let runtime = ScopedRuntime::try_new(1, 0).unwrap();
                let registry = runtime.try_tool_registry(8).unwrap();
                let owner = runtime.try_scope(layer(""), 8).unwrap();
                let trace = Trace::default();
                let route = owner
                    .register_value_tool(&registry, tool(trace.clone(), false))
                    .unwrap();
                let pause = Arc::new(Paused {
                    entered: Notify::new(),
                    release: Notify::new(),
                    block,
                });
                let policy = owner.after_tools(&registry, pause.clone()).unwrap();
                let view = registry.view(&owner).unwrap();
                let admitted = view.clone();
                let cancel = CancellationToken::new();
                let task_cancel = cancel.clone();
                let task =
                    tokio::spawn(async move { admitted.execute(&call(), task_cancel).await });
                pause.entered.notified().await;
                route.dispose().unwrap();
                policy.dispose().unwrap();
                // The replacement rejects 7: an admitted result must retain the old contract.
                let mut replacement = spec().into_data();
                replacement.output_schema = Some(json!({"type":"integer","const":3}));
                owner
                    .register_value_tool(
                        &registry,
                        NativeTool::try_new(
                            ToolSpec::try_new(replacement).unwrap(),
                            Arc::new(Body {
                                fail: false,
                                trace: trace.clone(),
                            }),
                            Arc::new(Output {
                                trace: trace.clone(),
                            }),
                        )
                        .unwrap(),
                    )
                    .unwrap();
                if cancelled {
                    cancel.cancel();
                }
                tokio::task::yield_now().await;
                assert!(
                    !task.is_finished(),
                    "post callback must settle before cancellation completes"
                );
                pause.release.notify_one();
                match task.await.unwrap() {
                    Err(Error::Cancelled) => assert!(cancelled && !block),
                    Ok(result) => {
                        assert_eq!(result.is_error, block);
                        assert_eq!(result.value, if block { None } else { Some(json!(7)) });
                    }
                    other => panic!("unexpected {other:?}"),
                }
                assert_eq!(
                    view.execute(&call(), CancellationToken::new())
                        .await
                        .unwrap()
                        .value,
                    Some(json!(3))
                );
            }
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn panics_and_typed_no_dispatch_errors_are_post_dispatch_error_results() {
    for mode in ["panic", "throw"] {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime.try_scope(layer(""), 8).unwrap();
        let trace = Trace::default();
        owner
            .register_value_tool(&registry, tool(trace.clone(), false))
            .unwrap();
        owner
            .after_tools(
                &registry,
                Arc::new(Policy {
                    mode: mode.into(),
                    trace: trace.clone(),
                }),
            )
            .unwrap();
        let result = registry
            .view(&owner)
            .unwrap()
            .execute(&call(), CancellationToken::new())
            .await
            .unwrap();
        assert!(result.is_error);
        assert_eq!(result.text_content(), "tool post-execute policy failed");
        assert_eq!(
            trace
                .lock()
                .unwrap()
                .iter()
                .filter(|e| *e == "body")
                .count(),
            1
        );
    }
}

#[derive(Debug, Clone)]
enum Command {
    Install(u8, u8, u8),
    Remove(u8),
    Rebind(bool),
    Close(u8),
    Call,
}
use proptest::strategy::Strategy;
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn post_policy_visibility_matches_independent_history_model(commands in proptest::collection::vec(
        proptest::prop_oneof![4 => (0u8..8,0u8..3,0u8..6).prop_map(|(slot,owner,mode)|Command::Install(slot,owner,mode)),2 => (0u8..8).prop_map(Command::Remove),1 => proptest::bool::ANY.prop_map(Command::Rebind),1 => (1u8..3).prop_map(Command::Close),4 => proptest::strategy::Just(Command::Call)],1..41
    )) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let runtime=ScopedRuntime::try_new(1,0).unwrap();
            let registry=runtime.try_tool_registry(16).unwrap();
            let owners=[runtime.try_scope(layer(""),16).unwrap(),runtime.try_scope(layer("a"),16).unwrap(),runtime.try_scope(layer("b"),16).unwrap()];
            let child=runtime.try_scope(layer("child"),16).unwrap();
            let path=|name:&str|kirin_core::ScopePath::try_new(vec![name.into()]).unwrap();
            let binding=runtime.topology().bind_parent(path("child"),path("a")).unwrap();
            let trace=Trace::default();
            owners[0].register_value_tool(&registry,tool(trace.clone(),false)).unwrap();
            let view=registry.view(&child).unwrap();
            let mut receipts:Vec<Option<kirin_runtime::ScopeRegistration>>=(0..8).map(|_|None).collect();
            // Model stores only owner, mode and registration order, no production state.
            let mut entries=[None::<(u8,u8,usize)>;8]; let mut closed=[false;3]; let mut parent=1;
            let names=["accept","delegate","block","value","content","throw"];
            for (step,command) in commands.iter().enumerate() {
                match *command {
                    Command::Install(slot,owner,mode) => {
                        let slot=usize::from(slot);let owner_index=usize::from(owner);
                        if let Some(old)=receipts[slot].take(){ old.dispose().unwrap(); }
                        entries[slot]=None;
                        let result=owners[owner_index].after_tools(&registry,Arc::new(Policy{mode:names[usize::from(mode)].into(),trace:trace.clone()}));
                        assert_eq!(result.is_err(),closed[owner_index],"step {step}: {command:?}");
                        if let Ok(receipt)=result { receipts[slot]=Some(receipt);entries[slot]=Some((owner,mode,step)); }
                    }
                    Command::Remove(slot) => {let slot=usize::from(slot);if let Some(old)=receipts[slot].take(){assert_eq!(old.dispose().unwrap(),entries[slot].is_some());assert!(!old.dispose().unwrap());}entries[slot]=None;}
                    Command::Close(owner) => {owners[usize::from(owner)].dispose().await.unwrap();closed[usize::from(owner)]=true;for entry in &mut entries{if entry.is_some_and(|(o,_,_)|o==owner){*entry=None;}}}
                    Command::Rebind(b) => {parent=if b {2}else{1};binding.rebind(path(if b {"b"}else{"a"})).unwrap();}
                    Command::Call => {}
                }
                let mut visible=entries.iter().flatten().filter(|(owner,_,_)|*owner==0 || *owner==parent).copied().collect::<Vec<_>>();
                visible.sort_by_key(|(_,_,order)|*order);
                let mut expected_trace=vec!["body".to_string(),"render".to_string()];let mut final_mode=0;
                for (_,mode,_) in visible {expected_trace.push(format!("post:{}",names[usize::from(mode)]));if mode!=1{final_mode=mode;break;}}
                let error=matches!(final_mode,2|5);
                if final_mode==3{expected_trace.push("render".into());}
                let expected_value=if error{None}else{Some(json!(if final_mode==3{7}else{3}))};
                trace.lock().unwrap().clear();
                let result=view.execute(&call(),CancellationToken::new()).await.unwrap();
                assert_eq!(*trace.lock().unwrap(),expected_trace,"step {step}: {command:?}, model {entries:?}");
                assert_eq!(result.is_error,error,"step {step}: {command:?}");
                assert_eq!(result.value,expected_value,"step {step}: {command:?}");
                let expected_text=match final_mode{2=>"blocked",3=>"p:7",4=>"reviewed",5=>"tool post-execute policy failed",_=>"p:3"};
                assert_eq!(result.text_content(),expected_text,"step {step}: {command:?}");
            }
        });
    }
}

struct Legacy(ToolResult);
#[async_trait]
impl Toolbox for Legacy {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![
            ToolSpec::try_read("read", json!({"type":"object"})).unwrap(),
        ])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        Ok(self.0.clone())
    }
}
#[tokio::test]
async fn legacy_results_preserve_structured_data_but_cannot_forge_native_contracts() {
    for mode in ["accept", "content", "value", "block"] {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime.try_scope(layer(""), 8).unwrap();
        let raw = ToolResult::try_new(kirin_core::ToolResultData {
            structured_content: Some(json!({"legacy":true})),
            meta: Some(json!({"legacy":true})),
            model_text: Some("legacy projection".into()),
            ..ToolResult::text("original").into_data()
        })
        .unwrap();
        owner
            .register_tool(
                &registry,
                ToolSpec::try_read("read", json!({"type":"object"})).unwrap(),
                Arc::new(Legacy(raw)),
            )
            .unwrap();
        owner
            .after_tools(
                &registry,
                Arc::new(Policy {
                    mode: mode.into(),
                    trace: Trace::default(),
                }),
            )
            .unwrap();
        let result = registry
            .view(&owner)
            .unwrap()
            .execute(&call(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.is_error, matches!(mode, "value" | "block"));
        if result.is_error {
            assert!(result.structured_content.is_none());
            assert!(result.meta.is_none());
        } else {
            assert_eq!(result.structured_content, Some(json!({"legacy":true})));
            assert_eq!(result.meta, Some(json!({"legacy":true})));
            assert_eq!(
                result.text_content(),
                if mode == "content" {
                    "reviewed"
                } else {
                    "original"
                }
            );
            assert_eq!(result.model_text.is_none(), mode == "content");
        }
    }
}
#[tokio::test]
async fn post_registration_ownership_capacity_and_cache_epochs_are_exact() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(2).unwrap();
    let owner = runtime.try_scope(layer(""), 8).unwrap();
    let trace = Trace::default();
    owner
        .register_value_tool(&registry, tool(trace.clone(), false))
        .unwrap();
    let view = registry.view(&owner).unwrap();
    let old_epoch = view.cache_epoch().unwrap();
    let policy = Arc::new(Policy {
        mode: "accept".into(),
        trace,
    });
    let receipt = owner.after_tools(&registry, policy.clone()).unwrap();
    let with_policy = view.cache_epoch().unwrap();
    assert_ne!(old_epoch, with_policy);
    assert!(owner.after_tools(&registry, policy.clone()).is_err());
    assert_eq!(view.cache_epoch().unwrap(), with_policy);
    assert!(receipt.dispose().unwrap());
    assert!(!receipt.dispose().unwrap());
    assert_ne!(view.cache_epoch().unwrap(), with_policy);
    let foreign = ScopedRuntime::try_new(1, 0).unwrap();
    let foreign_owner = foreign.try_scope(layer(""), 4).unwrap();
    assert!(foreign_owner.after_tools(&registry, policy).is_err());
}
