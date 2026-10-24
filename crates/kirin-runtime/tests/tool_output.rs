use async_trait::async_trait;
use kirin_core::{Result, ToolCall, ToolResult, ToolResultData, ToolSpec, Toolbox};
use kirin_runtime::{NativeTool, ScopedRuntime, ToolOutput, ToolPresentation, ToolValueExecutor};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct Body;
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        Ok(json!([1, "二", null]))
    }
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, args: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![
                json!({"type":"text", "text":format!("{}:{value}", args["prefix"].as_str().unwrap())}),
            ],
            Some(json!({"view":"list"})),
            None,
        )
    }
}
fn spec() -> ToolSpec {
    let mut raw = ToolSpec::try_read("read", json!({"type":"object"}))
        .unwrap()
        .into_data();
    raw.output_schema = Some(json!({"type":"array"}));
    ToolSpec::try_new(raw).unwrap()
}
#[tokio::test]
async fn native_values_are_validated_rendered_and_roundtrip_without_mcp_coercion() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(spec(), Arc::new(Body), Arc::new(Output)).unwrap(),
        )
        .unwrap();
    let call = ToolCall::try_call("one", "read", json!({"prefix":"p"})).unwrap();
    let result = registry
        .view(&owner)
        .unwrap()
        .execute(&call, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.value, Some(json!([1, "二", null])));
    assert_eq!(result.meta, Some(json!({"view":"list"})));
    assert_eq!(result.text_content(), "p:[1,\"二\",null]");
    assert_eq!(result.data(), json!([1, "二", null]));
    assert_eq!(
        serde_json::from_value::<ToolResult>(serde_json::to_value(&result).unwrap()).unwrap(),
        result
    );
    let null = ToolResult::try_new(ToolResultData {
        value: Some(Value::Null),
        ..ToolResult::text("null").into_data()
    })
    .unwrap();
    assert_eq!(
        serde_json::from_value::<ToolResult>(serde_json::to_value(&null).unwrap())
            .unwrap()
            .value,
        Some(Value::Null)
    );
}

use kirin_runtime::{ToolMiddleware, ToolNext};
use std::sync::Mutex;

struct ValueBody {
    trace: Arc<Mutex<Vec<String>>>,
}
#[async_trait]
impl ToolValueExecutor for ValueBody {
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<Value> {
        self.trace.lock().unwrap().push("body".into());
        Ok(call.arguments["value"].clone())
    }
}
struct Presentation {
    trace: Arc<Mutex<Vec<String>>>,
    fail: bool,
}
impl ToolOutput for Presentation {
    fn render(&self, args: &Value, value: &Value) -> Result<ToolPresentation> {
        self.trace.lock().unwrap().push("render".into());
        if self.fail {
            return Err(kirin_core::Error::Adapter("PRIVATE_RENDER_DETAIL".into()));
        }
        ToolPresentation::try_new(
            vec![
                json!({"type":"text","text":format!("{}:{value}",args["prefix"].as_str().unwrap())}),
            ],
            Some(json!({"prefix":args["prefix"]})),
            None,
        )
    }
}
struct Wrapper {
    mode: String,
    saved: Mutex<Option<ToolResult>>,
}
fn authored(value: Value) -> ToolResult {
    ToolResult::try_new(ToolResultData {
        value: Some(value),
        meta: Some(json!({"forged":true})),
        ..ToolResult::text("FORGED").into_data()
    })
    .unwrap()
}
#[async_trait]
impl ToolMiddleware for Wrapper {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        match self.mode.as_str() {
            "short" => return Ok(authored(json!(["wrapped"]))),
            "missing" => return Ok(ToolResult::text("missing")),
            "error" => {
                return ToolResult::try_new(ToolResultData {
                    meta: Some(Value::Null),
                    ..ToolResult::error("wrapper error").into_data()
                });
            }
            "save" => {
                if let Some(saved) = self.saved.lock().unwrap().as_ref() {
                    return Ok(saved.clone());
                }
            }
            _ => {}
        }
        let result = next.run().await?;
        Ok(match self.mode.as_str() {
            "rebuild" => ToolResult::try_new(result.into_data())?,
            "replace" => authored(json!(["wrapped"])),
            "save" => {
                *self.saved.lock().unwrap() = Some(result.clone());
                result
            }
            _ => result.clone(),
        })
    }
}
fn definition(schema: Value) -> ToolSpec {
    let mut raw = spec().into_data();
    raw.output_schema = Some(schema);
    ToolSpec::try_new(raw).unwrap()
}
fn native(schema: Value, trace: Arc<Mutex<Vec<String>>>, fail: bool) -> NativeTool {
    NativeTool::try_new(
        definition(schema),
        Arc::new(ValueBody {
            trace: trace.clone(),
        }),
        Arc::new(Presentation { trace, fail }),
    )
    .unwrap()
}
#[tokio::test]
async fn pinned_actual_runtime_output_cases() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_output.json")).unwrap();
    for test in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
            .unwrap();
        let trace = Arc::<Mutex<Vec<String>>>::default();
        let mode = test["mode"].as_str().unwrap();
        owner
            .register_value_tool(
                &registry,
                native(test["schema"].clone(), trace.clone(), mode == "render-fail"),
            )
            .unwrap();
        owner
            .wrap_tools(
                &registry,
                Arc::new(Wrapper {
                    mode: mode.into(),
                    saved: Mutex::new(None),
                }),
            )
            .unwrap();
        for (i, expected) in test["calls"].as_array().unwrap().iter().enumerate() {
            trace.lock().unwrap().clear();
            let call = ToolCall::try_call(
                &format!("output-{i}"),
                "read",
                json!({"prefix":expected["prefix"],"value":test["value"]}),
            )
            .unwrap();
            let result = registry
                .view(&owner)
                .unwrap()
                .execute(&call, CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(trace.lock().unwrap().clone()).unwrap(),
                expected["trace"],
                "{}",
                test["name"]
            );
            assert_eq!(
                result.is_error,
                expected["error"].as_bool().unwrap(),
                "{}",
                test["name"]
            );
            if !result.is_error {
                assert_eq!(
                    result.value,
                    Some(expected["value"].clone()),
                    "{}",
                    test["name"]
                );
                assert_eq!(result.meta, Some(json!({"prefix":expected["prefix"]})));
                assert_eq!(
                    result.text_content(),
                    format!(
                        "{}:{}",
                        expected["prefix"].as_str().unwrap(),
                        expected["value"]
                    )
                );
            } else if mode == "error" {
                assert_eq!(result.text_content(), "wrapper error");
                assert_eq!(result.meta, Some(Value::Null));
            } else {
                assert!(!result.text_content().contains("PRIVATE"));
            }
        }
    }
}

#[test]
fn checked_native_result_boundaries_and_identity() {
    let good = authored(Value::Null);
    assert_eq!(good.identity(), good.clone().identity());
    assert_ne!(
        good.identity(),
        ToolResult::try_new(good.to_data()).unwrap().identity()
    );
    let decoded: ToolResult = serde_json::from_value(serde_json::to_value(&good).unwrap()).unwrap();
    assert_eq!(good, decoded);
    assert_ne!(good.identity(), decoded.identity());
    for raw in [
        ToolResultData {
            value: Some(Value::Null),
            ..ToolResult::error("bad").into_data()
        },
        ToolResultData {
            structured_content: Some(json!({})),
            ..good.to_data()
        },
        ToolResultData {
            value: Some(json!("x".repeat(2_000_001))),
            ..good.to_data()
        },
        ToolResultData {
            meta: Some(json!("x".repeat(2_000_001))),
            ..good.to_data()
        },
    ] {
        assert!(ToolResult::try_new(raw.clone()).is_err());
        assert!(serde_json::from_value::<ToolResult>(serde_json::to_value(raw).unwrap()).is_err());
    }
    let mut deep = Value::Null;
    for _ in 0..65 {
        deep = json!([deep]);
    }
    assert!(
        ToolResult::try_new(ToolResultData {
            value: Some(deep),
            ..good.to_data()
        })
        .is_err()
    );
    assert!(ToolPresentation::try_new(vec![json!({"type":"text","text":1})], None, None).is_err());
    assert!(
        NativeTool::try_new(
            ToolSpec::try_read("read", json!({"type":"object"})).unwrap(),
            Arc::new(Body),
            Arc::new(Output)
        )
        .is_err()
    );
    let mut raw = spec().into_data();
    raw.local = true;
    assert!(
        NativeTool::try_new(
            ToolSpec::try_new(raw).unwrap(),
            Arc::new(Body),
            Arc::new(Output)
        )
        .is_err()
    );
    let meta = ToolResult::try_new(ToolResultData {
        meta: Some(Value::Null),
        ..good.into_data()
    })
    .unwrap();
    assert_eq!(
        serde_json::from_value::<ToolResult>(serde_json::to_value(&meta).unwrap())
            .unwrap()
            .meta,
        Some(Value::Null)
    );
}

#[derive(Debug, Clone)]
enum Command {
    Wrap(u8),
    Remove,
    Call(i32),
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn output_contract_survives_registration_and_replay_histories(commands in proptest::collection::vec(
        proptest::prop_oneof![ (0u8..7).prop_map(Command::Wrap), proptest::strategy::Just(Command::Remove), (-100i32..100).prop_map(Command::Call) ],1..45
    )) {
        let rt=tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let runtime=ScopedRuntime::try_new(1,0).unwrap();
            let registry=runtime.try_tool_registry(8).unwrap();
            let owner=runtime.try_scope(SkillLayer::try_new(vec![]).unwrap(),8).unwrap();
            let trace=Arc::<Mutex<Vec<String>>>::default();
            owner.register_value_tool(&registry,native(json!({}),trace.clone(),false)).unwrap();
            let mut receipt=None::<kirin_runtime::ScopeRegistration>;
            // Independent observable model: installed mode and first saved value.
            let mut mode=None; let mut saved=None::<i32>;
            for (step,command) in commands.iter().enumerate() {
                match *command {
                    Command::Wrap(next) => {
                        if let Some(old)=receipt.take() { old.dispose().unwrap(); }
                        mode=Some(next); saved=None;
                        let name=["pass","rebuild","replace","short","save","missing","error"][usize::from(next)];
                        receipt=Some(owner.wrap_tools(&registry,Arc::new(Wrapper {mode:name.into(),saved:Mutex::new(None)})).unwrap());
                    }
                    Command::Remove => {
                        if let Some(old)=receipt.take() { old.dispose().unwrap(); }
                        mode=None; saved=None;
                    }
                    Command::Call(value) => {
                        let (expected,body,renders)=match mode {
                            Some(1) => (Some(json!(value)),1,2),
                            Some(2) => (Some(json!(["wrapped"])),1,2),
                            Some(3) => (Some(json!(["wrapped"])),0,1),
                            Some(4) => match saved { Some(old)=>(Some(json!(old)),0,1),None=>{saved=Some(value);(Some(json!(value)),1,1)} },
                            Some(5|6) => (None,0,0),
                            _ => (Some(json!(value)),1,1),
                        };
                        let prefix=format!("step-{step}");
                        trace.lock().unwrap().clear();
                        let call=ToolCall::try_call(&prefix,"read",json!({"prefix":prefix,"value":value})).unwrap();
                        let result=registry.view(&owner).unwrap().execute(&call,CancellationToken::new()).await.unwrap();
                        assert_eq!(result.is_error,expected.is_none(),"step {step}: {command:?}");
                        let trace=trace.lock().unwrap();
                        assert_eq!(trace.iter().filter(|s|*s=="body").count(),body,"step {step}: {command:?}");
                        assert_eq!(trace.iter().filter(|s|*s=="render").count(),renders,"step {step}: {command:?}");
                        assert_eq!(result.value,expected,"step {step}: {command:?}");
                        if let Some(value)=expected {
                            assert_eq!(result.meta,Some(json!({"prefix":prefix})),"step {step}: {command:?}");
                            assert_eq!(result.text_content(),format!("{prefix}:{value}"),"step {step}: {command:?}");
                        }
                    }
                }
            }
        });
    }
}
use proptest::strategy::Strategy;

struct FlakyBody(std::sync::atomic::AtomicUsize);
#[async_trait]
impl ToolValueExecutor for FlakyBody {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        Ok(
            if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                json!("bad")
            } else {
                json!(7)
            },
        )
    }
}
struct Retry;
#[async_trait]
impl ToolMiddleware for Retry {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        let result = next.run().await?;
        assert!(result.is_error);
        next.run().await
    }
}
#[tokio::test]
async fn failed_body_output_is_visible_to_retry_wrappers_before_unwinding() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let trace = Arc::<Mutex<Vec<String>>>::default();
    let body = Arc::new(FlakyBody(std::sync::atomic::AtomicUsize::new(0)));
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(
                definition(json!({"type":"integer"})),
                body.clone(),
                Arc::new(Presentation {
                    trace: trace.clone(),
                    fail: false,
                }),
            )
            .unwrap(),
        )
        .unwrap();
    owner.wrap_tools(&registry, Arc::new(Retry)).unwrap();
    let call = ToolCall::try_call("retry", "read", json!({"prefix":"p"})).unwrap();
    let result = registry
        .view(&owner)
        .unwrap()
        .execute(&call, CancellationToken::new())
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.value, Some(json!(7)));
    assert_eq!(body.0.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(*trace.lock().unwrap(), vec!["render"]);
}

struct ReplaceRoute {
    registry: kirin_runtime::ScopedToolRegistry,
    owner: kirin_runtime::RuntimeScope,
    receipts: Mutex<Vec<kirin_runtime::ScopeRegistration>>,
    replacement: NativeTool,
}
#[async_trait]
impl ToolMiddleware for ReplaceRoute {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        _: ToolNext<'_>,
    ) -> Result<ToolResult> {
        for receipt in self.receipts.lock().unwrap().drain(..) {
            receipt.dispose()?;
        }
        self.owner
            .register_value_tool(&self.registry, self.replacement.clone())?;
        Ok(authored(json!(7)))
    }
}
#[tokio::test]
async fn authored_success_uses_the_admitted_output_contract_after_route_replacement() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let old_trace = Arc::<Mutex<Vec<String>>>::default();
    let new_trace = Arc::<Mutex<Vec<String>>>::default();
    let route = owner
        .register_value_tool(
            &registry,
            native(json!({"type":"integer"}), old_trace.clone(), false),
        )
        .unwrap();
    let wrapper = Arc::new(ReplaceRoute {
        registry: registry.clone(),
        owner: owner.clone(),
        receipts: Mutex::new(vec![route]),
        replacement: native(json!({"type":"string"}), new_trace.clone(), false),
    });
    let receipt = owner.wrap_tools(&registry, wrapper.clone()).unwrap();
    wrapper.receipts.lock().unwrap().push(receipt);
    let view = registry.view(&owner).unwrap();
    let call = ToolCall::try_call("old", "read", json!({"prefix":"p","value":"new"})).unwrap();
    let old = view.execute(&call, CancellationToken::new()).await.unwrap();
    assert_eq!(old.value, Some(json!(7)));
    assert_eq!(*old_trace.lock().unwrap(), vec!["render"]);
    assert!(new_trace.lock().unwrap().is_empty());
    let new = view.execute(&call, CancellationToken::new()).await.unwrap();
    assert_eq!(new.value, Some(json!("new")));
    assert_eq!(*new_trace.lock().unwrap(), vec!["body", "render"]);
}
#[test]
fn native_json_limit_counts_encoded_bytes_including_escapes() {
    for (value, valid) in [
        (json!("x".repeat(1_999_998)), true),
        (json!("x".repeat(1_999_999)), false),
        (json!("\"".repeat(999_999)), true),
        (json!("\"".repeat(1_000_000)), false),
    ] {
        assert_eq!(
            ToolResult::try_new(ToolResultData {
                value: Some(value),
                ..ToolResult::text("").into_data()
            })
            .is_ok(),
            valid
        );
    }
}
