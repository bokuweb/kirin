use super::*;
use crate::http::{CancellableClient, response};
use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Response},
    routing::get,
};
use futures::{StreamExt, stream};
use reqwest::header::CONTENT_TYPE;
use rmcp::transport::streamable_http_client::StreamableHttpClient;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

async fn server(
    status: StatusCode,
    content_type: Option<&'static str>,
    auth: Option<&'static str>,
    body: &'static str,
) -> (Request, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let app = Router::new().route(
        "/",
        get(move |headers: HeaderMap| {
            counter.fetch_add(1, Ordering::SeqCst);
            async move {
                assert_eq!(headers["accept"], "text/event-stream, application/json");
                assert_eq!(headers["authorization"], "Bearer fixture-token");
                assert_eq!(headers["mcp-session-id"], "fixture-session");
                assert_eq!(headers["mcp-protocol-version"], "2025-11-25");
                assert_eq!(headers["x-fixture"], "custom");
                if let Some(cursor) = headers.get("last-event-id") {
                    assert_eq!(cursor, "cursor");
                }
                let mut response = Response::builder().status(status);
                if let Some(value) = content_type {
                    response = response.header(CONTENT_TYPE, value);
                }
                if let Some(value) = auth {
                    response = response.header(WWW_AUTHENTICATE, value);
                }
                response.body(Body::from(body)).unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!("http://{}/", listener.local_addr().unwrap()).into();
    let task = tokio::spawn(async {
        axum::serve(listener, app).await.unwrap();
    });
    (
        Request {
            uri,
            session_id: Some("fixture-session".into()),
            auth_header: Some("fixture-token".into()),
            custom_headers: HashMap::from([
                (
                    "mcp-protocol-version".parse().unwrap(),
                    "2025-11-25".parse().unwrap(),
                ),
                ("x-fixture".parse().unwrap(), "custom".parse().unwrap()),
            ]),
            max_sse_event_size: 4096,
        },
        calls,
        task,
    )
}

#[tokio::test]
async fn get_preserves_sdk_headers_status_and_auth_errors() {
    for (status, ct, auth) in [
        (405, None, None),
        (401, None, Some("Bearer realm=fixture")),
        (
            403,
            None,
            Some("Bearer error=insufficient_scope, scope=\"files:read files:write\""),
        ),
        (
            403,
            None,
            Some("Bearer Scope=files:read, error=insufficient_scope"),
        ),
        (401, None, None),
        (403, None, None),
        (503, None, None),
        (200, Some("text/event-stream"), None),
        (200, Some("application/json"), None),
    ] {
        let (request, calls, task) = server(
            StatusCode::from_u16(status).unwrap(),
            ct,
            auth,
            "data: {}\n\n",
        )
        .await;
        let client = reqwest::Client::new();
        let native = client
            .get_stream_with_max_sse_event_size(
                request.uri.clone(),
                request.session_id.clone(),
                Some("cursor".into()),
                request.auth_header.clone(),
                request.custom_headers.clone(),
                4096,
            )
            .await;
        let actual = open(&client, &request, Some("cursor".into())).await;
        match (native, actual) {
            (
                Err(StreamableHttpError::AuthRequired(native)),
                Err(StreamableHttpError::AuthRequired(actual)),
            ) => {
                assert_eq!(
                    native.www_authenticate_header,
                    actual.www_authenticate_header
                );
            }
            (
                Err(StreamableHttpError::InsufficientScope(native)),
                Err(StreamableHttpError::InsufficientScope(actual)),
            ) => {
                assert_eq!(
                    native.www_authenticate_header,
                    actual.www_authenticate_header
                );
                assert_eq!(native.required_scope, actual.required_scope);
            }
            (Ok(mut native), Ok(mut actual)) => assert_eq!(
                native.next().await.unwrap().unwrap(),
                actual.next().await.unwrap().unwrap()
            ),
            (Err(native), Err(actual)) => {
                assert_eq!(
                    std::mem::discriminant(&native),
                    std::mem::discriminant(&actual)
                );
                assert_eq!(native.to_string(), actual.to_string());
            }
            _ => panic!("GET result differs from SDK for {status}/{ct:?}/{auth:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        task.abort();
        let _ = task.await;
    }
}
#[tokio::test]
async fn get_decodes_sse_independently_of_content_type() {
    for content_type in [
        None,
        Some("text/plain"),
        Some("application/octet-stream"),
        Some("application/json; charset=utf-8"),
        Some("Text/Event-Stream; Charset=UTF-8"),
    ] {
        let (request, calls, task) = server(
            StatusCode::OK,
            content_type,
            None,
            "id: cursor\ndata: {}\n\n",
        )
        .await;
        let mut events = open(&reqwest::Client::new(), &request, None)
            .await
            .unwrap_or_else(|error| panic!("GET {content_type:?}: {error}"));
        let event = events.next().await.unwrap().unwrap();
        assert_eq!(event.id.as_deref(), Some("cursor"));
        assert_eq!(event.data.as_deref(), Some("{}"));
        assert!(events.next().await.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        task.abort();
        let _ = task.await;
    }
}
#[tokio::test]
async fn reserved_get_headers_are_rejected_before_io() {
    for name in ["accept", "mcp-session-id", "last-event-id"] {
        let request = Request {
            uri: "http://127.0.0.1:1/".into(),
            session_id: None,
            auth_header: None,
            custom_headers: HashMap::from([(name.parse().unwrap(), "invalid".parse().unwrap())]),
            max_sse_event_size: 4096,
        };
        assert!(
            matches!(open(&reqwest::Client::new(), &request, None).await,
            Err(StreamableHttpError::ReservedHeaderConflict(rejected)) if rejected == name)
        );
    }
}
#[tokio::test]
async fn oversized_get_stops_response_and_notification_resumption() {
    let (mut request, calls, task) = server(
        StatusCode::OK,
        Some("text/plain"),
        None,
        "data: oversized\n\n",
    )
    .await;
    request.max_sse_event_size = 8;
    let stop = CancellationToken::new();
    let client = CancellableClient::new(reqwest::Client::new(), stop.clone());
    *client.server_retry.lock().unwrap() = Some(Duration::from_millis(1));
    let mut events = response::resumable(
        client.clone(),
        request.clone(),
        None,
        stream::iter([Ok(sse_stream::Sse {
            id: Some("cursor".into()),
            data: Some("".into()),
            ..Default::default()
        })])
        .boxed(),
    );
    assert!(events.next().await.unwrap().is_ok());
    assert!(
        tokio::time::timeout(Duration::from_secs(1), events.next())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let mut events = client
        .get_stream_with_max_sse_event_size(
            request.uri,
            request.session_id,
            None,
            request.auth_header,
            request.custom_headers,
            8,
        )
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(40), events.next())
            .await
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    stop.cancel();
    assert!(events.next().await.is_none());
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn notification_stream_delivers_events_after_response_without_reconnecting() {
    for body in [
        "id: cursor\ndata: {\"jsonrpc\":\"2.0\",\"id\":\"earlier\",\"result\":{}}\n\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
        "id: cursor\ndata: {\"jsonrpc\":\"2.0\",\"id\":\"earlier\",\"error\":{\"code\":-32603,\"message\":\"earlier error\"}}\n\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
    ] {
        let (request, calls, task) =
            server(StatusCode::OK, Some("text/event-stream"), None, body).await;
        let stop = CancellationToken::new();
        let client = CancellableClient::new(reqwest::Client::new(), stop.clone());
        *client.server_retry.lock().unwrap() = Some(Duration::from_millis(1));
        let mut events = client
            .get_stream_with_max_sse_event_size(
                request.uri,
                request.session_id,
                None,
                request.auth_header,
                request.custom_headers,
                request.max_sse_event_size,
            )
            .await
            .unwrap();
        let response = events.next().await.unwrap().unwrap();
        assert!(response.data.unwrap().contains("earlier"));
        let notification = tokio::time::timeout(Duration::from_millis(250), events.next())
            .await
            .expect("response discarded the following notification")
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&notification.data.unwrap()).unwrap(),
            serde_json::json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(40), events.next())
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        stop.cancel();
        assert!(events.next().await.is_none());
        task.abort();
        let _ = task.await;
    }
}
