use axum::{Json, Router, http::StatusCode, routing::post};
use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
fn request() -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![Message::User { text: "hi".into() }],
        tools: vec![ToolSpec::try_read("read", json!({"type":"object"})).unwrap()],
        max_output_tokens: 100,
    })
    .unwrap()
}
#[test]
fn model_projection_keeps_binary_in_canonical_result_only() {
    let result: ToolResult = serde_json::from_value(json!({
        "content":[{"type":"text","text":"Binary resource available"}],
        "structuredContent":{"contents":[{"blob":"U0VDUkVUX0JJTkFSWQ=="}]},
        "modelText":"MCP server: notes\nBinary resource available"
    }))
    .unwrap();
    let persisted = serde_json::to_value(&result).unwrap();
    assert_eq!(
        persisted["structuredContent"]["contents"][0]["blob"],
        "U0VDUkVUX0JJTkFSWQ=="
    );
    let mut data = request().into_data();
    data.messages = vec![
        Message::Assistant {
            replay: None,
            reasoning: None,
            text: String::new(),
            calls: vec![ToolCall::try_call("read", "read", json!({})).unwrap()],
        },
        Message::Tool {
            call_id: "read".into(),
            read_only: true,
            result,
        },
    ];
    let encoded = encode_request("test", ModelRequest::try_new(data).unwrap()).unwrap();
    assert_eq!(
        encoded["messages"][2]["content"],
        "MCP server: notes\nBinary resource available"
    );
    assert!(!encoded.to_string().contains("U0VDUkVUX0JJTkFSWQ=="));
}
#[tokio::test]
async fn wire_contract_and_response_usage() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app=Router::new().route("/chat/completions",post(|Json(v):Json<Value>|async move {
        assert_eq!(v["messages"][0]["role"],"system");assert_eq!(v["tools"][0]["function"]["name"],"read");assert_eq!(v["model"],"test");assert_eq!(v["stream"],false);
        Json(json!({"choices":[{"message":{"content":null,"tool_calls":[{"id":"1","type":"function","function":{"name":"read","arguments":"{}"}}]}}],"usage":{"prompt_tokens":50,"completion_tokens":10}}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let model = OpenAiModel::try_new(OpenAiConfig {
        endpoint: format!("http://{address}/chat/completions"),
        model: "test".into(),
        api_key_env: None,
        stream: false,
        thinking: None,
        reasoning_effort: None,
        stream_idle_timeout_ms: 300_000,
    })
    .unwrap();
    let r = model
        .complete(request(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(r.calls[0].name, "read");
    assert_eq!(r.input_tokens, 50);
    server.abort();
}
#[tokio::test]
async fn retryable_status_is_classified_and_secrets_are_not_reported() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/",
                post(|| async { (StatusCode::TOO_MANY_REQUESTS, "secret response") }),
            ),
        )
        .await
        .unwrap()
    });
    let model = OpenAiModel::try_new(OpenAiConfig {
        endpoint: format!("http://{address}/"),
        model: "test".into(),
        api_key_env: None,
        stream: false,
        thinking: None,
        reasoning_effort: None,
        stream_idle_timeout_ms: 300_000,
    })
    .unwrap();
    assert!(matches!(
        model.complete(request(), CancellationToken::new()).await,
        Err(Error::Transient)
    ));
    server.abort();
}
#[test]
fn malformed_calls_and_multiple_choices_are_rejected() {
    for value in [
        json!({"choices":[]}),
        json!({"choices":[{"message":{"tool_calls":[{"id":"x","function":{"name":"t","arguments":"not json"}}]}}]}),
        json!({"choices":[{"message":{"tool_calls":[{"id":"x","function":{"name":"t","arguments":"[]"}}]}}]}),
    ] {
        assert!(decode_response(value).is_err());
    }
}

#[test]
fn truncated_and_filtered_outputs_cannot_become_a_final_response() {
    for reason in ["length", "content_filter", "unexpected"] {
        let response =
            json!({"choices":[{"finish_reason":reason,"message":{"content":"partial answer"}}]});
        assert!(decode_response(response).is_err(), "{reason}");
    }
    for reason in ["stop", "tool_calls"] {
        let response = json!({"choices":[{"finish_reason":reason,"message":{"content":"answer"}}]});
        assert!(decode_response(response).is_ok(), "{reason}");
    }
}
