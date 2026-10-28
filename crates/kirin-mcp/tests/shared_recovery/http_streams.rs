//! Raw SSE replay fixture. A resumed GET never accepts a second mutation.
use super::{HttpScopes, Scenario, TerminalSettlement, Wire, events, record, snapshot, wait_for};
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
// Both runners use these exact headers and body bytes. GET parsing in the
// pinned SDK depends on status/body, not Content-Type (unlike POST parsing).
pub(super) fn content_type(wire: &Wire, mut response: Response) -> Response {
    use axum::http::{HeaderValue, header::CONTENT_TYPE};
    let Some((_, kind)) = wire.scenario.name.rsplit_once("_content_") else {
        return response;
    };
    let value = match kind {
        "missing" => None,
        "plain" => Some(HeaderValue::from_static("text/plain")),
        "octet" => Some(HeaderValue::from_static("application/octet-stream")),
        "json" => Some(HeaderValue::from_static("application/json; charset=utf-8")),
        "mixed" => Some(HeaderValue::from_static("Text/Event-Stream; Charset=UTF-8")),
        "opaque" => Some(HeaderValue::from_bytes(b"application/\xff").unwrap()),
        _ => return response,
    };
    response.headers_mut().remove(CONTENT_TYPE);
    if let Some(value) = value {
        response.headers_mut().insert(CONTENT_TYPE, value);
    }
    response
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
    if wire.scenario.failure.starts_with("post_fields_") {
        let data = reply(wire, &message["id"], &message["params"]["arguments"]);
        let body = match wire.scenario.failure.as_str() {
            "post_fields_repeated" => format!(
                "id: obsolete\nid: stream-{index}-done\nevent: ignored\nevent: message\nretry: 1000\nretry: 5\ndata: {data}\n\n"
            ),
            "post_fields_unknown" => {
                format!("extension: ignored\nunknown\n: comment\ndata: {data}\n\n")
            }
            "post_fields_bare" => {
                format!("event: ignored\nevent\nid: obsolete\nid\ndata\ndata: {data}\n\n")
            }
            "post_fields_retry" => format!(
                "id: stream-{index}-0\nretry: 5\nretry: nope\nretry: +1000\nretry: 1000 \ndata:\n\n"
            ),
            "post_fields_cursor" => {
                format!("id: obsolete\nid: stream-{index}-0\nretry: 5\ndata:\n\n")
            }
            "post_fields_retry_eof" => {
                format!("id: stream-{index}-0\ndata:\n\nretry: 1000\nretry: 5\n")
            }
            "post_fields_encoding" => {
                let mut bytes = "\u{feff}: あ💡\n".as_bytes().to_vec();
                bytes.extend_from_slice(b"extension: \xff\n");
                bytes.extend_from_slice(format!("data: {data}\n\n").as_bytes());
                return sse(wire, bytes);
            }
            other => panic!("unexpected POST field fixture {other}"),
        };
        return sse(wire, body);
    }
    if wire.scenario.failure.starts_with("shared_retry") {
        return if index < wire.scenario.stream_calls() {
            let retry = match (wire.scenario.failure.as_str(), index) {
                ("shared_retry_zero", _) => 0,
                ("shared_retry_update", 1) => 1_000,
                _ => 5,
            };
            sse(
                wire,
                format!(
                    "retry: {retry}\ndata: {}\n\n",
                    reply(wire, &message["id"], &message["params"]["arguments"])
                ),
            )
        } else {
            // The next response has no retry directive of its own.
            sse(wire, format!("id: stream-{index}-0\ndata:\n\n"))
        };
    }
    let mut response = match wire.scenario.failure.as_str() {
        "error" => sse(
            wire,
            format!(
                "id: stream-{index}-done\ndata: {}\n\n",
                json!({"jsonrpc":"2.0","id":message["id"],"error":{"code":-32603,"message":"failed"}})
            ),
        ),
        "retry_cancel" | "retry_dispose" => sse(
            wire,
            prime(&format!("stream-{index}-0")).replace("retry: 5", "retry: 1000"),
        ),
        "complete" => sse(
            wire,
            format!(
                "id: stream-{index}-done\ndata: {}\n\n",
                reply(wire, &message["id"], &message["params"]["arguments"])
            ),
        ),
        "unprimed" => sse(wire, ": disconnected before an event ID\n\n"),
        _ => sse(wire, prime(&format!("stream-{index}-0"))),
    };
    if wire.scenario.failure == "session_fallback" {
        response.headers_mut().remove("mcp-session-id");
    }
    response
}
struct Held(PathBuf);
impl Drop for Held {
    fn drop(&mut self) {
        record(&self.0, json!({"event":"resume-closed"}));
    }
}
pub(super) async fn resume(State(wire): State<Wire>, headers: HeaderMap) -> Response {
    if wire.scenario.outcome == "notification" {
        return super::notifications::resume(wire, headers).await;
    }
    let Some(token) = headers.get("last-event-id") else {
        // Distinguish resumed cursorless traffic from the independent startup
        // notification stream. The first cursor-bearing GET must precede it.
        if wire.scenario.cursorless_steps > 0
            && events(&wire.directory).iter().any(|e| e["get"].is_string())
        {
            if wire.modern {
                assert!(headers.get("mcp-session-id").is_none());
            } else {
                assert_eq!(headers.get("mcp-session-id").unwrap(), "generation-1");
            }
            record(
                &wire.directory,
                json!({"get":null,"event":"cursorless-resume"}),
            );
            if wire.scenario.failure == "get_content_invalid" {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            let message = wire.streams.lock().unwrap()[0].clone();
            return sse(
                &wire,
                format!(
                    "data: {}\n\n",
                    reply(&wire, &message["id"], &message["params"]["arguments"])
                ),
            );
        }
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
    let attempts = events(&wire.directory)
        .iter()
        .filter(|e| e["get"] == token)
        .count();
    if wire.scenario.failure == "get_fields_cursor" && step == 0 {
        return sse(
            &wire,
            format!("id: obsolete\nid: stream-{index}-1\ndata:\n\n"),
        );
    }
    if wire.scenario.failure.starts_with("get_fields_")
        && wire.scenario.failure != "get_fields_cursor"
    {
        let data = reply(&wire, &message["id"], &message["params"]["arguments"]);
        let body = match wire.scenario.failure.as_str() {
            "get_fields_repeated" => format!(
                "id: obsolete\nid: stream-{index}-done\nevent: ignored\nevent: message\nretry: 1000\nretry: 5\ndata: {data}\n\n"
            ),
            "get_fields_unknown" => {
                format!("extension: ignored\nunknown\n: comment\nevent: message\ndata: {data}\n\n")
            }
            "get_fields_retry" => {
                format!("retry: 5\nretry: nope\nretry: +1000\nretry: 1000 \ndata: {data}\n\n")
            }
            "get_fields_bare" => {
                format!("event: ignored\nevent\nid: obsolete\nid\ndata\ndata: {data}\n\n")
            }
            "get_fields_retry_eof" => "retry: 1000\nretry: 5\n".into(),
            other => panic!("unexpected field fixture {other}"),
        };
        return sse(&wire, body);
    }
    match wire.scenario.failure.as_str() {
        "get_cursorless" | "get_cursorless_notification" => {
            if attempts > 1 {
                // A repeated old cursor cannot accidentally produce success.
                return StatusCode::CONFLICT.into_response();
            }
            return sse(
                &wire,
                if wire.scenario.failure == "get_cursorless" {
                    ": no event IDs in this stream\n\n".to_string()
                } else {
                    format!(
                        "data: {}\n\n",
                        json!({"jsonrpc":"2.0","method":"notifications/message","params":{"level":"info","data":"still working"}})
                    )
                },
            );
        }
        "get_ignored_cursor" if step == 0 => {
            return sse(
                &wire,
                format!("event: ignored\nid: stream-{index}-1\ndata: not JSON\n\n"),
            );
        }
        "get_405" => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
        "retry_cancel" | "retry_dispose" | "get_503_exhausted" => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        "get_503_once" if attempts == 1 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        "get_404_once" if attempts == 1 => return StatusCode::NOT_FOUND.into_response(),
        "get_401_once" if attempts == 1 => return StatusCode::UNAUTHORIZED.into_response(),
        "get_content_invalid" => return "not an SSE response".into_response(),
        _ => {}
    }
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
    content_type(
        &wire,
        sse(
            &wire,
            format!(
                "id: stream-{index}-done\ndata: {}\n\n",
                reply(&wire, &message["id"], &message["params"]["arguments"])
            ),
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
    scoped: &HttpScopes,
) -> Option<Arc<McpTools>> {
    snapshot(&hub, 1).await;
    scoped.check(Some(1)).await;
    match scenario.failure.as_str() {
        failure if failure.starts_with("shared_retry") => {
            for _ in 0..scenario.stream_calls() {
                let result = tokio::time::timeout(
                    Duration::from_millis(750),
                    execute(&hub, json!({}), CancellationToken::new()),
                )
                .await
                .expect("SSE retry preference was not shared across responses");
                assert_eq!(result.unwrap(), json!({"generation":1}));
            }
        }
        failure if failure.starts_with("get_") || failure.starts_with("post_fields_") => {
            // The server supplies retry: 5. Observe bounded resumption before
            // the 3-second request deadline can settle the RPC.
            let cancel = CancellationToken::new();
            let pending = tokio::spawn({
                let hub = hub.clone();
                let cancel = cancel.clone();
                async move { execute(&hub, json!({}), cancel).await }
            });
            if matches!(
                failure,
                "get_405" | "get_503_exhausted" | "get_content_invalid"
            ) {
                tokio::time::timeout(
                    Duration::from_millis(750),
                    wait_for(|| {
                        events(directory)
                            .iter()
                            .filter(|e| e["get"].is_string())
                            .count()
                            >= scenario.resume_steps.len()
                    }),
                )
                .await
                .unwrap_or_else(|error| {
                    panic!(
                        "SSE retry ignored the server interval in {}: {error}; events: {:?}",
                        scenario.name,
                        events(directory)
                    )
                });
                tokio::time::sleep(Duration::from_millis(150)).await;
                assert_eq!(
                    events(directory)
                        .iter()
                        .filter(|e| e["get"].is_string())
                        .count(),
                    scenario.resume_steps.len()
                );
                assert!(
                    !pending.is_finished(),
                    "terminal GET settled the call before cancellation or its deadline"
                );
                match scenario.terminal_settlement {
                    TerminalSettlement::Cancel => cancel.cancel(),
                    TerminalSettlement::Deadline => {}
                    TerminalSettlement::Dispose => {
                        pending.abort();
                        assert!(pending.await.unwrap_err().is_cancelled());
                        scoped.close().await;
                        tokio::time::timeout(
                            Duration::from_millis(750),
                            Arc::try_unwrap(hub)
                                .unwrap_or_else(|_| panic!("request retained hub"))
                                .close(),
                        )
                        .await
                        .expect("terminal response prevented transport disposal");
                        return None;
                    }
                }
                assert!(
                    tokio::time::timeout(Duration::from_secs(4), pending)
                        .await
                        .expect("terminal response ignored cancellation or deadline")
                        .unwrap()
                        .is_err()
                );
            } else {
                let result = tokio::time::timeout(Duration::from_millis(750), pending)
                    .await
                    .expect("SSE retry ignored the server interval")
                    .unwrap();
                assert_eq!(result.unwrap(), json!({"generation":1}));
            }
        }
        "cancel" | "dispose" | "retry_cancel" | "retry_dispose" => {
            let retrying = scenario.failure.starts_with("retry_");
            let cancel = CancellationToken::new();
            let pending = tokio::spawn({
                let hub = hub.clone();
                let cancel = cancel.clone();
                async move { execute(&hub, json!({}), cancel).await }
            });
            wait_for(|| events(directory).iter().any(|e| e["get"] == "stream-1-0")).await;
            scoped.check(Some(1)).await;
            if scenario.failure.ends_with("cancel") {
                cancel.cancel();
            } else {
                // Rust close consumes the hub; first abandon its borrowed request.
                pending.abort();
                assert!(pending.await.unwrap_err().is_cancelled());
                scoped.close().await;
                Arc::try_unwrap(hub)
                    .unwrap_or_else(|_| panic!("request retained hub"))
                    .close()
                    .await;
                if !retrying {
                    wait_for(|| {
                        events(directory)
                            .iter()
                            .any(|e| e["event"] == "resume-closed")
                    })
                    .await;
                }
                return None;
            }
            assert!(pending.await.unwrap().is_err());
            if !retrying {
                wait_for(|| {
                    events(directory)
                        .iter()
                        .any(|e| e["event"] == "resume-closed")
                })
                .await;
            }
        }
        "unprimed" | "error" => assert!(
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
    if !scenario.failure.ends_with("dispose") {
        snapshot(&hub, 1).await;
        scoped.check(Some(1)).await;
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
        let index = scenario.stream_calls();
        scenario
            .resume_steps
            .iter()
            .map(|step| format!("stream-{index}-{step}"))
            .collect()
    };
    if scenario.failure == "concurrent" {
        gets.sort();
    }
    assert_eq!(gets, expected);
    assert_eq!(
        before
            .iter()
            .filter(|e| e["event"] == "cursorless-resume")
            .count(),
        scenario.cursorless_steps,
    );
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
        scenario.stream_calls()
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
            vec!["{}".to_string(); scenario.stream_calls()]
        }
    );
    assert!(writes.iter().all(|e| e["generation"] == 1));
}
