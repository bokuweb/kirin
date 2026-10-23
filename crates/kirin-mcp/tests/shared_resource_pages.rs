//! Raw JSON-RPC pagination fixtures also executed by the actual upstream SDK.
use kirin_core::{Error, ToolCall, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpProtocol, McpTools};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Deserialize)]
struct Scenario {
    name: String,
    method: String,
    tool: String,
    start: Option<String>,
    pages: Vec<Value>,
    expected: Option<Value>,
    trace: Vec<Value>,
}

fn scenarios() -> Vec<Scenario> {
    serde_json::from_str(include_str!("fixtures/resource_pages.json")).unwrap()
}

struct Wire {
    scenario: Scenario,
    journal: PathBuf,
}
impl Wire {
    fn accept(&self, message: Value) -> Option<Value> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal)
            .unwrap();
        writeln!(file, "{message}").unwrap();
        let id = message.get("id")?;
        let method = message["method"].as_str().unwrap();
        let mut response = json!({"jsonrpc":"2.0","id":id});
        if method == self.scenario.method {
            let cursor = &message["params"]["cursor"];
            let page = self
                .scenario
                .pages
                .iter()
                .find(|page| &page["cursor"] == cursor)
                .expect("unexpected cursor");
            if let Some(error) = page.get("error") {
                response["error"] = error.clone();
            } else {
                response["result"] = page["result"].clone();
            }
        } else {
            match method {
                "server/discover" => {
                    response["error"] = json!({"code":-32601,"message":"legacy fixture"})
                }
                "initialize" => {
                    response["result"] = json!({
                        "protocolVersion":message["params"]["protocolVersion"],
                        "serverInfo":{"name":"page-fixture","version":"1"},
                        "capabilities":{"resources":{}}
                    })
                }
                _ => panic!("unexpected request: {message}"),
            }
        }
        Some(response)
    }
}

fn serve(wire: Wire) {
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
        if !matches!(
            message["method"].as_str(),
            Some("initialize" | "server/discover")
        ) {
            assert_eq!(headers.get("mcp-session-id").unwrap(), "page-session");
        }
        let response = wire.lock().unwrap().accept(message);
        let Some(response) = response else {
            return StatusCode::ACCEPTED.into_response();
        };
        if sse {
            (
                [
                    ("content-type", "text/event-stream"),
                    ("mcp-session-id", "page-session"),
                ],
                format!("event: message\ndata: {response}\n\n"),
            )
                .into_response()
        } else {
            ([("mcp-session-id", "page-session")], Json(response)).into_response()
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

async fn check(scenario: &Scenario, mode: &str) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("wire.jsonl");
    let wire = Wire {
        scenario: scenario.clone(),
        journal: path.clone(),
    };
    let (connection, server) = if mode == "stdio" {
        (
            Connection::Stdio {
                name: "alpha".into(),
                command: std::env::current_exe().unwrap().to_str().unwrap().into(),
                args: vec![
                    "--wire-server".into(),
                    scenario.name.clone(),
                    path.to_str().unwrap().into(),
                ],
                env: BTreeMap::new(),
                tools: BTreeMap::new(),
            },
            None,
        )
    } else {
        let (url, task) = http_server(wire, mode == "sse").await;
        (
            Connection::Http {
                name: "alpha".into(),
                url,
                bearer_env: None,
                tools: BTreeMap::new(),
            },
            Some(task),
        )
    };
    let config = McpConfiguration::try_new(vec![connection], BTreeMap::new())
        .unwrap()
        .try_with_protocols(BTreeMap::from([("alpha".into(), McpProtocol::Legacy)]))
        .unwrap();
    let hub = McpTools::connect_configuration(config).await.unwrap();
    let mut arguments = json!({"server":"alpha"});
    if let Some(start) = &scenario.start {
        arguments["cursor"] = json!(start);
    }
    let call = ToolCall::try_call("list", &scenario.tool, arguments).unwrap();
    // Repeated reads must stay fresh. A failed second page must never become a
    // cached successful partial result on the next invocation.
    for _ in 0..2 {
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            hub.execute(&call, CancellationToken::new()),
        )
        .await
        .unwrap();
        match &scenario.expected {
            Some(expected) => assert_eq!(
                result.unwrap().structured_content.as_ref(),
                Some(expected),
                "{} over {mode}",
                scenario.name
            ),
            None => assert!(
                matches!(result, Err(Error::Adapter(message)) if message == "MCP request failed"),
                "partial result published: {} over {mode}",
                scenario.name
            ),
        }
    }
    hub.close().await;
    if let Some(task) = server {
        task.abort();
        task.await.unwrap_err();
    }
    let events: Vec<Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let requests: Vec<_> = events
        .iter()
        .filter(|event| event["method"] == scenario.method)
        .collect();
    let trace: Vec<_> = requests
        .iter()
        .map(|event| event["params"]["cursor"].clone())
        .collect();
    let expected_trace: Vec<_> = scenario
        .trace
        .iter()
        .chain(&scenario.trace)
        .cloned()
        .collect();
    assert_eq!(trace, expected_trace, "{} over {mode}", scenario.name);
    let ids: std::collections::BTreeSet<_> = requests
        .iter()
        .map(|event| event["id"].to_string())
        .collect();
    assert_eq!(ids.len(), requests.len());
    assert_eq!(
        events
            .iter()
            .filter(|event| event["method"] == "initialize")
            .count(),
        1
    );
    println!("test {} over {mode} ... ok", scenario.name);
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--wire-server") {
        serve(Wire {
            scenario: scenarios()
                .into_iter()
                .find(|case| case.name == args[2])
                .unwrap(),
            journal: Path::new(&args[3]).into(),
        });
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            if args.get(1).is_some_and(|arg| arg == "--http-wire-server") {
                let wire = Wire {
                    scenario: scenarios()
                        .into_iter()
                        .find(|case| case.name == args[2])
                        .unwrap(),
                    journal: Path::new(&args[3]).into(),
                };
                let (url, task) = http_server(wire, args[4] == "sse").await;
                println!("{url}");
                std::io::stdout().flush().unwrap();
                task.await.unwrap();
                return;
            }
            let cases = scenarios();
            println!("running {} tests", cases.len() * 3);
            for mode in ["stdio", "json", "sse"] {
                for scenario in &cases {
                    check(scenario, mode).await;
                }
            }
            println!(
                "test result: ok. {} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
                cases.len() * 3
            );
        });
}
