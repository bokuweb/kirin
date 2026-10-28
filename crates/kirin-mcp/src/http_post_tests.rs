use super::*;
use axum::{Router, body::Body, http::Response, routing::post};
use reqwest::{StatusCode, header::HeaderMap};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

#[path = "http_body_tests.rs"]
mod body_limits;

async fn server(
    status: u16,
    ct: Option<&str>,
    auth: Option<&[u8]>,
    body: Vec<u8>,
    message: Value,
    attached: bool,
) -> (Arc<str>, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let mut headers = HeaderMap::new();
    if let Some(ct) = ct {
        headers.insert("content-type", ct.parse().unwrap());
    }
    if let Some(auth) = auth {
        headers.insert("www-authenticate", HeaderValue::from_bytes(auth).unwrap());
    }
    headers.insert("mcp-session-id", "returned-session".parse().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let get_count = calls.clone();
    let app = Router::new().route(
        "/",
        post(
            move |incoming: HeaderMap, axum::Json(actual): axum::Json<Value>| {
                assert_eq!(actual, message);
                assert_eq!(incoming["accept"], "text/event-stream, application/json");
                assert_eq!(incoming["authorization"], "Bearer token");
                assert_eq!(incoming["mcp-protocol-version"], "2025-11-25");
                assert_eq!(incoming["x-fixture"], "custom");
                assert!(!incoming.contains_key("last-event-id"));
                assert_eq!(
                    incoming.get("mcp-session-id").map(|v| v.to_str().unwrap()),
                    attached.then_some("attached-session")
                );
                count.fetch_add(1, Ordering::SeqCst);
                let headers = headers.clone();
                let body = body.clone();
                async move {
                    let mut response = Response::new(Body::from(body));
                    *response.status_mut() = StatusCode::from_u16(status).unwrap();
                    *response.headers_mut() = headers;
                    response
                }
            },
        )
        .get(move || {
            get_count.fetch_add(1, Ordering::SeqCst);
            async { StatusCode::METHOD_NOT_ALLOWED }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!("http://{}/", listener.local_addr().unwrap()).into();
    let task = tokio::spawn(async {
        axum::serve(listener, app).await.unwrap();
    });
    (uri, calls, task)
}

async fn invoke<C: StreamableHttpClient<Error = reqwest::Error>>(
    client: &C,
    uri: Arc<str>,
    message: Value,
    attached: bool,
    limit: usize,
) -> HttpResult<StreamableHttpPostResponse> {
    client
        .post_message_with_max_sse_event_size(
            uri,
            serde_json::from_value(message).unwrap(),
            attached.then(|| "attached-session".into()),
            Some("token".into()),
            HashMap::from([
                (
                    "mcp-protocol-version".parse().unwrap(),
                    "2025-11-25".parse().unwrap(),
                ),
                ("x-fixture".parse().unwrap(), "custom".parse().unwrap()),
            ]),
            limit,
        )
        .await
}

#[tokio::test]
async fn post_preserves_sdk_json_status_auth_headers_and_discovery() {
    let ping = json!({"jsonrpc":"2.0","id":7,"method":"ping"});
    let notify = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    let reply = json!({"jsonrpc":"2.0","id":7,"result":{}});
    let error = json!({"jsonrpc":"2.0","id":99,"error":{"code":-32601,"message":"unsupported"}});
    let discover = json!({"jsonrpc":"2.0","id":7,"method":"server/discover","params":null});
    let reply_body = serde_json::to_vec(&reply).unwrap();
    let error_body = serde_json::to_vec(&error).unwrap();
    let long_invalid = format!("{}💡tail", "あ".repeat(90)).into_bytes();
    let mut cases = Vec::new();
    for outgoing in [&ping, &notify, &reply, &error] {
        for (status, ct, auth, body) in [
            (202, None, None, b"accepted".to_vec()),
            (204, None, None, vec![]),
            (200, None, None, vec![]),
            (
                200,
                Some("application/json; charset=utf-8"),
                None,
                reply_body.clone(),
            ),
            (200, Some("application/json"), None, b"{}".to_vec()),
            (200, Some("application/json"), None, vec![]),
            (200, Some("application/json"), None, long_invalid.clone()),
            (200, Some("text/plain"), None, reply_body.clone()),
            (200, None, None, reply_body.clone()),
            (400, Some("application/json"), None, error_body.clone()),
            (503, Some("application/json"), None, error_body.clone()),
            (503, Some("application/json"), None, reply_body.clone()),
            (503, None, None, b"unavailable".to_vec()),
            (401, None, None, b"unauthorized".to_vec()),
            (403, None, None, b"forbidden".to_vec()),
            (401, None, Some(b"Bearer realm=fixture".as_slice()), vec![]),
            (
                403,
                None,
                Some(b"Bearer scope=\"files:read files:write\"".as_slice()),
                vec![],
            ),
            (
                403,
                None,
                Some(b"Bearer Scope=files:read, error=insufficient_scope".as_slice()),
                vec![],
            ),
            (401, None, Some(b"\xff".as_slice()), vec![]),
        ] {
            cases.push((outgoing.clone(), true, status, ct, auth, body));
        }
    }
    for attached in [false, true] {
        for outgoing in [&ping, &discover] {
            for (status, ct, body) in [
                (404, None, b"missing".to_vec()),
                (400, Some("application/json"), error_body.clone()),
                (400, Some("text/plain"), error_body.clone()),
                (405, None, b"unsupported".to_vec()),
                (401, None, b"unauthorized".to_vec()),
                (403, None, b"forbidden".to_vec()),
                (500, None, b"failed".to_vec()),
            ] {
                // Attached 404 intentionally follows the TypeScript SDK rather
                // than rmcp's SessionExpired; the dedicated matrix checks it.
                if attached && status == 404 {
                    continue;
                }
                cases.push((outgoing.clone(), attached, status, ct, None, body));
            }
        }
    }
    for (message, attached, status, ct, auth, body) in cases {
        let (uri, calls, task) = server(status, ct, auth, body, message.clone(), attached).await;
        let native = reqwest::Client::new();
        let client = CancellableClient::new(native.clone(), CancellationToken::new());
        let expected = invoke(&native, uri.clone(), message.clone(), attached, 4096).await;
        let actual = invoke(&client, uri, message.clone(), attached, 4096).await;
        assert_eq!(
            format!("{actual:?}"),
            format!("{expected:?}"),
            "{message}/{status}/{ct:?}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "unexpected HTTP request count"
        );
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test]
async fn reserved_post_headers_are_rejected_before_io() {
    let client = CancellableClient::new(reqwest::Client::new(), CancellationToken::new());
    for name in ["accept", "mcp-session-id", "last-event-id"] {
        let result = client
            .post_message(
                "http://127.0.0.1:1/".into(),
                serde_json::from_value(json!({"jsonrpc":"2.0","id":7,"method":"ping"})).unwrap(),
                None,
                None,
                HashMap::from([(name.parse().unwrap(), "invalid".parse().unwrap())]),
            )
            .await;
        assert!(
            matches!(result, Err(StreamableHttpError::ReservedHeaderConflict(ref rejected)) if rejected == name)
        );
    }
}

#[tokio::test]
async fn attached_post_404_is_request_local_regardless_of_body_or_message() {
    let messages = [
        json!({"jsonrpc":"2.0","id":7,"method":"ping"}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":7,"result":{}}),
        json!({"jsonrpc":"2.0","id":7,"error":{"code":-32603,"message":"failed"}}),
        json!({"jsonrpc":"2.0","id":7,"method":"server/discover","params":null}),
    ];
    let result = json!({"jsonrpc":"2.0","id":7,"result":{}});
    let error = json!({"jsonrpc":"2.0","id":7,"error":{"code":-32603,"message":"missing"}});
    for message in messages {
        for (ct, body) in [
            (None, Vec::new()),
            (Some("text/plain"), b"missing".to_vec()),
            (Some("application/json"), b"{".to_vec()),
            (
                Some("application/json"),
                serde_json::to_vec(&result).unwrap(),
            ),
            (
                Some("application/json"),
                serde_json::to_vec(&error).unwrap(),
            ),
            (
                Some("text/event-stream"),
                format!("data: {result}\n\n").into_bytes(),
            ),
        ] {
            let (uri, calls, task) = server(404, ct, None, body, message.clone(), true).await;
            let client = CancellableClient::new(reqwest::Client::new(), CancellationToken::new());
            let actual = invoke(&client, uri, message.clone(), true, 4096).await;
            assert!(
                matches!(actual, Err(StreamableHttpError::UnexpectedServerResponse(ref body)) if body.starts_with("HTTP 404")),
                "{message}/{ct:?}: {actual:?}"
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "404 must not replay POST or start GET"
            );
            task.abort();
            let _ = task.await;
        }
    }
}

#[tokio::test]
async fn oversized_primed_post_stops_without_get_or_post_replay() {
    let message = json!({"jsonrpc":"2.0","id":7,"method":"ping"});
    let body = b"id: cursor\nretry: 1\ndata:\n\ndata: oversized beyond budget\n\n".to_vec();
    let (uri, calls, task) = server(
        200,
        Some("text/event-stream"),
        None,
        body,
        message.clone(),
        true,
    )
    .await;
    let client = CancellableClient::new(reqwest::Client::new(), CancellationToken::new());
    let StreamableHttpPostResponse::Sse(mut events, session) =
        invoke(&client, uri, message, true, 28).await.unwrap()
    else {
        panic!("expected SSE");
    };
    assert_eq!(session.as_deref(), Some("returned-session"));
    assert!(events.next().await.unwrap().unwrap().retry.is_some());
    assert_eq!(
        events.next().await.unwrap().unwrap().data.as_deref(),
        Some("")
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(1), events.next())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    task.abort();
    let _ = task.await;
}
