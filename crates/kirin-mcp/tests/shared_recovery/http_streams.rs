//! Raw SSE replay fixture. A resumed GET never accepts a second mutation.
use super::{Scenario, Wire, events, record, snapshot, wait_for};
use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures::{StreamExt, stream};
use kirin_core::{ToolCall, Toolbox};
use kirin_mcp::McpTools;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn reply(wire: &Wire, id: &Value, arguments: &Value) -> Value {
    let mut data = json!({"generation":1});
    if let Some(slot) = arguments.get("slot") {
        data["slot"] = slot.clone();
    }
    let mut result = json!({"content":[],"structuredContent":data});
    if wire.modern {
        result["resultType"] = json!("complete");
    }
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn sse(wire: &Wire, body: impl Into<Body>) -> Response {
    let mut response = Response::new(body.into());
    response
        .headers_mut()
        .insert("content-type", "text/event-stream".parse().unwrap());
    if !wire.modern {
        response
            .headers_mut()
            .insert("mcp-session-id", "generation-1".parse().unwrap());
    }
    response
}
fn prime(token: &str) -> String {
    format!("event: message\nid: {token}\nretry: 5\ndata:\n\n")
}
pub(super) fn stream_call(wire: &Wire, message: &Value) -> Response {
    let index = {
        let mut streams = wire.streams.lock().unwrap();
        streams.push(message.clone());
        streams.len()
    };
    record(
        &wire.directory,
        json!({"event":"mutation-accepted","generation":1}),
    );
    match wire.scenario.failure.as_str() {
        "complete" => sse(
            wire,
            format!(
                "id: stream-{index}-done\ndata: {}\n\n",
                reply(wire, &message["id"], &message["params"]["arguments"])
            ),
        ),
        "unprimed" => sse(wire, ": disconnected before an event ID\n\n"),
        _ => sse(wire, prime(&format!("stream-{index}-0"))),
    }
}
struct Held(PathBuf);
impl Drop for Held {
    fn drop(&mut self) {
        record(&self.0, json!({"event":"resume-closed"}));
    }
}
pub(super) async fn resume(State(wire): State<Wire>, headers: HeaderMap) -> Response {
    let Some(token) = headers.get("last-event-id") else {
        // The SDKs may also open an independent notification stream.
        record(&wire.directory, json!({"get":null}));
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    };
    let token = token.to_str().unwrap();
    assert_eq!(wire.scenario.outcome, "stream");
    if wire.modern {
        assert!(headers.get("mcp-session-id").is_none());
    } else {
        assert_eq!(headers.get("mcp-session-id").unwrap(), "generation-1");
    }
    record(&wire.directory, json!({"get":token}));
    let parts: Vec<_> = token.split('-').collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], "stream");
    let index: usize = parts[1].parse().unwrap();
    let step: usize = parts[2].parse().unwrap();
    let message = wire.streams.lock().unwrap()[index - 1].clone();
    match wire.scenario.failure.as_str() {
        "resume_twice" if step == 0 => return sse(&wire, prime(&format!("stream-{index}-1"))),
        "cancel" | "dispose" => {
            let held = Held(wire.directory.clone());
            let pending = stream::once(async move {
                let _held = held;
                futures::future::pending::<Result<Bytes, Infallible>>().await
            });
            return sse(
                &wire,
                Body::from_stream(
                    stream::once(async { Ok::<_, Infallible>(Bytes::from_static(b": held\n\n")) })
                        .chain(pending),
                ),
            );
        }
        "concurrent" => {
            // Neither response may complete until both independent cursors arrive.
            while events(&wire.directory)
                .iter()
                .filter(|e| e["get"].is_string())
                .count()
                < 2
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        _ => {}
    }
    sse(
        &wire,
        format!(
            "id: stream-{index}-done\ndata: {}\n\n",
            reply(&wire, &message["id"], &message["params"]["arguments"])
        ),
    )
}
async fn execute(
    hub: &McpTools,
    arguments: Value,
    cancel: CancellationToken,
) -> kirin_core::Result<Value> {
    hub.execute(
        &ToolCall::try_call("write", "server__write", arguments).unwrap(),
        cancel,
    )
    .await
    .map(|value| value.data())
}
pub(super) async fn check_stream(
    scenario: &Scenario,
    directory: &Path,
    hub: Arc<McpTools>,
) -> Option<Arc<McpTools>> {
    snapshot(&hub, 1).await;
    match scenario.failure.as_str() {
        "cancel" | "dispose" => {
            let cancel = CancellationToken::new();
            let pending = tokio::spawn({
                let hub = hub.clone();
                let cancel = cancel.clone();
                async move { execute(&hub, json!({}), cancel).await }
            });
            wait_for(|| events(directory).iter().any(|e| e["get"] == "stream-1-0")).await;
            if scenario.failure == "cancel" {
                cancel.cancel();
            } else {
                // Rust close consumes the hub; first abandon its borrowed request.
                pending.abort();
                assert!(pending.await.unwrap_err().is_cancelled());
                Arc::try_unwrap(hub)
                    .unwrap_or_else(|_| panic!("request retained hub"))
                    .close()
                    .await;
                wait_for(|| {
                    events(directory)
                        .iter()
                        .any(|e| e["event"] == "resume-closed")
                })
                .await;
                return None;
            }
            assert!(pending.await.unwrap().is_err());
            wait_for(|| {
                events(directory)
                    .iter()
                    .any(|e| e["event"] == "resume-closed")
            })
            .await;
        }
        "unprimed" => assert!(
            execute(&hub, json!({}), CancellationToken::new())
                .await
                .is_err()
        ),
        "concurrent" => {
            let (first, second) = tokio::join!(
                execute(&hub, json!({"slot":"first"}), CancellationToken::new()),
                execute(&hub, json!({"slot":"second"}), CancellationToken::new())
            );
            assert_eq!(first.unwrap(), json!({"generation":1,"slot":"first"}));
            assert_eq!(second.unwrap(), json!({"generation":1,"slot":"second"}));
        }
        _ => assert_eq!(
            execute(&hub, json!({}), CancellationToken::new())
                .await
                .unwrap(),
            json!({"generation":1})
        ),
    }
    if scenario.failure != "dispose" {
        snapshot(&hub, 1).await;
        let read = hub
            .execute(
                &ToolCall::try_call("read", "server__read", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(read.data(), json!({"generation":1}));
    }
    Some(hub)
}
pub(super) fn check_stream_trace(scenario: &Scenario, before: &[Value]) {
    let mut gets: Vec<_> = before.iter().filter_map(|e| e["get"].as_str()).collect();
    let expected: Vec<_> = if scenario.failure == "concurrent" {
        vec!["stream-1-0".to_string(), "stream-2-0".to_string()]
    } else {
        scenario
            .resume_steps
            .iter()
            .map(|step| format!("stream-1-{step}"))
            .collect()
    };
    if scenario.failure == "concurrent" {
        gets.sort();
    }
    assert_eq!(gets, expected);
    let writes: Vec<_> = before
        .iter()
        .filter(|e| {
            e["request"]["method"] == "tools/call" && e["request"]["params"]["name"] == "write"
        })
        .collect();
    assert_eq!(
        before
            .iter()
            .filter(|e| e["event"] == "mutation-accepted")
            .count(),
        if scenario.failure == "concurrent" {
            2
        } else {
            1
        }
    );
    let mut arguments: Vec<_> = writes
        .iter()
        .map(|e| e["request"]["params"]["arguments"].to_string())
        .collect();
    arguments.sort();
    assert_eq!(
        arguments,
        if scenario.failure == "concurrent" {
            vec![
                json!({"slot":"first"}).to_string(),
                json!({"slot":"second"}).to_string(),
            ]
        } else {
            vec!["{}".into()]
        }
    );
    assert!(writes.iter().all(|e| e["generation"] == 1));
}
