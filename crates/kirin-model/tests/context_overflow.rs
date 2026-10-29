use axum::{Json, Router, http::StatusCode, routing::post};
use axum::{body::Body, http::Response};
use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

fn request() -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User {
                text: "hello".into(),
            })
            .expect("valid message"),
        ],
        tools: vec![],
        max_output_tokens: 100,
    })
    .unwrap()
}
fn model(endpoint: String, messages: bool, stream: bool) -> Box<dyn Model> {
    model_with_idle(endpoint, messages, stream, 300_000)
}
fn model_with_idle(endpoint: String, messages: bool, stream: bool, idle: u64) -> Box<dyn Model> {
    if messages {
        Box::new(
            MessagesModel::try_new(MessagesConfig {
                endpoint,
                model: "test".into(),
                api_key_env: None,
                auth: MessagesAuth::ApiKey,
                beta: vec![],
                stream,
                thinking: None,
                effort: None,
                stream_idle_timeout_ms: idle,
            })
            .unwrap(),
        )
    } else {
        Box::new(
            OpenAiModel::try_new(OpenAiConfig {
                endpoint,
                model: "test".into(),
                api_key_env: None,
                stream,
                thinking: None,
                reasoning_effort: None,
                stream_idle_timeout_ms: idle,
            })
            .unwrap(),
        )
    }
}
async fn raw_error(
    response: Response<Body>,
    messages: bool,
    stream: bool,
    idle: u64,
    cancel_early: bool,
) -> Error {
    let response = Arc::new(Mutex::new(Some(response)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/",
                post(move || {
                    let response = response.lock().unwrap().take().unwrap();
                    async move { response }
                }),
            ),
        )
        .await
        .unwrap()
    });
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    let cancellation = tokio::spawn(async move {
        if cancel_early {
            tokio::time::sleep(Duration::from_millis(20)).await;
            canceller.cancel();
        }
    });
    let error = model_with_idle(endpoint, messages, stream, idle)
        .complete(request(), cancel)
        .await
        .unwrap_err();
    cancellation.await.unwrap();
    server.abort();
    error
}
#[tokio::test]
async fn explicit_overflow_in_sse_error_frames_is_typed() {
    for messages in [false, true] {
        let body = if messages {
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"prompt is too long: SECRET\"}}\n\n"
        } else {
            "data: {\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"SECRET\"}}\n\n"
        };
        let response = Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(body))
            .unwrap();
        let error = raw_error(response, messages, true, 300_000, false).await;
        assert!(matches!(error, Error::ContextLengthExceeded), "{error:?}");
        assert!(!error.to_string().contains("SECRET"));
    }
}
#[tokio::test]
async fn error_body_read_is_bounded_and_cancellable() {
    for messages in [false, true] {
        for cancel in [false, true] {
            let body = Body::from_stream(futures::stream::pending::<
                std::result::Result<Vec<u8>, Infallible>,
            >());
            let response = Response::builder().status(400).body(body).unwrap();
            let start = Instant::now();
            let error = raw_error(
                response,
                messages,
                true,
                if cancel { 300_000 } else { 100 },
                cancel,
            )
            .await;
            assert!(start.elapsed() < Duration::from_secs(1));
            if cancel {
                assert!(matches!(error, Error::Cancelled));
            } else {
                assert!(matches!(error, Error::Adapter(_)));
            }
        }
    }
}
#[tokio::test]
async fn oversized_and_malformed_error_bodies_are_not_recovery_signals() {
    for messages in [false, true] {
        let body = json!({"type":"error","error":{"code":"context_length_exceeded","type":"invalid_request_error","message":"prompt is too long: SECRET"},"padding":"x".repeat(70_000)}).to_string();
        for chunked in [false, true] {
            let body = if chunked {
                Body::from_stream(futures::stream::iter(
                    body.as_bytes()
                        .chunks(1000)
                        .map(|c| Ok::<_, Infallible>(c.to_vec()))
                        .collect::<Vec<_>>(),
                ))
            } else {
                Body::from(body.clone())
            };
            let response = Response::builder().status(400).body(body).unwrap();
            let error = raw_error(response, messages, false, 300_000, false).await;
            assert!(matches!(error, Error::Adapter(_)));
            assert!(!error.to_string().contains("SECRET"));
        }
        let response = Response::builder()
            .status(400)
            .body(Body::from("{SECRET"))
            .unwrap();
        let error = raw_error(response, messages, false, 300_000, false).await;
        assert!(matches!(error, Error::Adapter(_)));
        assert!(!error.to_string().contains("SECRET"));
    }
}

#[tokio::test]
async fn ambiguous_error_json_never_authorizes_context_recovery() {
    let mut accepted = vec![];
    for messages in [false, true] {
        let valid = if messages {
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: SECRET"}}"#
        } else {
            r#"{"error":{"code":"context_length_exceeded","message":"SECRET"}}"#
        };
        let error_object = valid.strip_prefix('{').unwrap().strip_suffix('}').unwrap();
        let mut cases = vec![
            format!(r#"{{"error":{{"code":"other","message":"SECRET"}},{error_object}}}"#),
            format!(r#"{{"metadata":[{{"id":1,"i\u0064":2}}],{error_object}}}"#),
        ];
        if messages {
            cases.extend([
                valid.replacen(
                    r#""type":"error""#,
                    r#""type":"other","ty\u0070e":"error""#,
                    1,
                ),
                valid.replacen(
                    r#""type":"invalid_request_error""#,
                    r#""type":"other","type":"invalid_request_error""#,
                    1,
                ),
                valid.replacen(
                    r#""message":"prompt"#,
                    r#""message":"other","message":"prompt"#,
                    1,
                ),
            ]);
        } else {
            cases.extend([
                valid.replacen(
                    r#""code":"context_length_exceeded""#,
                    r#""code":"other","code":"context_length_exceeded""#,
                    1,
                ),
                valid.replacen(
                    r#""code":"context_length_exceeded""#,
                    r#""code":"context_length_exceeded","co\u0064e":"context_length_exceeded""#,
                    1,
                ),
            ]);
        }
        for stream in [false, true] {
            for (case, wire) in cases.iter().enumerate() {
                for chunked in [false, true] {
                    let body = if chunked {
                        Body::from_stream(futures::stream::iter(
                            wire.as_bytes()
                                .iter()
                                .map(|b| Ok::<_, Infallible>(vec![*b]))
                                .collect::<Vec<_>>(),
                        ))
                    } else {
                        Body::from(wire.clone())
                    };
                    let response = Response::builder().status(400).body(body).unwrap();
                    let error = raw_error(response, messages, stream, 300_000, false).await;
                    if !matches!(error, Error::Adapter(_)) {
                        accepted.push((messages, stream, case, chunked));
                    }
                    assert!(!error.to_string().contains("SECRET"));
                }
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "ambiguous HTTP errors accepted: {accepted:?}"
    );
}

#[tokio::test]
async fn escaped_unique_error_keys_still_authorize_context_recovery() {
    for messages in [false, true] {
        let wire = if messages {
            r#"{"ty\u0070e":"error","err\u006fr":{"type":"invalid_request_error","mess\u0061ge":"prompt is too long: SECRET 文😀"},"metadata":[{"id":1},{"id":2}]}"#
        } else {
            r#"{"err\u006fr":{"co\u0064e":"context_length_exceeded","message":"SECRET 文😀"},"metadata":[{"id":1},{"id":2}]}"#
        };
        for stream in [false, true] {
            let body = Body::from_stream(futures::stream::iter(
                wire.as_bytes()
                    .iter()
                    .map(|b| Ok::<_, Infallible>(vec![*b]))
                    .collect::<Vec<_>>(),
            ));
            let response = Response::builder().status(400).body(body).unwrap();
            let error = raw_error(response, messages, stream, 300_000, false).await;
            assert!(matches!(error, Error::ContextLengthExceeded), "{error:?}");
            assert!(!error.to_string().contains("SECRET"));
        }
    }
}

async fn error(status: StatusCode, body: Value, messages: bool, stream: bool) -> Error {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/",
                post(move || {
                    let body = body.clone();
                    async move { (status, Json(body)) }
                }),
            ),
        )
        .await
        .unwrap()
    });
    let result = model(endpoint, messages, stream)
        .complete(request(), CancellationToken::new())
        .await
        .unwrap_err();
    server.abort();
    result
}
#[tokio::test]
async fn explicit_context_overflow_is_typed_for_both_protocols_and_delivery_modes() {
    for messages in [false, true] {
        for stream in [false, true] {
            let body = if messages {
                json!({"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum SECRET"}})
            } else {
                json!({"error":{"code":"context_length_exceeded","message":"SECRET"}})
            };
            let error = error(StatusCode::BAD_REQUEST, body, messages, stream).await;
            assert!(matches!(error, Error::ContextLengthExceeded), "{error:?}");
            assert!(!error.to_string().contains("SECRET"));
        }
    }
}
#[tokio::test]
async fn unrelated_errors_and_statuses_do_not_authorize_context_recovery() {
    for messages in [false, true] {
        for (status, body) in [
            (
                StatusCode::BAD_REQUEST,
                json!({"error":{"type":"invalid_request_error","message":"invalid schema: prompt is too long"}}),
            ),
            (
                StatusCode::BAD_REQUEST,
                json!({"error":{"code":"invalid_request_error","message":"context_length_exceeded"}}),
            ),
            (
                StatusCode::UNAUTHORIZED,
                json!({"error":{"code":"context_length_exceeded","type":"invalid_request_error","message":"prompt is too long: SECRET"}}),
            ),
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":{"type":"request_too_large","message":"SECRET"}}),
            ),
        ] {
            let error = error(status, body, messages, false).await;
            assert!(matches!(error, Error::Adapter(_)), "{error:?}");
            assert!(!error.to_string().contains("SECRET"));
        }
    }
}
