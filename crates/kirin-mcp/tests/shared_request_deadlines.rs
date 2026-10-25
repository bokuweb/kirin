//! One wire fixture is used by Kirin and the pinned upstream SDK executor.
//! `harness = false` also lets this binary serve stdio or raw Streamable HTTP.
use kirin_core::{Error, ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpProtocol, McpRequestTimeout, McpTools};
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

#[derive(Clone, Copy)]
enum Transport {
    Stdio,
    HttpHeaders,
    HttpJsonBody,
    HttpSse,
}
impl Transport {
    const ALL: [Self; 4] = [
        Self::Stdio,
        Self::HttpHeaders,
        Self::HttpJsonBody,
        Self::HttpSse,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::HttpHeaders => "http-headers",
            Self::HttpJsonBody => "http-json-body",
            Self::HttpSse => "http-sse",
        }
    }
    fn awaits_body(self) -> bool {
        matches!(self, Self::HttpJsonBody | Self::HttpSse)
    }
}

#[derive(Deserialize)]
struct Scenario {
    name: String,
    tool: String,
    method: String,
    mode: String,
    timeout_ms: u64,
    expected_requests: usize,
    expected_cancellations: usize,
    expected_result: Value,
}

fn journal(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

// Both transports use the same raw JSON-RPC state machine. No MCP server SDK
// participates in the reference comparison.
struct Wire {
    method: String,
    path: PathBuf,
    held: bool,
}
impl Wire {
    fn accept(&mut self, message: &Value) -> Option<Value> {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .unwrap();
        writeln!(file, "{message}").unwrap();
        let id = message.get("id")?;
        let requested = message["method"].as_str().unwrap();
        if requested == self.method && !self.held {
            self.held = true;
            return None;
        }
        let response = match requested {
            "server/discover" => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"legacy fixture"}})
            }
            "initialize" => json!({"jsonrpc":"2.0","id":id,"result":{
                "protocolVersion":message["params"]["protocolVersion"],
                "serverInfo":{"name":"deadline-fixture","version":"1"},
                "capabilities":{"tools":{},"resources":{}}
            }}),
            "tools/list" => json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{
                "name":"wait","description":"wait","inputSchema":{"type":"object"}
            }]}}),
            "tools/call" => {
                json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"done"}]}})
            }
            "resources/list" => json!({"jsonrpc":"2.0","id":id,"result":{"resources":[]}}),
            "resources/templates/list" => {
                json!({"jsonrpc":"2.0","id":id,"result":{"resourceTemplates":[]}})
            }
            "resources/read" => json!({"jsonrpc":"2.0","id":id,"result":{"contents":[{
                "uri":message["params"]["uri"],"text":"done"
            }]}}),
            _ => panic!("unexpected request: {message}"),
        };
        Some(response)
    }
}

fn serve(method: &str, path: &Path) {
    let mut wire = Wire {
        method: method.into(),
        path: path.into(),
        held: false,
    };
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(response) = wire.accept(&message) else {
            continue;
        };
        writeln!(output, "{response}").unwrap();
        output.flush().unwrap();
    }
}

async fn http_server(
    method: &str,
    path: &Path,
    transport: Transport,
) -> (String, tokio::task::JoinHandle<()>) {
    use axum::{
        Json,
        body::{Body, Bytes},
        extract::State,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    use futures::StreamExt;
    async fn receive(
        State((wire, transport)): State<(Arc<Mutex<Wire>>, Transport)>,
        headers: HeaderMap,
        Json(message): Json<Value>,
    ) -> axum::response::Response {
        if !matches!(
            message["method"].as_str(),
            Some("initialize" | "server/discover")
        ) {
            assert_eq!(headers.get("mcp-session-id").unwrap(), "deadline-session");
        }
        let response = wire.lock().unwrap().accept(&message);
        if message.get("id").is_none() {
            return StatusCode::ACCEPTED.into_response();
        }
        let Some(response) = response else {
            if !transport.awaits_body() {
                return std::future::pending().await;
            }
            let body = Body::from_stream(
                futures::stream::once(async move {
                    let path = wire.lock().unwrap().path.clone();
                    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
                    writeln!(file, "{}", json!({"phase":"body-started"})).unwrap();
                    Ok::<_, std::convert::Infallible>(Bytes::from_static(
                        if matches!(transport, Transport::HttpSse) {
                            b": waiting\n\n"
                        } else {
                            b" "
                        },
                    ))
                })
                .chain(futures::stream::pending()),
            );
            return (
                [
                    (
                        "content-type",
                        if matches!(transport, Transport::HttpSse) {
                            "text/event-stream"
                        } else {
                            "application/json"
                        },
                    ),
                    ("mcp-session-id", "deadline-session"),
                ],
                body,
            )
                .into_response();
        };
        if matches!(transport, Transport::HttpSse) {
            return (
                [
                    ("content-type", "text/event-stream"),
                    ("mcp-session-id", "deadline-session"),
                ],
                format!("event: message\ndata: {response}\n\n"),
            )
                .into_response();
        }
        ([("mcp-session-id", "deadline-session")], Json(response)).into_response()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route(
            "/mcp",
            post(receive).delete(|| async { axum::http::StatusCode::OK }),
        )
        .with_state((
            Arc::new(Mutex::new(Wire {
                method: method.into(),
                path: path.into(),
                held: false,
            })),
            transport,
        ));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, task)
}

async fn wait_for(path: &Path, predicate: impl Fn(&[Value]) -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate(&journal(path)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("wire observation must arrive");
}

async fn check(scenario: &Scenario, transport: Transport) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wire.jsonl");
    let (connection, server) = if !matches!(transport, Transport::Stdio) {
        let (url, task) = http_server(&scenario.method, &path, transport).await;
        (
            Connection::Http {
                name: "alpha".into(),
                url,
                bearer_env: None,
                tools: BTreeMap::from([("wait".into(), ToolPolicy::ReadOnly { poll: false })]),
            },
            Some(task),
        )
    } else {
        (
            Connection::Stdio {
                name: "alpha".into(),
                command: std::env::current_exe().unwrap().to_str().unwrap().into(),
                args: vec![
                    "--wire-server".into(),
                    scenario.method.clone(),
                    path.to_str().unwrap().into(),
                ],
                env: BTreeMap::new(),
                tools: BTreeMap::from([("wait".into(), ToolPolicy::ReadOnly { poll: false })]),
            },
            None,
        )
    };
    let configuration = McpConfiguration::try_with_timeouts(
        vec![connection],
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::from([(
            "alpha".into(),
            McpRequestTimeout::try_new(scenario.timeout_ms).unwrap(),
        )]),
    )
    .unwrap();
    let configuration = configuration
        .try_with_protocols(BTreeMap::from([("alpha".into(), McpProtocol::Legacy)]))
        .unwrap();
    let hub = McpTools::connect_configuration(configuration)
        .await
        .unwrap();
    let arguments = if scenario.tool == "wait" {
        json!({})
    } else if scenario.tool == "read_mcp_resource" {
        json!({"server":"alpha","uri":"note://value"})
    } else {
        json!({"server":"alpha"})
    };
    let name = if scenario.tool == "wait" {
        "alpha__wait"
    } else {
        &scenario.tool
    };
    let call = ToolCall::try_call("call", name, arguments).unwrap();
    let cancel = CancellationToken::new();
    let stop = async {
        if scenario.mode == "cancel" {
            wait_for(&path, |events| {
                events.iter().any(|e| {
                    if transport.awaits_body() {
                        e["phase"] == "body-started"
                    } else {
                        e["method"] == scenario.method
                    }
                })
            })
            .await;
            cancel.cancel();
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(hub.execute(&call, cancel.clone()), stop)
    })
    .await
    .unwrap();
    assert!(match scenario.mode.as_str() {
        "cancel" => matches!(result, Err(Error::Cancelled)),
        "timeout" => matches!(result, Err(Error::Transient)),
        _ => panic!("unknown scenario mode"),
    });
    wait_for(&path, |events| {
        events
            .iter()
            .any(|e| e["method"] == "notifications/cancelled")
    })
    .await;
    let subsequent = tokio::time::timeout(
        Duration::from_secs(3),
        hub.execute(&call, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(!subsequent.is_error);
    let canonical = if scenario.tool == "wait" {
        assert!(subsequent.structured_content.is_none());
        json!({"content":subsequent.content})
    } else {
        assert!(subsequent.structured_content.is_none());
        subsequent.value.clone().unwrap()
    };
    assert_eq!(canonical, scenario.expected_result);
    hub.close().await;
    if let Some(task) = server {
        task.abort();
        task.await.unwrap_err();
    }
    let events = journal(&path);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["phase"] == "body-started")
            .count(),
        usize::from(transport.awaits_body())
    );
    let calls: Vec<_> = events
        .iter()
        .filter(|e| e["method"] == scenario.method)
        .collect();
    let cancellations: Vec<_> = events
        .iter()
        .filter(|e| e["method"] == "notifications/cancelled")
        .collect();
    assert_eq!(calls.len(), scenario.expected_requests, "{}", scenario.name);
    assert_eq!(cancellations.len(), scenario.expected_cancellations);
    assert_eq!(cancellations[0]["params"]["requestId"], calls[0]["id"]);
    assert_ne!(calls[0]["id"], calls[1]["id"]);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["method"] == "initialize")
            .count(),
        1,
        "timeout/cancel must not reconnect"
    );
    println!(
        "test shared_request_deadlines::{}::{} ... ok",
        transport.name(),
        scenario.name
    );
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--wire-server") {
        serve(&args[2], Path::new(&args[3]));
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            if args.get(1).is_some_and(|arg| arg == "--http-wire-server") {
                let transport = Transport::ALL
                    .into_iter()
                    .find(|mode| mode.name() == args[4])
                    .unwrap();
                assert!(!matches!(transport, Transport::Stdio));
                let (url, task) = http_server(&args[2], Path::new(&args[3]), transport).await;
                println!("{url}");
                std::io::stdout().flush().unwrap();
                task.await.unwrap();
                return;
            }
            let scenarios: Vec<Scenario> =
                serde_json::from_str(include_str!("fixtures/request_deadlines.json")).unwrap();
            println!("running {} tests", scenarios.len() * Transport::ALL.len());
            for transport in Transport::ALL {
                for scenario in &scenarios {
                    check(scenario, transport).await;
                }
            }
            println!(
                "test result: ok. {} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
                scenarios.len() * Transport::ALL.len()
            );
        });
}
