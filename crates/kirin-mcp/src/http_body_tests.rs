//! Whole-body HTTP limits must apply before JSON parsing or EOF.
use super::*;
use futures::stream;
use std::{convert::Infallible, time::Duration};

const LIMIT: usize = 2_000_000;

fn padded(status: u16, size: usize) -> Vec<u8> {
    let value = if status == 200 {
        json!({"jsonrpc":"2.0","id":7,"result":{}})
    } else {
        json!({"jsonrpc":"2.0","id":7,"error":{"code":-32603,"message":"SECRET"}})
    };
    let mut bytes = serde_json::to_vec(&value).unwrap();
    bytes.resize(size, b' ');
    bytes
}

fn assert_limit(result: HttpResult<StreamableHttpPostResponse>) {
    assert!(
        matches!(result, Err(StreamableHttpError::UnexpectedServerResponse(ref message))
            if message == "MCP HTTP response body exceeded 2000000 byte limit"),
        "{result:?}"
    );
}

#[tokio::test]
async fn declared_oversized_json_and_error_bodies_are_rejected_without_replay() {
    for status in [200, 400, 404, 503] {
        for message in [
            json!({"jsonrpc":"2.0","id":7,"method":"ping"}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":7,"method":"server/discover","params":null}),
        ] {
            let content_types: &[Option<&str>] = if status == 200 {
                &[Some("application/json")]
            } else {
                &[Some("application/json"), Some("text/plain"), None]
            };
            for ct in content_types {
                let (uri, calls, task) = server(
                    status,
                    *ct,
                    None,
                    padded(status, LIMIT + 1),
                    message.clone(),
                    true,
                )
                .await;
                let client =
                    CancellableClient::new(reqwest::Client::new(), CancellationToken::new());
                assert_limit(invoke(&client, uri, message.clone(), true, 4096).await);
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                task.abort();
                let _ = task.await;
            }
        }
    }
}

#[tokio::test]
async fn json_and_rpc_error_body_limits_are_inclusive() {
    for status in [200, 400, 503] {
        let message = json!({"jsonrpc":"2.0","id":7,"method":"ping"});
        let (uri, calls, task) = server(
            status,
            Some("application/json"),
            None,
            padded(status, LIMIT),
            message.clone(),
            true,
        )
        .await;
        let client = CancellableClient::new(reqwest::Client::new(), CancellationToken::new());
        let result = invoke(&client, uri, message, true, 4096).await.unwrap();
        assert!(matches!(result, StreamableHttpPostResponse::Json(_, _)));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        task.abort();
        let _ = task.await;
    }
}

async fn chunked_server(
    status: u16,
    bytes: Vec<u8>,
    declared: Option<usize>,
) -> (Arc<str>, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = Router::new().route(
        "/",
        post(move || {
            count.fetch_add(1, Ordering::SeqCst);
            // An unknown-length body remains open after crossing the input bound.
            let bytes = bytes.clone();
            async move {
                let mut builder = Response::builder()
                    .status(status)
                    .header("content-type", "application/json");
                if let Some(size) = declared {
                    builder = builder.header("content-length", size);
                }
                builder
                    .body(Body::from_stream(
                        stream::once(async move { Ok::<_, Infallible>(bytes) })
                            .chain(stream::pending::<Result<Vec<u8>, Infallible>>()),
                    ))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!("http://{}/", listener.local_addr().unwrap()).into();
    let task = tokio::spawn(async {
        axum::serve(listener, app).await.unwrap();
    });
    (uri, calls, task)
}

#[tokio::test]
async fn chunked_oversized_json_and_errors_stop_before_eof() {
    for status in [200, 400, 404, 503] {
        let (uri, calls, task) = chunked_server(status, padded(status, LIMIT + 1), None).await;
        let client = CancellableClient::new(reqwest::Client::new(), CancellationToken::new());
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            invoke(
                &client,
                uri,
                json!({"jsonrpc":"2.0","id":7,"method":"ping"}),
                true,
                4096,
            ),
        )
        .await
        .expect("limit rejection must not await EOF");
        assert_limit(result);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test]
async fn oversized_content_length_is_rejected_before_body_arrives() {
    for status in [200, 400] {
        let (uri, calls, task) = chunked_server(status, Vec::new(), Some(LIMIT + 1)).await;
        let client = CancellableClient::new(reqwest::Client::new(), CancellationToken::new());
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            invoke(
                &client,
                uri,
                json!({"jsonrpc":"2.0","id":7,"method":"ping"}),
                true,
                4096,
            ),
        )
        .await
        .expect("Content-Length rejection must not await body bytes");
        assert_limit(result);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test]
async fn pending_http_bodies_remain_bound_to_transport_cancellation() {
    for status in [200, 400] {
        let (uri, calls, task) = chunked_server(status, b"{".to_vec(), None).await;
        let stop = CancellationToken::new();
        let client = CancellableClient::new(reqwest::Client::new(), stop.clone());
        let started = calls.clone();
        let cancellation = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(1), async {
                while started.load(Ordering::SeqCst) == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
            stop.cancel();
        });
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            invoke(
                &client,
                uri,
                json!({"jsonrpc":"2.0","id":7,"method":"ping"}),
                true,
                4096,
            ),
        )
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(StreamableHttpError::TransportChannelClosed)
        ));
        cancellation.await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        task.abort();
        let _ = task.await;
    }
}
