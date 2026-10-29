use axum::{Router, body::Body, response::IntoResponse, routing::post};
use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Observer(Mutex<Vec<Value>>);
impl ModelObserver for Observer {
    fn emit(&self, delta: ModelDelta) {
        if let Some(usage) = delta.usage() {
            self.0
                .lock()
                .unwrap()
                .push(serde_json::to_value(usage).unwrap());
        }
    }
}

// Layout 0: JSON; 1: usage on the final content chunk; 2: usage-only trailers.
async fn complete(usages: Vec<Value>, layout: u8) -> (Result<ModelResponse>, Vec<Value>) {
    let reply = json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"回答🌸"}}],"usage":usages[0]});
    let mut wire = format!(
        "data: {}\n\n",
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"回答🌸"},"finish_reason":"stop"}],
        "usage":if layout == 1 { usages[0].clone() } else { Value::Null }})
    );
    for usage in usages.iter().skip(usize::from(layout == 1)) {
        wire.push_str(&format!(
            "data: {}\n\n",
            json!({"choices":[],"usage":usage})
        ));
    }
    wire.push_str("data: [DONE]\n\n");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/",
        post(move || {
            let reply = reply.clone();
            let wire = wire.clone();
            async move {
                if layout == 0 {
                    return axum::Json(reply).into_response();
                }
                let bytes = wire
                    .into_bytes()
                    .into_iter()
                    .map(|byte| Ok::<_, Infallible>(vec![byte]));
                (
                    [("content-type", "text/event-stream")],
                    Body::from_stream(futures::stream::iter(bytes)),
                )
                    .into_response()
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = serde_json::from_value(json!({"endpoint":format!("http://{address}/"),"model":"usage-fixture","stream":layout != 0})).unwrap();
    let model = OpenAiModel::try_new(config).unwrap();
    let request = ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User { text: "hi".into() }).expect("valid message"),
        ],
        tools: vec![],
        max_output_tokens: 100,
    })
    .unwrap();
    let observer = Observer::default();
    let result = model
        .complete_streaming(request, CancellationToken::new(), &observer)
        .await;
    server.abort();
    (result, observer.0.into_inner().unwrap())
}

fn report() -> Value {
    json!({"prompt_tokens":10,"completion_tokens":6,"total_tokens":16,
        "prompt_cache_hit_tokens":4,"prompt_cache_miss_tokens":6,
        "prompt_tokens_details":{"cached_tokens":null,"cache_write_tokens":2},
        "completion_tokens_details":{"reasoning_tokens":null}})
}

#[tokio::test]
async fn usage_survives_json_and_both_byte_split_sse_layouts() {
    for usage in [
        report(),
        json!({"prompt_tokens":0,"completion_tokens":0,
        "prompt_tokens_details":{"cached_tokens":null,"cache_write_tokens":null},
        "completion_tokens_details":{"reasoning_tokens":null}}),
    ] {
        let expected = if usage["prompt_tokens"] == 10 {
            json!({"inputTokens":10,"outputTokens":6,"totalTokens":16,"cacheReadTokens":4,"cacheWriteTokens":2})
        } else {
            json!({"inputTokens":0,"outputTokens":0})
        };
        for layout in 0..3 {
            let (result, observed) = complete(vec![usage.clone()], layout).await;
            let response = result.unwrap();
            assert_eq!(response.text, "回答🌸");
            assert_eq!(
                serde_json::to_value(response.usage.as_ref().unwrap()).unwrap(),
                expected
            );
            assert_eq!(
                observed,
                if layout == 0 {
                    vec![]
                } else {
                    vec![expected.clone()]
                }
            );
        }
    }
}

#[tokio::test]
async fn invalid_usage_never_produces_a_response_or_usage_observation() {
    for patch in [
        json!({"prompt_cache_hit_tokens":-1}),
        json!({"prompt_cache_miss_tokens":7}),
        json!({"prompt_tokens_details":{"cached_tokens":5}}),
        json!({"completion_tokens_details":{"reasoning_tokens":false}}),
        json!({"total_tokens":15}),
        json!({"prompt_tokens_details":{"cached_tokens":11},"prompt_cache_hit_tokens":null,"prompt_cache_miss_tokens":null}),
        json!({"prompt_tokens_details":{"cache_write_tokens":11}}),
        json!({"completion_tokens_details":{"reasoning_tokens":7}}),
    ] {
        let mut usage = report();
        usage
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        for layout in 0..3 {
            let (result, observed) = complete(vec![usage.clone()], layout).await;
            assert!(result.is_err(), "layout {layout}: {usage}");
            assert!(observed.is_empty());
        }
    }
}

#[tokio::test]
async fn repeated_reports_compare_normalized_counts_and_reject_changed_counts() {
    let first = report();
    let mut equivalent = first.clone();
    equivalent
        .as_object_mut()
        .unwrap()
        .remove("prompt_cache_hit_tokens");
    equivalent
        .as_object_mut()
        .unwrap()
        .remove("prompt_cache_miss_tokens");
    equivalent["prompt_tokens_details"]["cached_tokens"] = json!(4);
    for layout in 1..3 {
        let (result, observed) = complete(vec![first.clone(), equivalent.clone()], layout).await;
        let response = result.unwrap();
        let expected = serde_json::to_value(response.usage.as_ref().unwrap()).unwrap();
        assert_eq!(observed, vec![expected.clone(), expected.clone()]);

        let mut changed = equivalent.clone();
        changed["prompt_tokens_details"]["cached_tokens"] = json!(5);
        let (result, observed) = complete(vec![first.clone(), changed], layout).await;
        assert!(result.is_err());
        assert_eq!(observed, vec![expected]);
    }
}
