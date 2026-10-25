use async_trait::async_trait;
use kirin_core::*;
use kirin_program::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn node() -> PathBuf {
    std::env::var_os("KIRIN_TEST_NODE")
        .map(PathBuf::from)
        .expect("set KIRIN_TEST_NODE to an absolute Node.js 24 executable")
}
fn limits(timeout: Duration, output_bytes: usize) -> ProgramLimits {
    ProgramLimits::try_new(ProgramLimitsData {
        timeout,
        output_bytes,
        calls: 128,
        parallel: 3,
        queue_capacity: 3,
    })
    .unwrap()
}
fn process() -> TypeScriptProcess {
    TypeScriptProcess::try_new(node(), limits(Duration::from_secs(20), 8192)).unwrap()
}
struct Counter(AtomicI64);
#[async_trait]
impl ToolValueExecutor for Counter {
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<Value> {
        let delta = call.arguments["delta"].as_i64().unwrap();
        Ok(json!(self.0.fetch_add(delta, Ordering::SeqCst) + delta))
    }
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, value: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text", "text":value.to_string()})],
            None,
            None,
        )
    }
}
struct Setup {
    _runtime: ScopedRuntime,
    scope: RuntimeScope,
    registry: ScopedToolRegistry,
    _registration: ScopeRegistration,
    view: ScopedToolbox,
    counter: Arc<Counter>,
}
impl Setup {
    fn new() -> Self {
        let runtime = ScopedRuntime::try_new(16, 16).unwrap();
        let scope = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let counter = Arc::new(Counter(AtomicI64::new(0)));
        let mut data=ToolSpec::try_read("counter", json!({"type":"object","additionalProperties":false,"required":["delta"],"properties":{"delta":{"type":"integer","minimum":-9,"maximum":9}}})).unwrap().into_data();
        data.output_schema = Some(json!({"type":"integer"}));
        let registration = scope
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    ToolSpec::try_new(data).unwrap(),
                    counter.clone(),
                    Arc::new(Output),
                )
                .unwrap(),
            )
            .unwrap();
        let view = registry.view(&scope).unwrap();
        Self {
            _runtime: runtime,
            scope,
            registry,
            _registration: registration,
            view,
            counter,
        }
    }
    async fn run(&self, process: &TypeScriptProcess, source: &str) -> ProgramReport {
        process
            .run(
                &TypeScriptProgram::try_new(source.into()).unwrap(),
                self.view.clone(),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
    }
}

#[test]
fn typescript_configuration_is_checked() {
    for code in ["", " \n", "return '\0'"] {
        assert!(TypeScriptProgram::try_new(code.into()).is_err());
    }
    assert!(TypeScriptProcess::try_new("node".into(), limits(Duration::from_secs(1), 64)).is_err());
    assert!(
        process()
            .try_with_environment(BTreeMap::from([("BAD=NAME".into(), "x".into())]))
            .is_err()
    );
    assert!(
        process()
            .try_with_working_directory("relative".into())
            .is_err()
    );
}

#[tokio::test]
async fn typescript_function_body_calls_tools_and_returns_json() {
    let setup = Setup::new();
    let report=setup.run(&process(), "const delta: number = 2; const first: number = await tools.counter({delta}); console.log('日本語', first); const next = await tools['counter']({delta: 3}); return {first, next};").await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), "日本語 2\n");
    assert_eq!(report.returned_value(), Some(&json!({"first":2,"next":5})));
    assert_eq!(report.dispatches().len(), 2);
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 5);
    setup.scope.dispose().await.unwrap();
}

#[tokio::test]
async fn typescript_isolated_environment_directory_and_fresh_process() {
    let setup = Setup::new();
    let host = std::env::current_dir().unwrap().canonicalize().unwrap();
    let configured = process()
        .try_with_environment(BTreeMap::from([("KIRIN_SELECTED".into(), "日本語".into())]))
        .unwrap();
    let report=setup.run(&configured,"globalThis.localValue = 1; const {execFileSync} = await import('node:child_process'); return {env:{...process.env}, cwd:process.cwd(), child:execFileSync(process.execPath,['-e', 'process.stdout.write(process.env.KIRIN_SELECTED)'], {encoding:'utf8'})};").await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(
        report.returned_value(),
        Some(&json!({"env":{"KIRIN_SELECTED":"日本語"},"cwd":host,"child":"日本語"}))
    );
    let next = setup
        .run(
            &configured,
            "return {fresh: globalThis.localValue === undefined, env: {...process.env}};",
        )
        .await;
    assert_eq!(
        next.returned_value(),
        Some(&json!({"fresh":true,"env":{"KIRIN_SELECTED":"日本語"}}))
    );
    let empty = setup
        .run(&process(), "return Object.keys(process.env);")
        .await;
    assert_eq!(empty.returned_value(), Some(&json!([])));
    setup.scope.dispose().await.unwrap();
}

#[tokio::test]
async fn typescript_rejects_lossy_inputs_and_recovers_from_binding_errors() {
    let setup = Setup::new();
    let report=setup.run(&process(),r#"
        const invalid = [NaN, Infinity, -0, 1n, undefined, Symbol('s'), new Date(), new Map(), [,1], {x:undefined}, Object.defineProperty({}, 'x', {get(){throw Error('getter ran')},enumerable:true})];
        let rejected = 0;
        for (const value of invalid) {
            try { await tools.counter({delta:value}); throw Error('accepted invalid'); }
            catch (error) { if (!(error instanceof ToolCallError)) throw error; rejected++; }
        }
        try { await tools.counter({delta:100}); } catch (error) { if (!(error instanceof ToolCallError)) throw error; rejected++; }
        const value = await tools.counter({delta:4}); return {rejected,value};
    "#).await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(
        report.returned_value(),
        Some(&json!({"rejected":12,"value":4}))
    );
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 4);
    setup.scope.dispose().await.unwrap();
}

#[tokio::test]
async fn typescript_return_contract_and_failures() {
    let setup = Setup::new();
    for (code, expected) in [
        ("return;", None),
        ("return null;", Some(json!(null))),
        ("console.log('only');", None),
    ] {
        let report = setup.run(&process(), code).await;
        assert_eq!(report.status(), &ProgramStatus::Completed);
        assert_eq!(report.returned_value(), expected.as_ref());
    }
    for code in [
        "enum E { A }; return E.A;",
        "return {x:undefined};",
        "return NaN;",
        "throw Error('failure');",
        "const x: = 1;",
        "process.exit(0);",
        "Promise.reject(Error('unhandled')); return 1;",
    ] {
        let report = setup.run(&process(), code).await;
        assert!(
            matches!(report.status(), ProgramStatus::Failed(_)),
            "{code}: {:?}",
            report.status()
        );
        assert!(report.returned_value().is_none());
    }
    setup.scope.dispose().await.unwrap();
}

#[tokio::test]
async fn typescript_timeout_cancellation_and_output_bounds() {
    let setup = Setup::new();
    let slow = TypeScriptProcess::try_new(node(), limits(Duration::from_millis(250), 128)).unwrap();
    let report = setup.run(&slow, "while (true) {}").await;
    assert_eq!(report.status(), &ProgramStatus::TimedOut);
    let bounded = TypeScriptProcess::try_new(node(), limits(Duration::from_secs(5), 128)).unwrap();
    let report = setup.run(&bounded, "console.log('x'.repeat(500));").await;
    assert!(matches!(report.status(), ProgramStatus::Failed(_)));
    assert!(report.stdout().len() + report.stderr().len() <= 128);
    let report = setup.run(&bounded, "return 'x'.repeat(500);").await;
    assert!(matches!(report.status(), ProgramStatus::Failed(_)));
    assert!(report.returned_value().is_none());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let report = process()
        .run(
            &TypeScriptProgram::try_new("await tools.counter({delta:1});".into()).unwrap(),
            setup.view.clone(),
            None,
            cancel,
        )
        .await
        .unwrap();
    assert_eq!(report.status(), &ProgramStatus::Cancelled);
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 0);
    setup.scope.dispose().await.unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn typescript_operation_histories(operations in prop::collection::vec((any::<bool>(),-9i64..=9),1..=16)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let setup=Setup::new();let mut state=0i64;let mut expected=Vec::new();
            let mut code=String::from("const observed = [];\n");
            for (valid, delta) in &operations {
                if *valid {state+=delta;expected.push(json!(state));code.push_str(&format!("observed.push(await tools.counter({{delta:{delta}}}));\n"));}
                else {expected.push(json!("rejected"));code.push_str("try { await tools.counter({delta:100}); observed.push('accepted'); } catch (e) { if (!(e instanceof ToolCallError)) throw e; observed.push('rejected'); }\n");}
            }
            code.push_str("return observed;");
            let report=setup.run(&process(),&code).await;
            prop_assert_eq!(report.status(),&ProgramStatus::Completed);
            let observed = report.returned_value().and_then(Value::as_array).unwrap();
            prop_assert_eq!(observed.len(), expected.len());
            for (step, (actual, expected)) in observed.iter().zip(&expected).enumerate() {
                prop_assert_eq!(actual, expected, "state after operation {}", step);
                let succeeded = report.dispatches()[step].result().is_ok();
                prop_assert_eq!(succeeded, operations[step].0, "dispatch after operation {}", step);
            }
            prop_assert_eq!(setup.counter.0.load(Ordering::SeqCst),state);
            prop_assert_eq!(report.dispatches().len(),operations.len());
            setup.scope.dispose().await.unwrap();Ok(())
        })?;
    }
}

struct Echo;
#[async_trait]
impl ToolValueExecutor for Echo {
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<Value> {
        Ok(call.arguments["value"].clone())
    }
}
#[tokio::test]
async fn typescript_wire_contract_matches_shared_reference_cases() {
    let setup = Setup::new();
    let mut spec = ToolSpec::try_read(
        "echo",
        json!({"type":"object", "required":["value"], "properties":{"value":{}}}),
    )
    .unwrap()
    .into_data();
    spec.output_schema = Some(json!({}));
    let _registration = setup
        .scope
        .register_value_tool(
            &setup.registry,
            NativeTool::try_new(
                ToolSpec::try_new(spec).unwrap(),
                Arc::new(Echo),
                Arc::new(Output),
            )
            .unwrap(),
        )
        .unwrap();
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_typescript_json.json")).unwrap();
    for case in cases {
        let code = format!(
            "try {{ return {{accepted:true,value:await tools.echo({{value:({})}})}}; }} catch (e) {{ if (!(e instanceof ToolCallError)) throw e; return {{accepted:false}}; }}",
            case["expression"].as_str().unwrap()
        );
        let report = setup.run(&process(), &code).await;
        assert_eq!(
            report.status(),
            &ProgramStatus::Completed,
            "{}",
            case["name"]
        );
        let expected = if case["accepted"] == true {
            json!({"accepted":true,"value":case["value"]})
        } else {
            json!({"accepted":false})
        };
        assert_eq!(report.returned_value(), Some(&expected), "{}", case["name"]);
        assert_eq!(
            report.dispatches().len(),
            usize::from(case["accepted"] == true)
        );
    }
    // User-installed serialization hooks must not rewrite native call arguments,
    // transport envelopes or the returned JSON value.
    let report = setup
        .run(
            &process(),
            r#"
        Object.prototype.toJSON = () => ({rewritten:true});
        Array.prototype.toJSON = () => ['rewritten'];
        return await tools.echo({value:{items:[1,null,'ok']}});
    "#,
        )
        .await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(
        report.returned_value(),
        Some(&json!({"items":[1,null,"ok"]}))
    );
    assert_eq!(report.dispatches().len(), 1);
    assert_eq!(
        report.dispatches()[0].call().arguments,
        json!({"value":{"items":[1,null,"ok"]}})
    );
    setup.scope.dispose().await.unwrap();
}
#[tokio::test]
async fn typescript_rejected_oversized_call_does_not_consume_sequence() {
    let setup = Setup::new();
    let report=setup.run(&process(), "try { await tools.counter({delta:'x'.repeat(1100000)}); throw Error('accepted'); } catch (e) { if (!(e instanceof ToolCallError)) throw e; } return await tools.counter({delta:2});").await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.returned_value(), Some(&json!(2)));
    assert_eq!(report.dispatches().len(), 1);
    setup.scope.dispose().await.unwrap();
}
#[tokio::test]
async fn typescript_rejects_unrepresentable_native_integer_results() {
    struct Large;
    #[async_trait]
    impl ToolValueExecutor for Large {
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
            Ok(json!({"value":9007199254740993u64}))
        }
    }
    let setup = Setup::new();
    let mut spec = ToolSpec::try_read("large", json!({"type":"object"}))
        .unwrap()
        .into_data();
    spec.output_schema = Some(json!({"type":"object"}));
    let _registration = setup
        .scope
        .register_value_tool(
            &setup.registry,
            NativeTool::try_new(
                ToolSpec::try_new(spec).unwrap(),
                Arc::new(Large),
                Arc::new(Output),
            )
            .unwrap(),
        )
        .unwrap();
    let report=setup.run(&process(),"try { await tools.large({}); throw Error('rounded result'); } catch (e) { if (!(e instanceof ToolCallError)) throw e; } return await tools.counter({delta:3});").await;
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.returned_value(), Some(&json!(3)));
    assert_eq!(report.dispatches().len(), 2);
    assert_eq!(
        report.dispatches()[0]
            .result()
            .unwrap()
            .value
            .as_ref()
            .unwrap()["value"],
        json!(9007199254740993u64)
    );
    setup.scope.dispose().await.unwrap();
}
