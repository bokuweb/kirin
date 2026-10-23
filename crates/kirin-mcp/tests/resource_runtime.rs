//! Shared histories executed by the actual upstream Cordis, ToolRuntime,
//! SystemPrompt and McpResourceRuntime in check_mcp_resource_runtime_reference.mjs.
use async_trait::async_trait;
use kirin_core::{Error, ToolCall, ToolResult, Toolbox};
use kirin_mcp::{
    McpResourceProvider, McpResourceRequest, McpResourceScope, ScopedMcpResourceView,
    ScopedMcpResources,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, sync::Mutex, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[path = "common/prompt_snapshots.rs"]
mod prompt_snapshots;

type Trace = Arc<Mutex<Vec<Value>>>;
const DEADLINE: Duration = Duration::from_secs(5);
const TOOLS: [&str; 3] = [
    "list_mcp_resource_templates",
    "list_mcp_resources",
    "read_mcp_resource",
];

fn request_value(tool: &str, args: &Value) -> Value {
    let method = match tool {
        "list_mcp_resources" => "resources/list",
        "list_mcp_resource_templates" => "resources/templates/list",
        "read_mcp_resource" => "resources/read",
        _ => panic!("unknown resource tool"),
    };
    let mut value = json!({"method": method});
    for key in ["cursor", "uri"] {
        if let Some(field) = args.get(key) {
            value[key] = field.clone();
        }
    }
    value
}

struct Provider {
    id: String,
    fail: bool,
    trace: Trace,
    entered: Arc<Notify>,
    release: Option<Arc<Notify>>,
}
#[async_trait]
impl McpResourceProvider for Provider {
    fn server_instructions(&self, _: &str) -> kirin_core::Result<kirin_mcp::McpServerInstructions> {
        kirin_mcp::McpServerInstructions::try_new(instruction_text(&self.id))
    }
    async fn request(
        &self,
        request: &McpResourceRequest,
        _: CancellationToken,
    ) -> kirin_core::Result<Value> {
        let value = json!({"provider":self.id,
            "request":request_value(&request.call().name, &request.call().arguments)});
        self.trace.lock().unwrap().push(value.clone());
        self.entered.notify_one();
        if let Some(release) = &self.release {
            release.notified().await;
        }
        if self.fail {
            Err(Error::Invalid("provider failure".into()))
        } else {
            Ok(value)
        }
    }
}

fn instruction_text(id: &str) -> String {
    format!("Literal ${{value}} {{{{secret}}}} 日本語 [provider:{id}]")
}

async fn execute(view: &ScopedMcpResourceView, command: &Value) -> kirin_core::Result<ToolResult> {
    let call = ToolCall::try_call(
        "shared-resource-runtime",
        command["tool"].as_str().unwrap(),
        command["arguments"].clone(),
    )
    .unwrap();
    tokio::time::timeout(DEADLINE, view.execute(&call, CancellationToken::new()))
        .await
        .expect("resource call timed out")
}

fn expected(command: &Value) -> Value {
    json!({"provider":command["provider"],
        "request":request_value(command["tool"].as_str().unwrap(), &command["arguments"])})
}

fn assert_result(result: &ToolResult, command: &Value) {
    assert_eq!(result.data(), expected(command), "{command}");
    let prefix = format!(
        "MCP server: {}\n",
        command["arguments"]["server"].as_str().unwrap()
    );
    let projection = result
        .model_text
        .as_deref()
        .unwrap()
        .strip_prefix(&prefix)
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(projection).unwrap(),
        expected(command)
    );
}

fn assert_trace(trace: &Trace, command: &Value) {
    let expected = if command["provider"].is_null() {
        vec![]
    } else {
        vec![expected(command)]
    };
    assert_eq!(*trace.lock().unwrap(), expected, "{command}");
}

async fn assert_visible(
    views: &[ScopedMcpResourceView],
    visible: &Value,
    guidance_names: Option<&Value>,
    trace: &Trace,
) {
    assert_eq!(visible.as_array().unwrap().len(), views.len());
    for (index, (view, servers)) in views.iter().zip(visible.as_array().unwrap()).enumerate() {
        trace.lock().unwrap().clear();
        let mut names: Vec<_> = servers.as_object().unwrap().keys().cloned().collect();
        names.sort();
        if let Some(expected) = guidance_names {
            let ordered: Vec<String> = serde_json::from_value(expected[index].clone()).unwrap();
            let mut members = ordered.clone();
            members.sort();
            assert_eq!(
                members, names,
                "guidance fixture must include every visible server"
            );
            names = ordered;
        }
        let mut tools: Vec<_> = view
            .catalog()
            .await
            .unwrap()
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        tools.sort();
        assert_eq!(
            tools,
            if names.is_empty() {
                vec![]
            } else {
                TOOLS.map(String::from).to_vec()
            }
        );
        let guidance = view.instructions().unwrap();
        let mut sections = vec![];
        if !names.is_empty() {
            sections.push(format!(
                "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: {}.",
                serde_json::to_string(&names).unwrap()
            ));
            sections.extend(
                names
                    .iter()
                    .map(|name| instruction_text(servers[name].as_str().unwrap())),
            );
        }
        assert_eq!(guidance, sections.join("\n\n"));
        assert!(
            trace.lock().unwrap().is_empty(),
            "catalog/guidance must not read resources"
        );
        for server in names {
            trace.lock().unwrap().clear();
            let command = json!({"tool":"read_mcp_resource", "arguments":{
                "server":server,"uri":"docs://same"},"provider":servers[&server]});
            assert_result(&execute(view, &command).await.unwrap(), &command);
            assert_trace(trace, &command);
        }
    }
}

#[tokio::test]
async fn shared_upstream_resource_runtime_histories() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_resource_runtime.json")).unwrap();
    let scopes: Vec<_> = [None, Some("a"), Some("b"), Some("child"), Some("leaf")]
        .into_iter()
        .map(|name| {
            McpResourceScope::try_new(name.into_iter().map(String::from).collect()).unwrap()
        })
        .collect();
    for case in cases {
        let registry = ScopedMcpResources::try_new(16).unwrap();
        let views: Vec<_> = scopes
            .iter()
            .map(|s| registry.view(s.clone()).unwrap())
            .collect();
        let trace: Trace = Arc::default();
        let mut registrations = BTreeMap::new();
        let mut controls = BTreeMap::new();
        let mut bindings = BTreeMap::new();
        let mut pending = BTreeMap::new();
        for (step, command) in case["commands"].as_array().unwrap().iter().enumerate() {
            let owner = command["scope"].as_u64().unwrap_or(0) as usize;
            let id = command["id"].as_str().unwrap_or("");
            let mutation = matches!(
                command["op"].as_str().unwrap(),
                "register" | "dispose" | "dispose_scope" | "bind" | "rebind"
            );
            if mutation {
                trace.lock().unwrap().clear();
            }
            let result = match command["op"].as_str().unwrap() {
                "register" => {
                    let provider = Arc::new(Provider {
                        id: id.into(),
                        fail: command["fail"] == true,
                        trace: trace.clone(),
                        entered: Arc::default(),
                        release: (command["hold"] == true).then(Arc::default),
                    });
                    registry
                        .register(
                            scopes[owner].clone(),
                            command["server"].as_str().unwrap(),
                            provider.clone(),
                        )
                        .map(|handle| {
                            registrations.insert(id.to_owned(), (owner, handle));
                            // Retain gates only: the fixture must not keep the
                            // provider alive after its registration is removed.
                            controls.insert(
                                id.to_owned(),
                                (provider.entered.clone(), provider.release.clone()),
                            );
                        })
                }
                "dispose" => registrations[id].1.dispose().map(|_| ()),
                "dispose_scope" => {
                    for (scope, handle) in registrations.values() {
                        if *scope == owner {
                            handle.dispose().unwrap();
                        }
                    }
                    Ok(())
                }
                "bind" => registry
                    .bind_parent(
                        scopes[owner].clone(),
                        scopes[command["parent"].as_u64().unwrap() as usize].clone(),
                    )
                    .map(|binding| {
                        bindings.insert(owner, binding);
                    }),
                "rebind" => bindings[&owner]
                    .rebind(scopes[command["parent"].as_u64().unwrap() as usize].clone())
                    .map(|_| ()),
                "check" => {
                    prompt_snapshots::check(
                        case["name"].as_str().unwrap(),
                        &step.to_string(),
                        &views,
                    );
                    assert_visible(
                        &views,
                        &command["visible"],
                        command.get("guidance_names"),
                        &trace,
                    )
                    .await;
                    Ok(())
                }
                "call" => {
                    trace.lock().unwrap().clear();
                    let result = execute(&views[owner], command).await;
                    assert_trace(&trace, command);
                    if command["error"] == true {
                        assert!(result.is_err(), "{command}");
                    } else {
                        assert_result(&result.unwrap(), command);
                    }
                    // This branch already checks the expected call failure and trace.
                    continue;
                }
                "start" => {
                    trace.lock().unwrap().clear();
                    let view = views[owner].clone();
                    let command = command.clone();
                    let (entered, release) =
                        controls[command["provider"].as_str().unwrap()].clone();
                    let completion = command.clone();
                    let task = tokio::spawn(async move { execute(&view, &command).await });
                    tokio::time::timeout(DEADLINE, entered.notified())
                        .await
                        .unwrap();
                    assert_trace(&trace, &case["commands"][step]);
                    pending.insert(id.to_owned(), (task, release.unwrap(), completion));
                    Ok(())
                }
                "finish" => {
                    let (task, release, command) = pending.remove(id).unwrap();
                    release.notify_one();
                    assert_result(
                        &tokio::time::timeout(DEADLINE, task)
                            .await
                            .unwrap()
                            .unwrap()
                            .unwrap(),
                        &command,
                    );
                    Ok(())
                }
                _ => panic!("unknown command {command}"),
            };
            assert_eq!(
                result.is_err(),
                command["error"] == true,
                "{}, step {step}: {command}: {result:?}",
                case["name"]
            );
            if mutation {
                assert!(trace.lock().unwrap().is_empty(), "{command}");
            }
        }
        assert!(pending.is_empty());
        for (_, handle) in registrations.values() {
            handle.dispose().unwrap();
        }
        assert_visible(&views, &json!([{}, {}, {}, {}, {}]), None, &trace).await;
        prompt_snapshots::check(case["name"].as_str().unwrap(), "disposed", &views);
    }
}
