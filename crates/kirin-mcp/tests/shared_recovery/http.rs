//! Shared raw HTTP startup and request failure recovery, deliberately independent of the server SDK.
use super::{events, record, snapshot, wait_for};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use kirin_core::{ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{
    Connection, McpConfiguration, McpProtocol, McpRequestTimeout, McpStartup, McpTools,
    ReconnectPolicy,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
#[path = "http_streams.rs"]
mod streams;
use streams::{check_stream, check_stream_trace, resume, stream_call};
#[path = "http_notifications.rs"]
mod notifications;
#[path = "http_scopes.rs"]
mod scopes;
use scopes::HttpScopes;

#[derive(Clone, Deserialize)]
struct Scenario {
    name: String,
    failure: String,
    enabled: bool,
    rejected_generations: Vec<usize>,
    outcome: String,
    expected_initializations: usize,
    #[serde(default)]
    resume_steps: Vec<usize>,
    #[serde(default)]
    cursorless_steps: usize,
    #[serde(default)]
    get_tokens: Vec<Option<String>>,
    #[serde(default)]
    terminal_settlement: TerminalSettlement,
}
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TerminalSettlement {
    #[default]
    Cancel,
    Deadline,
    Dispose,
}
impl Scenario {
    fn disposes(&self) -> bool {
        self.failure.ends_with("dispose")
            || matches!(self.terminal_settlement, TerminalSettlement::Dispose)
    }
    fn stream_calls(&self) -> usize {
        match self.failure.as_str() {
            "shared_retry_update" => 3,
            "concurrent" | "shared_retry" | "shared_retry_zero" => 2,
            _ => 1,
        }
    }
}
fn scenarios() -> Vec<Scenario> {
    let mut scenarios: Vec<Scenario> =
        serde_json::from_str(include_str!("../fixtures/http_recovery.json")).unwrap();
    scenarios.extend(
        serde_json::from_str::<Vec<Scenario>>(include_str!("../fixtures/http_calls.json")).unwrap(),
    );
    scenarios.extend(
        serde_json::from_str::<Vec<Scenario>>(include_str!("../fixtures/http_streams.json"))
            .unwrap(),
    );
    scenarios.extend(
        serde_json::from_str::<Vec<Scenario>>(include_str!("../fixtures/http_notifications.json"))
            .unwrap(),
    );
    scenarios
}
pub fn count() -> usize {
    scenarios()
        .iter()
        .map(|s| if s.outcome == "notification" { 2 } else { 4 })
        .sum()
}
#[derive(Clone)]
struct Wire {
    scenario: Scenario,
    directory: PathBuf,
    modern: bool,
    sse: bool,
    generation: Arc<Mutex<usize>>,
    streams: Arc<Mutex<Vec<Value>>>,
}
async fn receive(
    State(wire): State<Wire>,
    headers: HeaderMap,
    Json(message): Json<Value>,
) -> Response {
    let method = message["method"].as_str().unwrap();
    let generation = {
        let mut generation = wire.generation.lock().unwrap();
        if method == "initialize" || (wire.modern && method == "server/discover") {
            *generation = events(&wire.directory)
                .iter()
                .filter(|event| event["request"]["method"] == "tools/list")
                .count()
                + 1;
        }
        // A legacy auto probe precedes the new initialize handshake and must
        // not be attributed to the previous session's completed generation.
        if !wire.modern && method == "server/discover" {
            0
        } else {
            *generation
        }
    };
    record(
        &wire.directory,
        json!({"generation":generation,"request":message}),
    );
    let Some(id) = message.get("id") else {
        return StatusCode::ACCEPTED.into_response();
    };
    if wire.modern {
        let meta = &message["params"]["_meta"];
        assert_eq!(
            meta["io.modelcontextprotocol/protocolVersion"],
            "2026-07-28"
        );
        assert!(meta["io.modelcontextprotocol/clientInfo"].is_object());
        assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
    } else if !matches!(method, "initialize" | "server/discover") {
        assert_eq!(
            headers.get("mcp-session-id").unwrap(),
            format!("generation-{generation}").as_str()
        );
    }
    if method == "tools/list" {
        record(
            &wire.directory,
            json!({"event":"catalog-held","generation":generation}),
        );
        while !wire
            .directory
            .join(format!("release-{generation}"))
            .exists()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if wire.scenario.rejected_generations.contains(&generation) {
            let response = match wire.scenario.failure.as_str() {
                "http" => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                "rpc" => {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"catalog unavailable"}})
                }
                "malformed" => json!({"jsonrpc":"2.0","id":id,"result":{"tools":"invalid"}}),
                kind => panic!("unexpected fault: {kind}"),
            };
            return encode(&wire, generation, response);
        }
    }
    let mut result = match method {
        "server/discover" if wire.modern => json!({
            "resultType":"complete", "supportedVersions":["2026-07-28"],
            "capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private",
            "instructions":format!("guidance-{generation}"),
            "_meta":{"io.modelcontextprotocol/serverInfo":{"name":"http-recovery-fixture","version":"1"}}
        }),
        "server/discover" => {
            return encode(
                &wire,
                generation,
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"legacy fixture"}}),
            );
        }
        "initialize" if !wire.modern => json!({
            "protocolVersion":message["params"]["protocolVersion"],
            "serverInfo":{"name":"http-recovery-fixture","version":"1"},
            "capabilities":{"tools":{}},"instructions":format!("guidance-{generation}")
        }),
        "tools/list" => json!({"tools":(["read","write"].map(|name|json!({
            "name":name,"description":format!("generation-{generation}"),"inputSchema":{"type":"object"}
        })))}),
        "tools/call" => {
            if message["params"]["name"] == "write" {
                if wire.scenario.outcome == "stream" {
                    return stream_call(&wire, &message);
                }
                assert_eq!(wire.scenario.outcome, "request_failed");
                assert_eq!(message["params"]["arguments"], json!({}));
                record(
                    &wire.directory,
                    json!({"event":"mutation-accepted","generation":generation}),
                );
                return match wire.scenario.failure.as_str() {
                    "http" => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    kind if kind.starts_with("not_found_") => {
                        let (content_type, body) = match kind {
                            "not_found_empty" => ("text/plain", String::new()),
                            "not_found_text" => ("text/plain", "missing session".into()),
                            "not_found_invalid_json" => ("application/json", "{".into()),
                            "not_found_json_error" => (
                                "application/json",
                                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"missing session"}}).to_string(),
                            ),
                            "not_found_json_result" => (
                                "application/json",
                                json!({"jsonrpc":"2.0","id":id,"result":{"content":[]}}).to_string(),
                            ),
                            "not_found_sse" => (
                                "text/event-stream",
                                format!("data: {}\n\n", json!({"jsonrpc":"2.0","id":id,"result":{"content":[]}})),
                            ),
                            _ => panic!("unexpected 404 fixture: {kind}"),
                        };
                        (
                            StatusCode::NOT_FOUND,
                            [("content-type", content_type)],
                            body,
                        )
                            .into_response()
                    }
                    "malformed_body" => {
                        ([("content-type", "application/json")], "{").into_response()
                    }
                    "rpc" => encode(
                        &wire,
                        generation,
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"accepted but reply unavailable"}}),
                    ),
                    kind => panic!("unexpected call failure: {kind}"),
                };
            }
            assert_eq!(message["params"]["name"], "read");
            assert_eq!(message["params"]["arguments"], json!({}));
            json!({"content":[],"structuredContent":{"generation":generation}})
        }
        method => panic!("unexpected request: {method}"),
    };
    if method == "initialize" && wire.scenario.outcome == "notification" {
        result["capabilities"]["tools"]["listChanged"] = json!(true);
    }
    if wire.modern {
        result["resultType"] = json!("complete");
        if method == "tools/list" {
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
        }
    }
    encode(
        &wire,
        generation,
        json!({"jsonrpc":"2.0","id":id,"result":result}),
    )
}
fn encode(wire: &Wire, generation: usize, response: Value) -> Response {
    let mut response = if wire.sse {
        (
            [("content-type", "text/event-stream")],
            format!("event: message\ndata: {response}\n\n"),
        )
            .into_response()
    } else {
        Json(response).into_response()
    };
    if !wire.modern {
        response.headers_mut().insert(
            "mcp-session-id",
            format!("generation-{generation}").parse().unwrap(),
        );
    }
    response
}
async fn start(
    scenario: Scenario,
    directory: &Path,
    modern: bool,
    sse: bool,
    address: &str,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind(address).await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let wire = Wire {
        scenario,
        directory: directory.into(),
        modern,
        sse,
        generation: Arc::default(),
        streams: Arc::default(),
    };
    let app = axum::Router::new()
        .route(
            "/mcp",
            post(receive)
                .get(resume)
                .delete(|| async { StatusCode::NO_CONTENT }),
        )
        .with_state(wire);
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, task)
}
pub async fn serve(args: &[String]) {
    let scenario = scenarios().into_iter().find(|s| s.name == args[0]).unwrap();
    let (url, task) = start(
        scenario,
        Path::new(&args[1]),
        args[2] == "modern",
        args[3] == "sse",
        &args[4],
    )
    .await;
    std::fs::write(Path::new(&args[1]).join("url"), url).unwrap();
    task.await.unwrap();
}
pub async fn check_all() {
    check_scenarios(scenarios().into_iter()).await;
}
pub async fn check_notifications() {
    check_scenarios(
        scenarios()
            .into_iter()
            .filter(|s| s.outcome == "notification"),
    )
    .await;
}
async fn check_scenarios(scenarios: impl Iterator<Item = Scenario>) {
    for scenario in scenarios {
        for modern in [false, true] {
            if modern && scenario.outcome == "notification" {
                continue;
            }
            for sse in [false, true] {
                check(&scenario, modern, sse).await;
            }
        }
    }
}
pub async fn check_sse_fields() {
    check_scenarios(
        scenarios()
            .into_iter()
            .filter(|s| s.failure.contains("_fields_") || s.name == "notification_fields"),
    )
    .await;
}
pub async fn check_content_types() {
    check_scenarios(
        scenarios()
            .into_iter()
            .filter(|s| s.name.contains("_content_")),
    )
    .await;
}
pub async fn check_not_found() {
    check_scenarios(
        scenarios()
            .into_iter()
            .filter(|s| s.failure.starts_with("not_found_")),
    )
    .await;
}
pub async fn check_terminal() {
    check_scenarios(scenarios().into_iter().filter(|s| {
        matches!(
            s.failure.as_str(),
            "get_405" | "get_503_exhausted" | "get_content_invalid"
        )
    }))
    .await;
}
async fn check(scenario: &Scenario, modern: bool, sse: bool) {
    let directory = tempfile::tempdir().unwrap();
    let (url, task) = start(
        scenario.clone(),
        directory.path(),
        modern,
        sse,
        "127.0.0.1:0",
    )
    .await;
    let config = McpConfiguration::try_with_timeouts(
        vec![Connection::Http {
            name: "server".into(),
            url,
            bearer_env: None,
            tools: BTreeMap::from([
                ("read".into(), ToolPolicy::ReadOnly { poll: false }),
                ("write".into(), ToolPolicy::ReadOnly { poll: false }),
            ]),
        }],
        BTreeMap::from([(
            "server".into(),
            ReconnectPolicy::try_new(scenario.enabled, 10, 30_000, 2).unwrap(),
        )]),
        BTreeMap::from([("server".into(), McpStartup::Background)]),
        BTreeMap::from([("server".into(), McpRequestTimeout::try_new(3_000).unwrap())]),
    )
    .unwrap()
    .try_with_protocols(BTreeMap::from([(
        "server".into(),
        if modern {
            McpProtocol::Auto
        } else {
            McpProtocol::Legacy
        },
    )]))
    .unwrap();
    let hub = Arc::new(McpTools::connect_configuration(config).await.unwrap());
    let scoped = HttpScopes::try_new(hub.clone()).unwrap();
    for generation in 1..=scenario.expected_initializations {
        wait_for(|| {
            events(directory.path())
                .iter()
                .any(|event| event["event"] == "catalog-held" && event["generation"] == generation)
        })
        .await;
        assert!(hub.catalog().await.unwrap().is_empty());
        assert_eq!(hub.instructions().unwrap(), "");
        scoped.check(None).await;
        if scenario.outcome == "disposed" && generation > 1 {
            break;
        }
        std::fs::write(directory.path().join(format!("release-{generation}")), b"").unwrap();
    }
    let hub = if scenario.outcome == "stream" {
        wait_for(|| hub.instructions().unwrap().contains("guidance-1")).await;
        check_stream(scenario, directory.path(), hub, &scoped).await
    } else if scenario.outcome == "notification" {
        notifications::check(scenario, directory.path(), &hub, &scoped).await;
        Some(hub)
    } else if matches!(scenario.outcome.as_str(), "recovered" | "request_failed") {
        let generation = scenario.expected_initializations;
        wait_for(|| {
            hub.instructions()
                .unwrap()
                .contains(&format!("guidance-{generation}"))
        })
        .await;
        snapshot(&hub, generation).await;
        scoped.check(Some(generation)).await;
        if scenario.outcome == "request_failed" {
            assert!(
                hub.execute(
                    &ToolCall::try_call("uncertain", "server__write", json!({})).unwrap(),
                    CancellationToken::new(),
                )
                .await
                .is_err()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
            snapshot(&hub, generation).await;
            scoped.check(Some(generation)).await;
        }
        let value = hub
            .execute(
                &ToolCall::try_call("fresh", "server__read", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(value.data(), json!({"generation":generation}));
        Some(hub)
    } else {
        if scenario.outcome != "disposed" {
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(hub.catalog().await.unwrap().is_empty());
            assert_eq!(hub.instructions().unwrap(), "");
            scoped.check(None).await;
        }
        Some(hub)
    };
    scoped.close().await;
    if let Some(hub) = hub {
        Arc::try_unwrap(hub)
            .unwrap_or_else(|_| panic!("request retained hub"))
            .close()
            .await;
    }
    let before = events(directory.path());
    tokio::time::sleep(Duration::from_millis(
        if scenario.failure.starts_with("retry_") {
            1_100
        } else {
            100
        },
    ))
    .await;
    assert_eq!(
        events(directory.path()),
        before,
        "closed HTTP supervisor must remain quiescent"
    );
    let handshake = if modern {
        "server/discover"
    } else {
        "initialize"
    };
    assert_eq!(
        before
            .iter()
            .filter(|e| e["request"]["method"] == handshake)
            .count(),
        scenario.expected_initializations
    );
    if modern {
        assert!(
            !before
                .iter()
                .any(|e| e["request"]["method"] == "initialize")
        );
    }
    for generation in 1..=scenario.expected_initializations {
        let requests: Vec<_> = before
            .iter()
            .filter(|e| e["generation"] == generation && e["request"].get("id").is_some())
            .map(|e| &e["request"])
            .collect();
        let mut expected = vec![handshake, "tools/list"];
        if scenario.outcome == "notification" {
            if matches!(scenario.failure.as_str(), "cursor_reset" | "retry_reset")
                || scenario.failure.starts_with("response_")
            {
                expected.push("tools/list");
            }
            expected.push("tools/call");
        }
        if scenario.outcome == "stream" {
            expected.extend(std::iter::repeat_n("tools/call", scenario.stream_calls()));
            if !scenario.disposes() {
                expected.push("tools/call");
            }
        } else if scenario.outcome == "request_failed" {
            expected.push("tools/call");
        }
        if matches!(scenario.outcome.as_str(), "recovered" | "request_failed")
            && generation == scenario.expected_initializations
        {
            expected.push("tools/call");
        }
        assert_eq!(
            requests
                .iter()
                .map(|r| r["method"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            requests
                .iter()
                .map(|r| r["id"].to_string())
                .collect::<BTreeSet<_>>()
                .len(),
            requests.len()
        );
    }
    if scenario.outcome == "request_failed" {
        assert_eq!(
            before
                .iter()
                .filter(|e| e["event"] == "mutation-accepted")
                .count(),
            1
        );
        let calls: Vec<_> = before
            .iter()
            .filter(|e| e["request"]["method"] == "tools/call")
            .map(|e| {
                (
                    e["generation"].clone(),
                    e["request"]["params"]["name"].clone(),
                    e["request"]["params"]["arguments"].clone(),
                )
            })
            .collect();
        assert_eq!(
            calls,
            vec![
                (json!(1), json!("write"), json!({})),
                (json!(1), json!("read"), json!({}))
            ]
        );
    }
    if scenario.outcome == "stream" {
        check_stream_trace(scenario, &before);
    }
    task.abort();
    let _ = task.await;
    println!(
        "test shared_http_recovery::{}::{modern}::{sse} ... ok",
        scenario.name
    );
}
