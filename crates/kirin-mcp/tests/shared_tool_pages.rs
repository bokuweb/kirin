//! Shared raw wire histories for fresh, atomic paginated tool generations.
use kirin_core::{ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpProtocol, McpTools};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Deserialize)]
struct Scenario {
    name: String,
    pages: Vec<Value>,
    accepted: bool,
    expected: Vec<u8>,
    trace: Vec<Value>,
}
fn scenarios() -> Vec<Scenario> {
    serde_json::from_str(include_str!("fixtures/tool_pages.json")).unwrap()
}
fn tool(id: u8, version: u8) -> Value {
    json!({"name":format!("t{id}"),"description":format!("version {version}"),"inputSchema":{"type":"object"}})
}
struct Wire {
    scenario: Scenario,
    journal: PathBuf,
    modern: bool,
    started: bool,
}
impl Wire {
    fn accept(&mut self, message: Value) -> Option<Value> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal)
            .unwrap();
        writeln!(file, "{message}").unwrap();
        let id = message.get("id")?;
        let method = message["method"].as_str().unwrap();
        if self.modern {
            assert_eq!(
                message["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
                "2026-07-28"
            );
        }
        let mut result = match method {
            "server/discover" => {
                assert!(self.modern);
                json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private"})
            }
            "initialize" => {
                assert!(!self.modern);
                json!({"protocolVersion":message["params"]["protocolVersion"],"serverInfo":{"name":"tool-pages","version":"1"},"capabilities":{"tools":{}}})
            }
            "tools/list" if !self.started => {
                assert!(message["params"]["cursor"].is_null());
                self.started = true;
                json!({"tools":[tool(0,0),tool(1,0),tool(2,0)]})
            }
            "tools/list" => {
                let cursor = &message["params"]["cursor"];
                let page = self
                    .scenario
                    .pages
                    .iter()
                    .find(|page| &page["cursor"] == cursor)
                    .expect("unexpected cursor");
                if page["error"] == true {
                    return Some(
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"page unavailable"}}),
                    );
                }
                let mut result = json!({"tools":page["tools"].as_array().unwrap().iter().map(|id| tool(id.as_u64().unwrap() as u8,1)).collect::<Vec<_>>()});
                if let Some(next) = page.get("next") {
                    result["nextCursor"] = next.clone();
                }
                result
            }
            "tools/call" => {
                json!({"content":[],"structuredContent":{"wire":message["params"]["name"]}})
            }
            _ => panic!("unexpected method: {method}"),
        };
        if self.modern && method != "server/discover" {
            result["resultType"] = json!("complete");
            if method == "tools/list" {
                result["ttlMs"] = json!(60000);
                result["cacheScope"] = json!("private");
            }
        }
        Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
    }
}
fn serve(mut wire: Wire) {
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lines() {
        if let Some(response) = wire.accept(serde_json::from_str(&line.unwrap()).unwrap()) {
            writeln!(output, "{response}").unwrap();
            output.flush().unwrap();
        }
    }
}
async fn http_server(wire: Wire, sse: bool) -> (String, tokio::task::JoinHandle<()>) {
    use axum::{
        Json,
        extract::State,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    async fn receive(
        State((wire, sse)): State<(Arc<Mutex<Wire>>, bool)>,
        headers: HeaderMap,
        Json(message): Json<Value>,
    ) -> axum::response::Response {
        let mut wire = wire.lock().unwrap();
        if !wire.modern && !matches!(message["method"].as_str(), Some("initialize")) {
            assert_eq!(headers.get("mcp-session-id").unwrap(), "tool-page-session");
        }
        let Some(response) = wire.accept(message) else {
            return StatusCode::ACCEPTED.into_response();
        };
        if sse {
            (
                [
                    ("content-type", "text/event-stream"),
                    ("mcp-session-id", "tool-page-session"),
                ],
                format!("event: message\ndata: {response}\n\n"),
            )
                .into_response()
        } else {
            ([("mcp-session-id", "tool-page-session")], Json(response)).into_response()
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route("/mcp", post(receive).delete(|| async { StatusCode::OK }))
        .with_state((Arc::new(Mutex::new(wire)), sse));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, task)
}
fn wire(scenario: Scenario, journal: &Path, modern: bool) -> Wire {
    Wire {
        scenario,
        journal: journal.into(),
        modern,
        started: false,
    }
}
async fn check(scenario: &Scenario, mode: &str, modern: bool) {
    let directory = tempfile::tempdir().unwrap();
    let journal = directory.path().join("wire.jsonl");
    let policies = (0..3)
        .map(|id| (format!("t{id}"), ToolPolicy::ReadOnly { poll: false }))
        .collect();
    let (connection, server) = if mode == "stdio" {
        (
            Connection::Stdio {
                name: "test".into(),
                command: std::env::current_exe().unwrap().to_str().unwrap().into(),
                args: vec![
                    "--wire-server".into(),
                    scenario.name.clone(),
                    journal.to_str().unwrap().into(),
                    modern.to_string(),
                ],
                env: BTreeMap::new(),
                tools: policies,
            },
            None,
        )
    } else {
        let (url, task) =
            http_server(wire(scenario.clone(), &journal, modern), mode == "sse").await;
        (
            Connection::Http {
                name: "test".into(),
                url,
                bearer_env: None,
                tools: policies,
            },
            Some(task),
        )
    };
    let config = McpConfiguration::try_new(vec![connection], BTreeMap::new())
        .unwrap()
        .try_with_protocols(BTreeMap::from([(
            "test".into(),
            if modern {
                McpProtocol::Modern
            } else {
                McpProtocol::Legacy
            },
        )]))
        .unwrap();
    let hub = McpTools::connect_configuration(config).await.unwrap();
    for _ in 0..2 {
        let refreshed = tokio::time::timeout(Duration::from_secs(5), hub.refresh("test"))
            .await
            .unwrap();
        assert_eq!(
            refreshed.is_ok(),
            scenario.accepted,
            "{} {mode} modern={modern}",
            scenario.name
        );
        let mut snapshot: Vec<_> = hub
            .catalog()
            .await
            .unwrap()
            .iter()
            .filter(|spec| spec.name.starts_with("test__"))
            .map(|spec| (spec.name.clone(), spec.description.clone()))
            .collect();
        snapshot.sort();
        assert_eq!(
            snapshot,
            scenario
                .expected
                .iter()
                .map(|id| (
                    format!("test__t{id}"),
                    format!("version {}", u8::from(scenario.accepted))
                ))
                .collect::<Vec<_>>()
        );
        for id in &scenario.expected {
            let result = hub
                .execute(
                    &ToolCall::try_call("call", &format!("test__t{id}"), json!({})).unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(result.data(), json!({"wire":format!("t{id}")}));
        }
    }
    hub.close().await;
    if let Some(task) = server {
        task.abort();
        let _ = task.await;
    }
    let events: Vec<Value> = std::fs::read_to_string(journal)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let lists: Vec<_> = events
        .iter()
        .filter(|event| event["method"] == "tools/list")
        .collect();
    let expected: Vec<_> = std::iter::once(Value::Null)
        .chain(scenario.trace.iter().chain(&scenario.trace).cloned())
        .collect();
    assert_eq!(
        lists
            .iter()
            .map(|event| event["params"]["cursor"].clone())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        lists
            .iter()
            .map(|event| event["id"].to_string())
            .collect::<BTreeSet<_>>()
            .len(),
        lists.len()
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["method"] == "initialize")
            .count(),
        usize::from(!modern)
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["method"] == "tools/call")
            .map(|event| event["params"]["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        scenario
            .expected
            .iter()
            .chain(&scenario.expected)
            .map(|id| format!("t{id}"))
            .collect::<Vec<_>>()
    );
    println!(
        "test shared_tool_pages::{}::{mode}::modern={modern} ... ok",
        scenario.name
    );
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let cases = scenarios();
    if args.get(1).is_some_and(|arg| arg == "--wire-server") {
        serve(wire(
            cases.into_iter().find(|case| case.name == args[2]).unwrap(),
            Path::new(&args[3]),
            args[4] == "true",
        ));
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            if args.get(1).is_some_and(|arg| arg == "--http-wire-server") {
                let (url, task) = http_server(
                    wire(
                        cases.into_iter().find(|case| case.name == args[2]).unwrap(),
                        Path::new(&args[3]),
                        args[5] == "true",
                    ),
                    args[4] == "sse",
                )
                .await;
                println!("{url}");
                std::io::stdout().flush().unwrap();
                task.await.unwrap();
                return;
            }
            for mode in ["stdio", "json", "sse"] {
                for modern in [false, true] {
                    for scenario in &cases {
                        check(scenario, mode, modern).await;
                    }
                }
            }
            println!(
                "test result: ok. {} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
                cases.len() * 6
            );
        });
}
