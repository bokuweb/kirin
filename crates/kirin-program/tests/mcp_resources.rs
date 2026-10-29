//! Resource JSON crosses the scoped registry, scheduler and real interpreters.
use async_trait::async_trait;
use kirin_core::*;
use kirin_mcp::{McpResourceProvider, McpResourceRequest, McpTools};
use kirin_program::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const BLOB: &str = "UFJJVkFURV9CSU5BUlk=";
type Trace = Arc<Mutex<Vec<Value>>>;

fn process() -> PythonProcess {
    PythonProcess::try_new(
        std::env::var_os("KIRIN_TEST_PYTHON")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/usr/bin/python3")),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(5),
            output_bytes: 8192,
            calls: 8,
            parallel: 2,
            queue_capacity: 4,
        })
        .unwrap(),
    )
    .unwrap()
}
fn layer(path: &[&str]) -> SkillLayer {
    SkillLayer::try_new(path.iter().map(|s| (*s).to_owned()).collect()).unwrap()
}
async fn bind(owner: &RuntimeScope, registry: &ScopedToolRegistry) -> Vec<ScopeRegistration> {
    let resources = Arc::new(owner.resources().unwrap());
    let definitions = resources.catalog().await.unwrap();
    assert_eq!(definitions.len(), 3);
    definitions
        .into_iter()
        .map(|definition| {
            owner
                .register_tool(registry, definition, resources.clone())
                .unwrap()
        })
        .collect()
}
async fn evaluate(view: ScopedToolbox, code: &str) -> ProgramReport {
    process()
        .run(
            &PythonProgram::try_new(code.into()).unwrap(),
            view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap()
}

#[derive(Clone)]
struct Wire(Trace);
impl ServerHandler for Wire {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_resources().build();
        info
    }
    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourcesResult, ErrorData> {
        let cursor = params.and_then(|p| p.cursor);
        self.0
            .lock()
            .unwrap()
            .push(json!({"method":"resources/list","cursor":cursor}));
        Ok(serde_json::from_value(if cursor.is_none() {
            json!({"resources":[{"uri":"test://first","name":"first"}],"nextCursor":"next"})
        } else {
            assert_eq!(cursor.as_deref(), Some("next"));
            json!({"resources":[{"uri":"test://second","name":"second"}]})
        })
        .unwrap())
    }
    async fn list_resource_templates(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourceTemplatesResult, ErrorData> {
        assert!(params.and_then(|p| p.cursor).is_none());
        self.0
            .lock()
            .unwrap()
            .push(json!({"method":"resources/templates/list"}));
        Ok(serde_json::from_value(
            json!({"resourceTemplates":[{"uriTemplate":"test://{id}","name":"by-id"}]}),
        )
        .unwrap())
    }
    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ReadResourceResponse, ErrorData> {
        self.0
            .lock()
            .unwrap()
            .push(json!({"method":"resources/read","uri":params.uri}));
        Ok(
            serde_json::from_value::<ReadResourceResult>(json!({"contents":[
                {"uri":params.uri,"text":"hello 日本語"},
                {"uri":"test://binary","mimeType":"application/octet-stream","blob":BLOB}
            ]}))
            .unwrap()
            .into(),
        )
    }
}
async fn hub(trace: Trace) -> Arc<McpTools> {
    let (a, b) = tokio::io::duplex(65536);
    tokio::spawn(async move {
        let _ = Wire(trace).serve(a).await.unwrap().waiting().await;
    });
    let mut hub = McpTools::default();
    hub.attach("docs", ().serve(b).await.unwrap(), Default::default())
        .await
        .unwrap();
    Arc::new(hub)
}
const CODE: &str = "import json\nr = await tools.list_mcp_resources({'server':'docs'})\nt = await tools.list_mcp_resource_templates({'server':'docs'})\nv = await tools.read_mcp_resource({'server':'docs','uri':'test://first'})\nassert len(v['contents'][1]['blob']) == 20\nprint(json.dumps({'resources':len(r['resources']),'template':t['resourceTemplates'][0]['name'],'text':v['contents'][0]['text']},sort_keys=True,ensure_ascii=False))";
const OUTPUT: &str = "{\"resources\": 2, \"template\": \"by-id\", \"text\": \"hello 日本語\"}\n";

#[tokio::test]
async fn every_resource_method_crosses_the_wire_and_python_without_losing_json() {
    resource_roundtrip(false).await;
}
#[tokio::test]
async fn every_resource_method_crosses_the_wire_and_typescript_without_losing_json() {
    resource_roundtrip(true).await;
}
async fn resource_roundtrip(typescript: bool) {
    let trace = Trace::default();
    let runtime = ScopedRuntime::try_new(8, 8).unwrap();
    let root = runtime.try_scope(layer(&[]), 8).unwrap();
    let agent = runtime.try_scope(layer(&["agent"]), 8).unwrap();
    let _resource = root
        .register_resource("docs", hub(trace.clone()).await)
        .unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let _routes = bind(&agent, &registry).await;
    assert!(trace.lock().unwrap().is_empty());
    let view = registry.view(&agent).unwrap();
    let report = if typescript {
        TypeScriptProcess::try_new(
            std::env::var_os("KIRIN_TEST_NODE")
                .expect("KIRIN_TEST_NODE required")
                .into(),
            ProgramLimits::try_new(ProgramLimitsData {
                timeout: Duration::from_secs(20),
                output_bytes: 8192,
                calls: 8,
                parallel: 2,
                queue_capacity: 4,
            })
            .unwrap(),
        )
        .unwrap()
        .run(
            &TypeScriptProgram::try_new(
                r#"
            const r = await tools.list_mcp_resources({server:'docs'});
            const t = await tools.list_mcp_resource_templates({server:'docs'});
            const v = await tools.read_mcp_resource({server:'docs',uri:'test://first'});
            if (v.contents[1].blob.length !== 20) throw Error('lost binary data');
            console.log(JSON.stringify({resources:r.resources.length,
                template:t.resourceTemplates[0].name,text:v.contents[0].text}));
        "#
                .into(),
            )
            .unwrap(),
            view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap()
    } else {
        evaluate(view, CODE).await
    };
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(
        serde_json::from_str::<Value>(report.stdout()).unwrap(),
        serde_json::from_str::<Value>(OUTPUT).unwrap()
    );
    assert_eq!(report.dispatches().len(), 3);
    for dispatch in report.dispatches() {
        let result = dispatch.result().unwrap();
        assert!(result.value.is_some() && result.structured_content.is_none());
        let restored: ToolResult =
            serde_json::from_value(serde_json::to_value(result).unwrap()).unwrap();
        assert_eq!(&restored, result);
    }
    let read = report.dispatches()[2].result().unwrap();
    assert_eq!(read.value.as_ref().unwrap()["contents"][1]["blob"], BLOB);
    assert!(!read.model_content().unwrap().contains(BLOB));
    assert!(read.model_content().unwrap().contains("MCP server: docs"));
    assert_eq!(
        *trace.lock().unwrap(),
        vec![
            json!({"method":"resources/list","cursor":null}),
            json!({"method":"resources/list","cursor":"next"}),
            json!({"method":"resources/templates/list"}),
            json!({"method":"resources/read","uri":"test://first"}),
        ]
    );
    agent.dispose().await.unwrap();
    root.dispose().await.unwrap();
}

#[derive(Default)]
struct Observer(Mutex<Vec<Value>>);
#[async_trait]
impl ProgramObserver for Observer {
    async fn record(
        &self,
        _: &ToolCall,
        report: &ProgramReport,
        _: CancellationToken,
    ) -> Result<()> {
        assert_eq!(report.status(), &ProgramStatus::Completed);
        self.0.lock().unwrap().extend(
            report
                .dispatches()
                .iter()
                .map(|d| d.result().unwrap().data()),
        );
        Ok(())
    }
}
struct Script(AtomicUsize);
#[async_trait]
impl Model for Script {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        assert!(
            !serde_json::to_string(&request.messages)
                .unwrap()
                .contains(BLOB)
        );
        assert!(request.system.contains("read_mcp_resource"));
        let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        ModelResponse::try_new(ModelResponseData {
            text: if first { String::new() } else { "done".into() },
            calls: if first {
                vec![
                    ToolCall::try_call(
                        "outer",
                        "run_code",
                        json!({"code":CODE,"description":"Summarize resources"}),
                    )
                    .unwrap(),
                ]
            } else {
                vec![]
            },
            ..Default::default()
        })
    }
}
#[tokio::test]
async fn the_agent_persists_curated_output_and_the_host_observes_raw_resources() {
    let trace = Trace::default();
    let runtime = ScopedRuntime::try_new(8, 8).unwrap();
    let root = runtime.try_scope(layer(&[]), 8).unwrap();
    let agent = runtime.try_scope(layer(&["agent"]), 8).unwrap();
    let _resource = root
        .register_resource("docs", hub(trace.clone()).await)
        .unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let _routes = bind(&agent, &registry).await;
    let observer = Arc::new(Observer::default());
    let tools = PythonToolbox::try_new(
        process(),
        registry.view(&agent).unwrap(),
        ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "list_mcp_resources".into(),
                arguments: json!({"server":"docs"}),
                expected: BTreeMap::from([("/resources/0/name".into(), json!("first"))]),
            })
            .unwrap(),
        },
        observer.clone(),
    )
    .unwrap();
    let store = MemoryStore::default();
    let model = Script(AtomicUsize::new(0));
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "resource-agent".into(),
    })
    .unwrap();
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::default(),
        system: "Use the Python resource bindings".into(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope.clone(), "summarize").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(model.0.load(Ordering::SeqCst), 2);
    let cp = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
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
    assert!(!outer.is_error);
    assert_eq!(outer.value.as_ref().unwrap()["stdout"], OUTPUT);
    assert!(!serde_json::to_string(&cp).unwrap().contains(BLOB));
    assert_eq!(observer.0.lock().unwrap()[2]["contents"][1]["blob"], BLOB);
    // The verifier performs a fresh two-page read after the three program calls.
    assert_eq!(trace.lock().unwrap().len(), 6);
    agent.dispose().await.unwrap();
    root.dispose().await.unwrap();
}

struct Provider {
    id: u8,
    fail: bool,
    trace: Trace,
}
#[async_trait]
impl McpResourceProvider for Provider {
    async fn request(&self, request: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
        self.trace
            .lock()
            .unwrap()
            .push(json!({"id":self.id,"arguments":request.call().arguments}));
        if self.fail {
            Err(Error::Adapter("provider unavailable".into()))
        } else {
            Ok(json!({"provider":self.id,"contents":[{"uri":"test://first","blob":BLOB}]}))
        }
    }
}
#[derive(Clone, Debug)]
enum Command {
    Install(u8, bool),
    Remove,
    Read(bool),
    Invalid,
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn resource_registration_histories(commands in prop::collection::vec(prop_oneof![
        3 => (1u8..=9,any::<bool>()).prop_map(|(id,fail)|Command::Install(id,fail)),
        2 => Just(Command::Remove),
        4 => any::<bool>().prop_map(Command::Read),
        1 => Just(Command::Invalid),
    ],1..=12)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let trace = Trace::default();
            let runtime = ScopedRuntime::try_new(8,8).unwrap();
            let root = runtime.try_scope(layer(&[]), 8).unwrap();
            let agent = runtime.try_scope(layer(&["agent"]), 64).unwrap();
            let sibling = runtime.try_scope(layer(&["sibling"]),8).unwrap();
            let _root_resource = root.register_resource("docs",Arc::new(Provider {id:0,fail:false,trace:trace.clone()})).unwrap();
            let _private = sibling.register_resource("private",Arc::new(Provider {id:99,fail:false,trace:trace.clone()})).unwrap();
            let registry = runtime.try_tool_registry(8).unwrap();
            let _routes = bind(&agent,&registry).await;
            let view = registry.view(&agent).unwrap();
            let mut registration: Option<ScopeRegistration> = None;
            let mut local: Option<(u8,bool)> = None;
            let mut expected = vec![];
            for (step,command) in commands.iter().enumerate() {
                match command {
                    Command::Install(id,fail) => {
                        if let Some(old)=registration.take() { old.dispose().unwrap(); }
                        registration=Some(agent.register_resource("docs",Arc::new(Provider {id:*id,fail:*fail,trace:trace.clone()})).unwrap());
                        local=Some((*id,*fail));
                    }
                    Command::Remove => {
                        if let Some(old)=registration.take() { old.dispose().unwrap(); }
                        local=None;
                    }
                    Command::Read(private) => {
                        let (id,fail)=local.unwrap_or((0,false));
                        let server=if *private {"private"} else {"docs"};
                        let code=format!("try:\n v = await tools.read_mcp_resource({{'server':'{server}','uri':'test://first'}})\n print(v['provider'])\nexcept ToolCallError:\n print('unavailable')");
                        let report=evaluate(view.clone(),&code).await;
                        assert_eq!(report.status(),&ProgramStatus::Completed,"{step}: {command:?}");
                        assert_eq!(report.stdout(),if *private || fail { "unavailable\n".into() } else { format!("{id}\n") },"{step}: {command:?}");
                        if !private { expected.push(json!({"id":id,"arguments":{"server":"docs","uri":"test://first"}})); }
                    }
                    Command::Invalid => {
                        let report=evaluate(view.clone(),"try:\n await tools.read_mcp_resource({'server':'docs','uri':False})\nexcept ToolCallError:\n print('invalid')").await;
                        assert_eq!(report.status(),&ProgramStatus::Completed,"{step}: {command:?}");
                        assert_eq!(report.stdout(),"invalid\n","{step}: {command:?}");
                    }
                }
                // Observe the currently selected provider after every operation.
                let (id,fail)=local.unwrap_or((0,false));
                let result=view.execute(&ToolCall::try_call("observe","read_mcp_resource",json!({"server":"docs","uri":"test://first"})).unwrap(),CancellationToken::new()).await;
                expected.push(json!({"id":id,"arguments":{"server":"docs","uri":"test://first"}}));
                if fail { assert!(result.is_err(),"{step}: {command:?}"); }
                else { assert_eq!(result.unwrap().value.as_ref().unwrap()["provider"],id,"{step}: {command:?}"); }
                assert_eq!(*trace.lock().unwrap(),expected,"{step}: {command:?}");
            }
            agent.dispose().await.unwrap();
            sibling.dispose().await.unwrap();
            root.dispose().await.unwrap();
        });
    }
}
