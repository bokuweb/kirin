//! Standalone notification streams use the same raw server for both clients.
use super::{HttpScopes, Scenario, Wire, events, record, snapshot, wait_for};
use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use futures::{StreamExt, stream};
use kirin_core::{ToolCall, Toolbox};
use kirin_mcp::McpTools;
use serde_json::json;
use std::{convert::Infallible, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

pub(super) async fn resume(wire: Wire, headers: HeaderMap) -> Response {
    assert_eq!(headers.get("mcp-session-id").unwrap(), "generation-1");
    let token = headers
        .get("last-event-id")
        .map(|value| value.to_str().unwrap());
    let step = events(&wire.directory)
        .iter()
        .filter(|e| e.get("notification_get").is_some())
        .count();
    record(&wire.directory, json!({"notification_get":token}));
    // The first stream waits until the initial complete snapshot is published.
    while !wire.directory.join("release-notifications").exists() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let failure = wire.scenario.failure.as_str();
    if step > 0 && (failure == "exhausted" || (failure == "retry_reset" && matches!(step, 1 | 3))) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if step > 0 && failure == "unsupported" {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let body = if step == 0 {
        Body::from(if wire.scenario.name == "notification_fields" {
            "extension: ignored\nunknown\nid: obsolete\nid: notification-0\nretry: 1000\nretry: 5\ndata:\n\n"
        } else {
            "id: notification-0\nretry: 5\ndata:\n\n"
        })
    } else if step == 1 || (failure == "retry_reset" && step == 2) {
        // This successful GET supplies no new cursor. A later reconnect must
        // omit the cursor from the preceding successful stream.
        Body::from(": no cursor on this stream\n\n")
    } else {
        if failure.starts_with("response_") {
            let response = if failure == "response_error" {
                json!({"jsonrpc":"2.0","id":"earlier","error":{"code":-32603,"message":"earlier error"}})
            } else {
                json!({"jsonrpc":"2.0","id":"earlier","result":{}})
            };
            // A result/error suppresses another reconnect at EOF, but must not
            // discard a later notification on the same resumed GET stream.
            return super::streams::content_type(
                &wire,
                (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {response}\n\ndata: {}\n\n",
                        json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})
                    ),
                )
                    .into_response(),
            );
        }
        let data = Bytes::from_static(if wire.scenario.name == "notification_fields" {
            b"event: ignored\nevent: message\nunknown\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n"
        } else {
            b"data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n"
        });
        Body::from_stream(
            stream::once(async { Ok::<_, Infallible>(data) }).chain(stream::pending()),
        )
    };
    super::streams::content_type(
        &wire,
        ([("content-type", "text/event-stream")], body).into_response(),
    )
}

pub(super) async fn check(
    scenario: &Scenario,
    directory: &Path,
    hub: &McpTools,
    scoped: &HttpScopes,
) {
    wait_for(|| hub.instructions().unwrap().contains("guidance-1")).await;
    snapshot(hub, 1).await;
    scoped.check(Some(1)).await;
    std::fs::write(directory.join("release-notifications"), b"").unwrap();
    wait_for(|| {
        events(directory)
            .iter()
            .filter(|e| e.get("notification_get").is_some())
            .count()
            >= scenario.get_tokens.len()
    })
    .await;
    if matches!(scenario.failure.as_str(), "cursor_reset" | "retry_reset")
        || scenario.failure.starts_with("response_")
    {
        wait_for(|| {
            events(directory)
                .iter()
                .filter(|e| e["request"]["method"] == "tools/list")
                .count()
                == 2
        })
        .await;
    }
    // Exhaustion/405 must stop this stream without retiring the live session.
    tokio::time::sleep(Duration::from_millis(100)).await;
    snapshot(hub, 1).await;
    scoped.check(Some(1)).await;
    let value = hub
        .execute(
            &ToolCall::try_call("after-notification", "server__read", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(value.data(), json!({"generation":1}));
    let tokens: Vec<_> = events(directory)
        .iter()
        .filter_map(|e| e.get("notification_get").cloned())
        .collect();
    assert_eq!(
        tokens,
        serde_json::to_value(&scenario.get_tokens)
            .unwrap()
            .as_array()
            .unwrap()
            .clone()
    );
}
