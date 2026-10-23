//! Same raw HTTP negotiation cases for Kirin and the pinned reference supervisor/SDK.
use super::{events, record};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use kirin_core::{ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpTools, ReconnectPolicy};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Deserialize)]
struct Scenario {
    name: String,
    success: bool,
    modern: bool,
    discoveries: usize,
}
fn cases() -> Vec<Scenario> {
    serde_json::from_str(include_str!("../fixtures/http_negotiation.json")).unwrap()
}
pub fn count() -> usize {
    cases().len() * 2
}
#[derive(Clone)]
struct Wire {
    scenario: Scenario,
    directory: PathBuf,
    sse: bool,
    discoveries: Arc<AtomicUsize>,
}
fn rpc_response(wire: &Wire, body: Value) -> Response {
    if wire.sse {
        (
            [("content-type", "text/event-stream")],
            format!("event: message\ndata: {body}\n\n"),
        )
            .into_response()
    } else {
        Json(body).into_response()
    }
}
async fn receive(
    State(wire): State<Wire>,
    headers: HeaderMap,
    Json(message): Json<Value>,
) -> Response {
    record(&wire.directory, json!({"request":message}));
    let Some(id) = message.get("id") else {
        return StatusCode::ACCEPTED.into_response();
    };
    let method = message["method"].as_str().unwrap();
    if method == "server/discover" || wire.scenario.modern {
        let meta = &message["params"]["_meta"];
        assert_eq!(
            meta["io.modelcontextprotocol/protocolVersion"],
            "2026-07-28"
        );
        assert!(meta["io.modelcontextprotocol/clientInfo"].is_object());
        assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
    } else if method != "initialize" {
        assert_eq!(
            headers.get("mcp-session-id").unwrap(),
            "negotiation-session"
        );
    }
    let mut status = StatusCode::OK;
    let mut result = match method {
        "server/discover" => {
            let attempt = wire.discoveries.fetch_add(1, Ordering::SeqCst);
            let code = match wire.scenario.name.as_str() {
                "legacy_error" => Some(-32601),
                "capability_error" => Some(-32021),
                "header_mismatch" => {
                    status = StatusCode::BAD_REQUEST;
                    Some(-32020)
                }
                "unsupported_legacy" | "reject_modern" | "repeated_corrective" => Some(-32022),
                "corrective" if attempt == 0 => Some(-32022),
                "http_400" => return StatusCode::BAD_REQUEST.into_response(),
                "http_401" => return StatusCode::UNAUTHORIZED.into_response(),
                "http_403" => return StatusCode::FORBIDDEN.into_response(),
                "http_503" => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                "invalid_json" => {
                    return ([("content-type", "application/json")], "{").into_response();
                }
                _ => None,
            };
            if let Some(code) = code {
                let supported = match wire.scenario.name.as_str() {
                    "unsupported_legacy" => "2025-11-25",
                    "reject_modern" => "2099-01-01",
                    _ => "2026-07-28",
                };
                // HTTP middleware may reject before decoding the request ID.
                let id = if status == StatusCode::BAD_REQUEST {
                    json!("server-error")
                } else {
                    id.clone()
                };
                let body = json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":"negotiation","data":{"supported":[supported]}}});
                return if status == StatusCode::OK {
                    rpc_response(&wire, body)
                } else {
                    (status, Json(body)).into_response()
                };
            }
            if wire.scenario.name == "malformed" {
                json!({"supportedVersions":"invalid"})
            } else {
                json!({"resultType":"complete","supportedVersions":[if wire.scenario.name == "no_overlap" {"2025-11-25"} else {"2026-07-28"}],"capabilities":{"tools":{}},"instructions":"negotiated guidance","ttlMs":0,"cacheScope":"private"})
            }
        }
        "initialize" => {
            assert!(wire.scenario.success && !wire.scenario.modern);
            json!({"protocolVersion":message["params"]["protocolVersion"],"serverInfo":{"name":"http-negotiation-fixture","version":"1"},"capabilities":{"tools":{}},"instructions":"negotiated guidance"})
        }
        "tools/list" => {
            json!({"tools":[{"name":"read","description":"negotiated tool","inputSchema":{"type":"object"}}]})
        }
        "tools/call" => {
            assert_eq!(message["params"]["name"], "read");
            assert_eq!(message["params"]["arguments"], json!({}));
            json!({"content":[],"structuredContent":{"negotiated":true}})
        }
        method => panic!("unexpected request: {method}"),
    };
    if wire.scenario.modern && method != "server/discover" {
        result["resultType"] = json!("complete");
        if method == "tools/list" {
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
        }
    }
    let body = json!({"jsonrpc":"2.0","id":id,"result":result});
    let mut response = rpc_response(&wire, body);
    if method == "initialize" {
        response
            .headers_mut()
            .insert("mcp-session-id", "negotiation-session".parse().unwrap());
    }
    response
}
async fn start(
    scenario: Scenario,
    directory: &Path,
    sse: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route(
            "/mcp",
            post(receive)
                .get(|| async { StatusCode::METHOD_NOT_ALLOWED })
                .delete(|| async { StatusCode::NO_CONTENT }),
        )
        .with_state(Wire {
            scenario,
            directory: directory.into(),
            sse,
            discoveries: Arc::default(),
        });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, task)
}
pub async fn serve(args: &[String]) {
    let scenario = cases().into_iter().find(|s| s.name == args[0]).unwrap();
    let (url, task) = start(scenario, Path::new(&args[1]), args[2] == "sse").await;
    std::fs::write(Path::new(&args[1]).join("url"), url).unwrap();
    task.await.unwrap();
}
pub async fn check_all() {
    for scenario in cases() {
        for sse in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let (url, task) = start(scenario.clone(), directory.path(), sse).await;
            let connection = Connection::Http {
                name: "server".into(),
                url,
                bearer_env: None,
                tools: BTreeMap::from([("read".into(), ToolPolicy::ReadOnly { poll: false })]),
            };
            let config = McpConfiguration::try_new(
                vec![connection],
                BTreeMap::from([(
                    "server".into(),
                    ReconnectPolicy::try_new(false, 10, 30000, 2).unwrap(),
                )]),
            )
            .unwrap();
            let result = McpTools::connect_configuration(config).await;
            assert_eq!(
                result.is_ok(),
                scenario.success,
                "{} sse={sse}",
                scenario.name
            );
            if let Ok(hub) = result {
                assert!(hub.instructions().unwrap().contains("negotiated guidance"));
                let value = hub
                    .execute(
                        &ToolCall::try_call("read", "server__read", json!({})).unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(value.data(), json!({"negotiated":true}));
                hub.close().await;
            }
            let before = events(directory.path());
            let requests: Vec<_> = before
                .iter()
                .filter_map(|e| e.get("request"))
                .filter(|r| r.get("id").is_some())
                .collect();
            let mut expected = vec!["server/discover"; scenario.discoveries];
            if scenario.success {
                if !scenario.modern {
                    expected.push("initialize");
                }
                expected.extend(["tools/list", "tools/call"]);
            }
            assert_eq!(
                requests
                    .iter()
                    .map(|r| r["method"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                expected,
                "{} sse={sse}",
                scenario.name
            );
            assert_eq!(
                requests
                    .iter()
                    .map(|r| r["id"].to_string())
                    .collect::<BTreeSet<_>>()
                    .len(),
                requests.len(),
                "probe IDs must never overlap session IDs"
            );
            task.abort();
            let _ = task.await;
            println!(
                "test shared_http_negotiation::{}::{} ... ok",
                scenario.name,
                if sse { "sse" } else { "json" }
            );
        }
    }
}
