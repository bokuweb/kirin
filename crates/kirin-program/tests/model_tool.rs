use async_trait::async_trait;
use kirin_core::*;
use kirin_program::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn process() -> PythonProcess {
    process_with_output(8192)
}
fn process_with_output(output_bytes: usize) -> PythonProcess {
    process_with_limits(
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(5),
            output_bytes,
            calls: 16,
            parallel: 2,
            queue_capacity: 4,
        })
        .unwrap(),
    )
}
fn process_with_limits(limits: ProgramLimits) -> PythonProcess {
    PythonProcess::try_new(
        std::env::var_os("KIRIN_TEST_PYTHON")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/usr/bin/python3")),
        limits,
    )
    .unwrap()
}
fn policy(approval: bool) -> ToolPolicy {
    ToolPolicy::Mutation {
        approval,
        verification: Verification::try_new(VerificationData {
            tool: "verify".into(),
            arguments: json!({}),
            expected: BTreeMap::from([("/ok".into(), json!(true))]),
        })
        .unwrap(),
    }
}
#[derive(Default)]
struct Observer {
    // Host-only observations: never part of the outer result.
    runs: Mutex<Vec<(String, Vec<Value>)>>,
    output_lengths: Mutex<Vec<(usize, usize)>>,
    fail: AtomicBool,
    cancelled: AtomicBool,
}
#[async_trait]
impl ProgramObserver for Observer {
    async fn record(
        &self,
        call: &ToolCall,
        report: &ProgramReport,
        _: CancellationToken,
    ) -> Result<()> {
        self.cancelled.store(
            *report.status() == ProgramStatus::Cancelled,
            Ordering::SeqCst,
        );
        self.output_lengths
            .lock()
            .unwrap()
            .push((report.stdout().len(), report.stderr().len()));
        self.runs.lock().unwrap().push((
            call.id.clone(),
            report
                .dispatches()
                .iter()
                .map(|d| match d.result() {
                    Ok(result) => result.data(),
                    Err(error) => json!({"error":error.to_string()}),
                })
                .collect(),
        ));
        if self.fail.load(Ordering::SeqCst) {
            Err(Error::Adapter("private logging error".into()))
        } else {
            Ok(())
        }
    }
}
#[derive(Default)]
struct Child(AtomicUsize);
#[async_trait]
impl ToolValueExecutor for Child {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        panic!("the model adapter must provide a live parent context")
    }
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        assert!(context.execution().parent().is_some());
        assert!(!context.execution().root_call_id().starts_with("program:"));
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        let count = call.arguments["contexts"].as_u64().unwrap_or(1);
        for index in 0..count {
            context.defer_context(ToolContext::try_new(ToolContextData {
                id: if count == 1 {
                    format!("child-{n}")
                } else {
                    format!("child-{n}-{index}")
                },
                content: vec![json!({"type":"text", "text":format!("context {n}")})],
                source: json!({"kind":"test-child"}),
            })?)?;
        }
        if call.arguments["finish"] == true {
            context.conclude_turn()?;
        }
        Ok(json!({"secret":"RAW_CHILD_VALUE", "count":n}))
    }
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, args: &Value, value: &Value) -> Result<ToolPresentation> {
        let mut content = vec![json!({"type":"text", "text":value.to_string()})];
        if args["image"] == true {
            content.push(json!({"type":"image", "attachment":{"id":"image-handle"}}));
        }
        ToolPresentation::try_new(content, None, None)
    }
}
#[derive(Default)]
struct Verifier(AtomicUsize);
#[async_trait]
impl ToolValueExecutor for Verifier {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"ok":true}))
    }
}
struct Setup {
    _runtime: ScopedRuntime,
    _owner: RuntimeScope,
    registry: ScopedToolRegistry,
    registrations: Vec<ScopeRegistration>,
    view: ScopedToolbox,
    child: Arc<Child>,
    verifier: Arc<Verifier>,
    observer: Arc<Observer>,
}
impl Setup {
    fn new() -> Self {
        let runtime = ScopedRuntime::try_new(8, 8).unwrap();
        let owner = runtime.try_scope(SkillLayer::default(), 8).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let child = Arc::new(Child::default());
        let verifier = Arc::new(Verifier::default());
        let mut registrations = vec![];
        for (name, body, schema) in [
            (
                "child",
                child.clone() as Arc<dyn ToolValueExecutor>,
                json!({
                    "type":"object", "additionalProperties":false,
                    "properties":{"finish":{"type":"boolean"},"image":{"type":"boolean"},
                        "contexts":{"type":"integer","minimum":1,"maximum":256}},
                }),
            ),
            (
                "verify",
                verifier.clone() as Arc<dyn ToolValueExecutor>,
                json!({"type":"object"}),
            ),
        ] {
            let mut spec = ToolSpec::try_read(name, schema).unwrap().into_data();
            spec.output_schema = Some(json!({"type":"object"}));
            registrations.push(
                owner
                    .register_value_tool(
                        &registry,
                        NativeTool::try_new(
                            ToolSpec::try_new(spec).unwrap(),
                            body,
                            Arc::new(Output),
                        )
                        .unwrap(),
                    )
                    .unwrap(),
            );
        }
        Self {
            view: registry.view(&owner).unwrap(),
            _runtime: runtime,
            _owner: owner,
            registry,
            registrations,
            child,
            verifier,
            observer: Arc::new(Observer::default()),
        }
    }
    fn tools(&self, approval: bool) -> PythonToolbox {
        PythonToolbox::try_new(
            process(),
            self.view.clone(),
            policy(approval),
            self.observer.clone(),
        )
        .unwrap()
    }
}
fn call(code: &str) -> ToolCall {
    ToolCall::try_call(
        "outer",
        "run_code",
        json!({"code":code,"description":"Inspect child output"}),
    )
    .unwrap()
}
struct Script {
    code: String,
    requests: AtomicUsize,
}
#[async_trait]
impl Model for Script {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let turn = self.requests.fetch_add(1, Ordering::SeqCst);
        let mut public = request
            .tools
            .iter()
            .filter(|t| {
                !matches!(
                    t.name.as_str(),
                    "update_task_state"
                        | "activate_skill"
                        | "read_skill_reference"
                        | "deactivate_skill"
                )
            })
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>();
        public.sort();
        assert!(!public.contains(&"child"));
        assert!(public.contains(&"run_code") && public.contains(&"verify"));
        if request.system.contains("TypeScript execution:") {
            assert!(request.system.contains("child"));
            assert!(request.system.contains("Promise<"));
        } else {
            assert!(request.system.contains("async def child"));
            assert!(request.system.contains("Python"));
        }
        // Canonical child values never enter model history, unless explicitly printed.
        assert!(
            !serde_json::to_string(&request.messages)
                .unwrap()
                .contains("RAW_CHILD_VALUE")
        );
        ModelResponse::try_new(ModelResponseData {
            calls: if turn == 0 {
                vec![call(&self.code)]
            } else {
                vec![]
            },
            text: if turn == 0 {
                String::new()
            } else {
                "done".into()
            },
            ..Default::default()
        })
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "python-tool".into(),
    })
    .unwrap()
}
async fn run(
    tools: &dyn Toolbox,
    model: &dyn Model,
    store: &MemoryStore,
    input: RunInput,
) -> RunResult {
    Engine::try_new(EngineOptions {
        model,
        tools,
        store,
        skills: None,
        events: &NoEvents,
        budget: Budget::default(),
        system: "Use the configured host process".into(),
    })
    .unwrap()
    .run(input, CancellationToken::new())
    .await
    .unwrap()
}

struct DirectoryModel {
    call: ToolCall,
    expected: PathBuf,
    requests: AtomicUsize,
}
#[async_trait]
impl Model for DirectoryModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let first = self.requests.fetch_add(1, Ordering::SeqCst) == 0;
        if !first {
            let result = request
                .messages
                .iter()
                .find_map(|message| match message.as_ref() {
                    MessageData::Tool {
                        call_id, result, ..
                    } if call_id == &self.call.id => Some(result),
                    _ => None,
                })
                .unwrap();
            assert!(!result.is_error);
            let actual: String = serde_json::from_str(
                result.value.as_ref().unwrap()["stdout"]
                    .as_str()
                    .unwrap()
                    .trim(),
            )
            .unwrap();
            assert_eq!(PathBuf::from(actual), self.expected);
        }
        ModelResponse::try_new(ModelResponseData {
            calls: if first {
                vec![self.call.clone()]
            } else {
                vec![]
            },
            text: if first { String::new() } else { "done".into() },
            ..Default::default()
        })
    }
}
struct DirectoryFixture(PathBuf);
impl Drop for DirectoryFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[tokio::test]
async fn model_directory_override_is_persisted_verified_and_invalid_paths_have_no_effects() {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let fixture = DirectoryFixture(std::env::temp_dir().join(format!(
        "kirin-model-cwd-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    )));
    std::fs::create_dir(&fixture.0).unwrap();
    let root = fixture.0.canonicalize().unwrap();
    let default = root.join("default");
    let selected = root.join("日本語 selected");
    std::fs::create_dir(&default).unwrap();
    std::fs::create_dir(&selected).unwrap();
    let file = root.join("file");
    std::fs::write(&file, "file").unwrap();
    let host = std::env::current_dir().unwrap();
    for ts in [false, true] {
        let s = Setup::new();
        let tools: Box<dyn Toolbox> = if ts {
            let process = TypeScriptProcess::try_new(
                std::env::var_os("KIRIN_TEST_NODE")
                    .expect("KIRIN_TEST_NODE required")
                    .into(),
                ProgramLimits::try_new(ProgramLimitsData {
                    timeout: Duration::from_secs(10),
                    output_bytes: 8192,
                    calls: 16,
                    parallel: 2,
                    queue_capacity: 4,
                })
                .unwrap(),
            )
            .unwrap()
            .try_with_working_directory(default.clone())
            .unwrap();
            Box::new(
                TypeScriptToolbox::try_new(
                    process,
                    s.view.clone(),
                    policy(false),
                    s.observer.clone(),
                )
                .unwrap(),
            )
        } else {
            Box::new(
                PythonToolbox::try_new(
                    process()
                        .try_with_working_directory(default.clone())
                        .unwrap(),
                    s.view.clone(),
                    policy(false),
                    s.observer.clone(),
                )
                .unwrap(),
            )
        };
        let code = if ts {
            "await tools.child({}); console.log(JSON.stringify(process.cwd()));"
        } else {
            "import os, json\nawait tools.child({})\nprint(json.dumps(os.getcwd()))"
        };
        let schema = tools
            .catalog()
            .await
            .unwrap()
            .into_iter()
            .find(|tool| tool.name == "run_code")
            .unwrap();
        assert_eq!(schema.input_schema["properties"]["cwd"]["type"], "string");
        let mut data = call(code).into_data();
        data.arguments["cwd"] = json!(selected);
        data.arguments["timeoutMs"] = json!(f64::MAX);
        let model = DirectoryModel {
            call: ToolCall::try_new(data).unwrap(),
            expected: selected.clone(),
            requests: AtomicUsize::new(0),
        };
        let store = MemoryStore::default();
        let result = run(
            tools.as_ref(),
            &model,
            &store,
            RunInput::try_prompt(scope(), "inspect directory").unwrap(),
        )
        .await;
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(model.requests.load(Ordering::SeqCst), 2);
        assert_eq!(s.child.0.load(Ordering::SeqCst), 1);
        assert_eq!(s.verifier.0.load(Ordering::SeqCst), 1);
        assert_eq!(s.observer.runs.lock().unwrap().len(), 1);
        let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        let persisted = checkpoint
            .messages
            .iter()
            .find_map(|message| match message.as_ref() {
                MessageData::Tool {
                    call_id, result, ..
                } if call_id == "outer" => Some(result),
                _ => None,
            })
            .unwrap();
        assert!(!persisted.is_error);
        let persisted_cwd: String = serde_json::from_str(
            persisted.value.as_ref().unwrap()["stdout"]
                .as_str()
                .unwrap()
                .trim(),
        )
        .unwrap();
        assert_eq!(PathBuf::from(persisted_cwd), selected);
        for invalid in [
            json!(""),
            json!("."),
            json!("../selected"),
            json!(root.join("missing")),
            json!(file),
            Value::Null,
            json!(1),
            json!([]),
        ] {
            let mut data = call(code).into_data();
            data.arguments["cwd"] = invalid.clone();
            let result = tools
                .execute(&ToolCall::try_new(data).unwrap(), CancellationToken::new())
                .await;
            assert!(
                match result {
                    Err(_) => true,
                    Ok(result) => result.is_error,
                },
                "backend {ts}: {invalid}"
            );
            assert_eq!(s.child.0.load(Ordering::SeqCst), 1);
            assert_eq!(s.observer.runs.lock().unwrap().len(), 1);
        }
        let result = tools
            .execute(&call(code), CancellationToken::new())
            .await
            .unwrap();
        assert!(!result.is_error);
        let actual: String = serde_json::from_str(
            result.value.as_ref().unwrap()["stdout"]
                .as_str()
                .unwrap()
                .trim(),
        )
        .unwrap();
        assert_eq!(PathBuf::from(actual), default);
        assert_eq!(s.child.0.load(Ordering::SeqCst), 2);
        assert_eq!(s.observer.runs.lock().unwrap().len(), 2);
        assert_eq!(std::env::current_dir().unwrap(), host);
    }
}
#[tokio::test]
async fn model_uses_python_sdk_and_curated_output_with_verified_effects() {
    let s = Setup::new();
    let tools = s.tools(false);
    let model = Script {
        code: "v = await tools.child({})\nprint(v['count'])".into(),
        requests: AtomicUsize::new(0),
    };
    let store = MemoryStore::default();
    let result = run(
        &tools,
        &model,
        &store,
        RunInput::try_prompt(scope(), "inspect").unwrap(),
    )
    .await;
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(model.requests.load(Ordering::SeqCst), 2);
    assert_eq!(s.verifier.0.load(Ordering::SeqCst), 1);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let outer = cp
        .messages
        .iter()
        .find_map(|m| match m.as_ref() {
            MessageData::Tool {
                call_id, result, ..
            } if call_id == "outer" => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(outer.value.as_ref().unwrap()["stdout"], "1\n");
    assert!(!outer.is_error);
    assert!(
        cp.messages.iter().any(
            |m| matches!(m.as_ref(),MessageData::ToolContext{context} if context.id=="child-1")
        )
    );
    let recorded = s.observer.runs.lock().unwrap();
    assert_eq!(recorded[0].0, "outer");
    assert_eq!(recorded[0].1[0]["secret"], "RAW_CHILD_VALUE");
}
#[tokio::test]
async fn child_conclusion_ends_model_turn_after_verification() {
    let s = Setup::new();
    let model = Script {
        code: "await tools.child({'finish':True})\nprint('finished')".into(),
        requests: AtomicUsize::new(0),
    };
    let result = run(
        &s.tools(false),
        &model,
        &MemoryStore::default(),
        RunInput::try_prompt(scope(), "finish").unwrap(),
    )
    .await;
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(model.requests.load(Ordering::SeqCst), 1);
    assert_eq!(s.verifier.0.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn failure_keeps_output_and_context_but_cannot_conclude() {
    let s = Setup::new();
    let result = s.tools(false).execute(&call("await tools.child({'finish':True})\nprint('before failure')\nraise ValueError('broken')"), CancellationToken::new()).await.unwrap();
    assert!(result.is_error);
    assert!(!result.concludes_turn);
    assert!(result.value.is_none());
    assert!(
        result.text_content().contains("before failure")
            && result.text_content().contains("broken")
    );
    assert!(!result.text_content().contains("RAW_CHILD_VALUE"));
    assert_eq!(result.additional_contexts[0].id, "child-1");
    assert_eq!(s.observer.runs.lock().unwrap().len(), 1);
}
#[tokio::test]
async fn observer_failure_is_visible_without_disclosing_private_error_or_concluding() {
    let s = Setup::new();
    s.observer.fail.store(true, Ordering::SeqCst);
    let result = s
        .tools(false)
        .execute(
            &call("await tools.child({'finish':True})\nprint('retained')"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(result.is_error && !result.concludes_turn);
    assert!(result.text_content().contains("retained"));
    assert!(result.text_content().contains("recording failed"));
    assert!(!result.text_content().contains("private logging error"));
    assert_eq!(result.additional_contexts[0].id, "child-1");
}
#[tokio::test]
async fn images_are_deferred_separately_and_context_order_is_preserved() {
    let s = Setup::new();
    let result = s
        .tools(false)
        .execute(
            &call("await tools.child({'image':True})\nawait tools.child({})\nprint('curated')"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.additional_contexts.len(), 3);
    assert_eq!(result.additional_contexts[0].source["kind"], "ptc-mode");
    assert_eq!(result.additional_contexts[0].content.len(), 1);
    assert_eq!(
        result.additional_contexts[0].content[0]["attachment"]["id"],
        "image-handle"
    );
    assert_eq!(result.additional_contexts[1].id, "child-1");
    assert_eq!(result.additional_contexts[2].id, "child-2");
}
#[tokio::test]
async fn readonly_policy_invalid_arguments_and_missing_verifier_never_run_python() {
    let mut s = Setup::new();
    assert!(
        PythonToolbox::try_new(
            process(),
            s.view.clone(),
            ToolPolicy::ReadOnly { poll: false },
            s.observer.clone()
        )
        .is_err()
    );
    let tools = s.tools(false);
    for args in [
        json!({"code":"print('hi')"}),
        json!({"code":" ","description":"x"}),
        json!({"code":"print('hi')","description":" \n"}),
        json!({"code":"print('hi')","description":"x","unexpected":true}),
    ] {
        assert!(
            tools
                .execute(
                    &ToolCall::try_call("bad", "run_code", args).unwrap(),
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
    }
    s.registrations.pop().unwrap().dispose().unwrap();
    assert!(tools.catalog().await.is_err());
    assert!(
        tools
            .execute(&call("await tools.child({})"), CancellationToken::new())
            .await
            .is_err()
    );
    assert!(
        PythonToolbox::try_new(process(), s.view.clone(), policy(false), s.observer.clone())
            .is_err()
    );
    assert!(s.observer.runs.lock().unwrap().is_empty());
    assert_eq!(s.child.0.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn approval_is_enforced_before_any_program_effect() {
    let s = Setup::new();
    let model = Script {
        code: "await tools.child({})".into(),
        requests: AtomicUsize::new(0),
    };
    let result = run(
        &s.tools(true),
        &model,
        &MemoryStore::default(),
        RunInput::try_prompt(scope(), "inspect").unwrap(),
    )
    .await;
    assert_eq!(result.termination, Termination::ApprovalPending);
    assert_eq!(s.child.0.load(Ordering::SeqCst), 0);
    assert!(s.observer.runs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn context_projection_failure_still_records_the_drained_raw_report() {
    let s = Setup::new();
    let result = s.tools(false).execute(&call("await tools.child({'contexts':200})\nawait tools.child({'contexts':200,'finish':True})"), CancellationToken::new()).await.unwrap();
    assert!(result.is_error && !result.concludes_turn);
    let recorded = s.observer.runs.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].1.len(), 2);
}

#[tokio::test]
async fn source_registry_rejects_cyclic_program_registration() {
    let s = Setup::new();
    let tools = Arc::new(s.tools(false));
    let definition = tools
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.name == "run_code")
        .unwrap();
    assert!(
        s._owner
            .register_tool(&s.registry, definition, tools.clone())
            .is_err()
    );
    assert!(tools.instructions().is_ok());
    assert!(tools.cache_epoch().is_ok());
    assert!(tools.catalog().await.is_ok());
}

#[tokio::test]
async fn model_output_is_utf8_bounded_independently_of_host_capture() {
    let s = Setup::new();
    let tools = PythonToolbox::try_new(
        process_with_output(100_000),
        s.view.clone(),
        policy(false),
        s.observer.clone(),
    )
    .unwrap();
    let result = tools
        .execute(
            &call("import sys\nprint('あ'*22000)\nsys.stderr.write('end')"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let value = result.value.as_ref().unwrap();
    assert_eq!(value["status"], "completed");
    assert_eq!(value["output_truncated"], true);
    assert_eq!(value["stdout"].as_str().unwrap().len(), 65_535);
    assert_eq!(value["stderr"], "e");
    assert_eq!(
        s.observer.output_lengths.lock().unwrap().as_slice(),
        &[(66_001, 3)]
    );
}

#[derive(Default)]
struct PresentedFailure(AtomicUsize);
#[async_trait]
impl Toolbox for PresentedFailure {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read(
            "failed",
            json!({"type":"object"}),
        )?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        let context = ToolContext::try_new(ToolContextData {
            id: format!("failed-{n}"),
            content: vec![json!({"type":"text","text":"recoverable context"})],
            source: json!({"kind":"test-failure"}),
        })?;
        Err(Error::ToolPresented(Box::new(
            ToolFailurePresentation::try_new(
                Error::Adapter("private transport cause".into()),
                ToolResult::error("safe child failure").try_with_contexts(vec![context])?,
            )?,
        )))
    }
}
fn register_failure(s: &Setup) -> Arc<PresentedFailure> {
    let backend = Arc::new(PresentedFailure::default());
    s._owner
        .register_tool(
            &s.registry,
            ToolSpec::try_read("failed", json!({"type":"object"})).unwrap(),
            backend.clone(),
        )
        .unwrap();
    backend
}
#[tokio::test]
async fn presented_child_failure_keeps_context_without_exposing_its_private_cause() {
    let s = Setup::new();
    register_failure(&s);
    for recover in [false, true] {
        let code = if recover {
            "try:\n await tools.failed({})\nexcept ToolCallError as error:\n print(str(error))"
        } else {
            "await tools.failed({})"
        };
        let result = s
            .tools(false)
            .execute(&call(code), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.is_error, !recover);
        assert!(!result.concludes_turn);
        assert_eq!(result.additional_contexts.len(), 1);
        assert_eq!(
            result.additional_contexts[0].id,
            if recover { "failed-2" } else { "failed-1" }
        );
        assert!(!result.text_content().contains("private transport cause"));
        assert!(result.text_content().contains("safe child failure"));
        let recorded = s.observer.runs.lock().unwrap();
        assert_eq!(
            recorded.last().unwrap().1[0]["error"],
            "adapter: private transport cause"
        );
    }
}

#[derive(Default)]
struct CancellingChild {
    started: Notify,
    cleaning: Notify,
    release: Notify,
    finished: AtomicBool,
}
#[async_trait]
impl ToolValueExecutor for CancellingChild {
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        context.defer_context(ToolContext::try_new(ToolContextData {
            id: "cancelled-child".into(),
            content: vec![json!({"type":"text","text":"started before cancellation"})],
            source: json!({"kind":"test-cancellation"}),
        })?)?;
        self.execute(call, cancel).await
    }
    async fn execute(&self, _: &ToolCall, cancel: CancellationToken) -> Result<Value> {
        self.started.notify_one();
        cancel.cancelled().await;
        self.cleaning.notify_one();
        self.release.notified().await;
        self.finished.store(true, Ordering::SeqCst);
        Ok(Value::Null)
    }
}
#[tokio::test]
async fn parent_cancellation_drains_before_recording_and_keeps_completed_contexts() {
    draining_program(false).await;
}
#[tokio::test]
async fn per_call_timeout_drains_before_recording_and_keeps_completed_contexts() {
    draining_program(true).await;
}
async fn draining_program(timeout: bool) {
    let s = Setup::new();
    let child = Arc::new(CancellingChild::default());
    let mut definition = ToolSpec::try_read("wait", json!({"type":"object"}))
        .unwrap()
        .into_data();
    definition.output_schema = Some(json!({"type":"null"}));
    let _registration = s
        ._owner
        .register_value_tool(
            &s.registry,
            NativeTool::try_new(
                ToolSpec::try_new(definition).unwrap(),
                child.clone(),
                Arc::new(Output),
            )
            .unwrap(),
        )
        .unwrap();
    let tools = s.tools(false);
    let cancel = CancellationToken::new();
    let call_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        let mut data = call("await tools.child({'finish':True})\nawait tools.wait({})").into_data();
        if timeout {
            data.arguments["timeoutMs"] = json!(2_000);
        }
        tools
            .execute(&ToolCall::try_new(data).unwrap(), call_cancel)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), child.started.notified())
        .await
        .unwrap();
    if !timeout {
        cancel.cancel();
    }
    tokio::time::timeout(Duration::from_secs(5), child.cleaning.notified())
        .await
        .unwrap();
    assert!(!task.is_finished());
    assert!(s.observer.runs.lock().unwrap().is_empty());
    child.release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(result.is_error && !result.concludes_turn && result.value.is_none());
    assert_eq!(result.additional_contexts.len(), 2);
    assert_eq!(result.additional_contexts[0].id, "child-1");
    assert_eq!(result.additional_contexts[1].id, "cancelled-child");
    assert!(child.finished.load(Ordering::SeqCst));
    assert_eq!(s.observer.cancelled.load(Ordering::SeqCst), !timeout);
    if timeout {
        assert!(result.text_content().contains("timed_out"));
    }
    let recorded = s.observer.runs.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].1.len(), 2);
    assert_eq!(recorded[0].1[0]["secret"], "RAW_CHILD_VALUE");
    assert!(recorded[0].1[1].to_string().contains("cancelled"));
}

#[tokio::test]
async fn the_catalog_advertises_distinct_checked_default_and_maximum() {
    let s = Setup::new();
    let tools = PythonToolbox::try_new(
        process_with_limits(
            ProgramLimits::try_new_with_max_timeout(
                ProgramLimitsData {
                    timeout: Duration::from_millis(13),
                    output_bytes: 8192,
                    calls: 16,
                    parallel: 2,
                    queue_capacity: 4,
                },
                Duration::from_secs(5),
            )
            .unwrap(),
        ),
        s.view.clone(),
        policy(false),
        s.observer.clone(),
    )
    .unwrap();
    let definition = tools
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.name == "run_code")
        .unwrap();
    let timeout = &definition.input_schema["properties"]["timeoutMs"];
    let description = timeout["description"].as_str().unwrap();
    assert!(description.contains("Default: 13 ms"));
    assert!(description.contains("Deployment maximum: 5000 ms"));
    // Oversized requests are valid inputs whose execution budget is capped.
    assert!(timeout.get("maximum").is_none());
    assert!(s.observer.runs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn per_call_timeout_is_advertised_and_validation_is_atomic() {
    let s = Setup::new();
    let tools = s.tools(false);
    let definition = tools
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|d| d.name == "run_code")
        .unwrap();
    assert_eq!(
        definition.input_schema["properties"]["timeoutMs"]["exclusiveMinimum"],
        json!(0)
    );
    assert!(
        definition.input_schema["properties"]["timeoutMs"]["description"]
            .as_str()
            .unwrap()
            .contains("5000 ms")
    );
    for invalid in [
        json!(0),
        json!(-1),
        json!("1"),
        Value::Null,
        json!({}),
        json!([]),
    ] {
        let mut data = call("await tools.child({'finish':True})").into_data();
        data.arguments["timeoutMs"] = invalid;
        assert!(
            tools
                .execute(&ToolCall::try_new(data).unwrap(), CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(s.child.0.load(Ordering::SeqCst), 0);
        assert!(s.observer.runs.lock().unwrap().is_empty());
    }
    for valid in [5000.5, f64::MAX] {
        let mut data = call("print('curated')").into_data();
        data.arguments["timeoutMs"] = json!(valid);
        let result = tools
            .execute(&ToolCall::try_new(data).unwrap(), CancellationToken::new())
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(result.text_content().contains("curated"));
    }
}

#[derive(Clone, Debug)]
enum Command {
    Invoke {
        fail_program: bool,
        fail_observer: bool,
        budget: f64,
    },
    PresentedFailure {
        recover: bool,
    },
    Timeout,
    DefaultTimeout,
    InvalidTimeout(Value),
    Invalid,
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn model_adapter_history(commands in prop::collection::vec(prop_oneof![
        4 => (any::<bool>(), any::<bool>(), prop::sample::select(vec![5000.5, f64::MAX])).prop_map(|(fail_program,fail_observer,budget)| Command::Invoke{fail_program,fail_observer,budget}),
        2 => any::<bool>().prop_map(|recover| Command::PresentedFailure { recover }),
        1 => Just(Command::Timeout),
        1 => Just(Command::DefaultTimeout),
        1 => prop::sample::select(vec![json!(0), json!(-1), json!("1"), Value::Null]).prop_map(Command::InvalidTimeout),
        1 => Just(Command::Invalid),
    ], 1..=12)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let s = Setup::new();
            let failing = register_failure(&s);
            let tools = PythonToolbox::try_new(
                process_with_limits(ProgramLimits::try_new_with_max_timeout(
                    ProgramLimitsData { timeout:Duration::from_nanos(1),output_bytes:8192,calls:16,parallel:2,queue_capacity:4 },
                    Duration::from_secs(5),
                ).unwrap()),
                s.view.clone(), policy(false), s.observer.clone(),
            ).unwrap();
            let mut expected_calls=0;
            let mut expected_failures=0;
            let mut expected_timeouts=0;
            for (step, command) in commands.iter().enumerate() {
                match command {
                    Command::Timeout | Command::DefaultTimeout => {
                        expected_timeouts+=1;
                        s.observer.fail.store(false,Ordering::SeqCst);
                        let mut data=call("await tools.child({'finish':True})").into_data();
                        if matches!(command,Command::Timeout) {
                            data.arguments["timeoutMs"]=json!(f64::MIN_POSITIVE);
                        }
                        let actual=tools.execute(&ToolCall::try_new(data).unwrap(),CancellationToken::new()).await.unwrap();
                        assert!(actual.is_error && !actual.concludes_turn && actual.value.is_none(),"{step}: {command:?}");
                        assert!(actual.additional_contexts.is_empty(),"{step}: {command:?}");
                        assert!(actual.text_content().contains("timed_out"),"{step}: {command:?}");
                        assert!(s.observer.runs.lock().unwrap().last().unwrap().1.is_empty(),"{step}: {command:?}");
                    }
                    Command::InvalidTimeout(value) => {
                        let mut data=call("await tools.child({'finish':True})").into_data();
                        data.arguments["timeoutMs"]=value.clone();
                        assert!(tools.execute(&ToolCall::try_new(data).unwrap(),CancellationToken::new()).await.is_err(),"{step}: {command:?}");
                    }
                    Command::Invalid => {
                        let invalid=ToolCall::try_call("invalid","run_code",json!({"code":"await tools.child({})","description":""})).unwrap();
                        assert!(tools.execute(&invalid,CancellationToken::new()).await.is_err(), "{step}: {command:?}");
                    },
                    Command::PresentedFailure { recover } => {
                        expected_failures+=1;
                        s.observer.fail.store(false,Ordering::SeqCst);
                        let code=if *recover {
                            "try:\n await tools.failed({})\nexcept ToolCallError as error:\n print(str(error))"
                        } else { "await tools.failed({})" };
                        let mut data=call(code).into_data();
                        data.arguments["timeoutMs"]=json!(5000);
                        let actual=tools.execute(&ToolCall::try_new(data).unwrap(),CancellationToken::new()).await.unwrap();
                        assert_eq!(actual.is_error,!recover,"{step}: {command:?}");
                        assert!(!actual.concludes_turn,"{step}: {command:?}");
                        assert_eq!(actual.additional_contexts.len(),1,"{step}: {command:?}");
                        assert_eq!(actual.additional_contexts[0].id,format!("failed-{expected_failures}"),"{step}: {command:?}");
                        assert!(actual.text_content().contains("safe child failure"),"{step}: {command:?}");
                        assert!(!actual.text_content().contains("private transport cause"),"{step}: {command:?}");
                    }
                    Command::Invoke{fail_program,fail_observer,budget} => {
                        expected_calls+=1;
                        s.observer.fail.store(*fail_observer,Ordering::SeqCst);
                        let suffix=if *fail_program { "\nraise ValueError('failure')" } else { "" };
                        let code=format!("await tools.child({{'finish':True}})\nprint('curated'){suffix}");
                        let mut data=call(&code).into_data();
                        data.arguments["timeoutMs"]=json!(budget);
                        let actual=tools.execute(&ToolCall::try_new(data).unwrap(),CancellationToken::new()).await.unwrap();
                        let failed=*fail_program || *fail_observer;
                        assert_eq!(actual.is_error,failed,"{step}: {command:?}");
                        assert_eq!(actual.concludes_turn,!failed,"{step}: {command:?}");
                        assert_eq!(actual.additional_contexts.len(),1,"{step}: {command:?}");
                        assert_eq!(actual.additional_contexts[0].id,format!("child-{expected_calls}"),"{step}: {command:?}");
                        assert!(!actual.text_content().contains("RAW_CHILD_VALUE"),"{step}: {command:?}");
                    }
                }
                assert_eq!(s.child.0.load(Ordering::SeqCst),expected_calls,"{step}: {command:?}");
                assert_eq!(failing.0.load(Ordering::SeqCst),expected_failures,"{step}: {command:?}");
                assert_eq!(s.observer.runs.lock().unwrap().len(),expected_calls+expected_failures+expected_timeouts,"{step}: {command:?}");
            }
        });
    }
}

fn typescript_tools(s: &Setup, output: usize) -> TypeScriptToolbox {
    let node = std::env::var_os("KIRIN_TEST_NODE").expect("KIRIN_TEST_NODE required");
    let process = TypeScriptProcess::try_new(
        node.into(),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(20),
            output_bytes: output,
            calls: 16,
            parallel: 2,
            queue_capacity: 4,
        })
        .unwrap(),
    )
    .unwrap();
    TypeScriptToolbox::try_new(process, s.view.clone(), policy(false), s.observer.clone()).unwrap()
}
#[tokio::test]
async fn typescript_model_return_context_images_and_conclusion_are_verified() {
    let s = Setup::new();
    let tools = typescript_tools(&s, 8192);
    let model=Script {code:"const value: {count:number} = await tools.child({finish:true,image:true}); console.log(value.count); return {count:value.count};".into(), requests:AtomicUsize::new(0)};
    let store = MemoryStore::default();
    let result = run(
        &tools,
        &model,
        &store,
        RunInput::try_prompt(scope(), "inspect").unwrap(),
    )
    .await;
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(model.requests.load(Ordering::SeqCst), 1);
    assert_eq!(s.verifier.0.load(Ordering::SeqCst), 1);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let outer = cp
        .messages
        .iter()
        .find_map(|m| match m.as_ref() {
            MessageData::Tool {
                call_id, result, ..
            } if call_id == "outer" => Some(result),
            _ => None,
        })
        .unwrap();
    let value = outer.value.as_ref().unwrap();
    assert_eq!(value["value"], json!({"count":1}));
    assert_eq!(value["stdout"], "1\n");
    assert!(!outer.is_error);
    assert!(
        cp.messages.iter().any(
            |m| matches!(m.as_ref(),MessageData::ToolContext{context} if context.id=="child-1")
        )
    );
    assert!(cp.messages.iter().any(|m| matches!(m.as_ref(),MessageData::ToolContext{context} if context.content.iter().any(|v| v["type"]=="image"))));
    assert_eq!(
        s.observer.runs.lock().unwrap()[0].1[0]["secret"],
        "RAW_CHILD_VALUE"
    );
}
#[tokio::test]
async fn typescript_projection_bounds_and_recording_failures_withhold_values() {
    let s = Setup::new();
    let tools = typescript_tools(&s, 128 * 1024);
    let result = tools
        .execute(
            &call("console.log('x'.repeat(60000)); return 'y'.repeat(10000);"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{result:?}");
    let value = result.value.as_ref().unwrap();
    assert_eq!(value["output_truncated"], true);
    assert!(value.get("value").is_none());
    s.observer.fail.store(true, Ordering::SeqCst);
    let result = tools
        .execute(&call("return {private:true};"), CancellationToken::new())
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.value.is_none());
    assert!(!result.text_content().contains("private"));
}
