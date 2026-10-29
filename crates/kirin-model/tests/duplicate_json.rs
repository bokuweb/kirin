use axum::{Router, routing::post};
use kirin_core::*;
use kirin_model::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn request() -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User { text: "hi".into() }).expect("valid message"),
        ],
        tools: vec![ToolSpec::try_read("read", json!({"type":"object"})).unwrap()],
        max_output_tokens: 100,
    })
    .unwrap()
}

async fn complete(messages: bool, stream: bool, wire: String) -> Result<ModelResponse> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let content_type = if stream {
        "text/event-stream"
    } else {
        "application/json"
    };
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/",
                post(move || {
                    let wire = wire.clone();
                    async move { ([("content-type", content_type)], wire) }
                }),
            ),
        )
        .await
        .unwrap();
    });
    let config = json!({
        "protocol": if messages { "messages" } else { "chat_completions" },
        "endpoint":format!("http://{address}/"), "model":"test", "stream":stream,
        "stream_idle_timeout_ms":1000
    });
    let model = ConfiguredModel::try_new(serde_json::from_value(config).unwrap()).unwrap();
    let result = model.complete(request(), CancellationToken::new()).await;
    server.abort();
    let _ = server.await;
    result
}

fn chat(arguments: &str, stream: bool, truncated: bool) -> String {
    let reason = if truncated { "length" } else { "tool_calls" };
    let call =
        json!({"id":"call", "type":"function", "function":{"name":"read", "arguments":arguments}});
    if !stream {
        return json!({"choices":[{"finish_reason":reason,"message":{"content":null,"tool_calls":[call]}}]}).to_string();
    }
    // Keep JSON fragments tentative until the terminal response is checked.
    let mut wire = format!(
        "data: {}\n\n",
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{
        "index":0,"id":"call","type":"function","function":{"name":"read","arguments":""}
    }]},"finish_reason":null}]})
    );
    for fragment in arguments.chars() {
        wire.push_str(&format!(
            "data: {}\n\n",
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{
            "index":0,"function":{"arguments":fragment.to_string()}
        }]},"finish_reason":null}]})
        ));
    }
    wire.push_str(&format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]})
    ));
    wire
}

fn event(value: Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}

fn messages(arguments: &str, stream: bool, truncated: bool) -> String {
    let reason = if truncated { "max_tokens" } else { "tool_use" };
    if !stream {
        // Preserve the raw input object so duplicate keys reach the HTTP parser.
        return format!(
            r#"{{"type":"message","role":"assistant","content":[{{"type":"tool_use","id":"call","name":"read","input":{arguments}}}],"stop_reason":"{reason}","usage":{{"input_tokens":1,"output_tokens":1}}}}"#
        );
    }
    let mut wire = event(json!({"type":"message_start","message":{
        "type":"message","role":"assistant","content":[],"stop_reason":null,
        "usage":{"input_tokens":1,"output_tokens":0}
    }}));
    wire.push_str(&event(
        json!({"type":"content_block_start","index":0,"content_block":{
            "type":"tool_use","id":"call","name":"read","input":{}
        }}),
    ));
    for fragment in arguments.chars() {
        wire.push_str(&event(
            json!({"type":"content_block_delta","index":0,"delta":{
                "type":"input_json_delta","partial_json":fragment.to_string()
            }}),
        ));
    }
    wire.push_str(&event(json!({"type":"content_block_stop","index":0})));
    wire.push_str(&event(
        json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":1}}),
    ));
    wire.push_str(&event(json!({"type":"message_stop"})));
    wire
}

#[tokio::test]
async fn duplicate_tool_arguments_never_become_an_executable_response() {
    let mut accepted = Vec::new();
    for messages_protocol in [false, true] {
        for stream in [false, true] {
            for arguments in [
                r#"{"path":"sensitive-first","path":"sensitive-last"}"#,
                r#"{"nested":[{"path":"sensitive-first","pa\u0074h":"sensitive-last"}]}"#,
                r#"{"path":"same-sensitive","path":"same-sensitive"}"#,
            ] {
                let wire = if messages_protocol {
                    messages(arguments, stream, false)
                } else {
                    chat(arguments, stream, false)
                };
                match complete(messages_protocol, stream, wire).await {
                    Ok(_) => accepted.push((messages_protocol, stream, arguments)),
                    Err(error) => assert!(!error.to_string().contains("sensitive")),
                }
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "ambiguous calls accepted: {accepted:?}"
    );
}

#[tokio::test]
async fn duplicate_wire_control_fields_are_rejected_before_overwrite() {
    for messages_protocol in [false, true] {
        for stream in [false, true] {
            let wire = if messages_protocol {
                messages("{}", stream, false).replacen(
                    r#""stop_reason":"tool_use""#,
                    r#""stop_reason":"max_tokens","stop_reason":"tool_use""#,
                    1,
                )
            } else {
                chat("{}", stream, false).replacen(
                    r#""finish_reason":"tool_calls""#,
                    r#""finish_reason":"length","finish_reason":"tool_calls""#,
                    1,
                )
            };
            assert!(
                complete(messages_protocol, stream, wire).await.is_err(),
                "messages={messages_protocol}, stream={stream}"
            );
        }
    }
}

#[tokio::test]
async fn unique_keys_keep_nested_values_and_fragmented_unicode() {
    let arguments = r#"{"path":"文😀","nested":[{"path":1},{"path":2}],"empty":null,"flag":true,"number":-1.25,"quote":"\"\\\n","min":-9223372036854775808,"max":18446744073709551615,"Path":0,"é":1,"e\u0301":2,"opaque":"{\"key\":1,\"key\":2}"}"#;
    let expected: Value = serde_json::from_str(arguments).unwrap();
    for messages_protocol in [false, true] {
        for stream in [false, true] {
            let wire = if messages_protocol {
                messages(arguments, stream, false)
            } else {
                chat(arguments, stream, false)
            };
            let response = complete(messages_protocol, stream, wire).await.unwrap();
            assert_eq!(response.calls.len(), 1);
            assert_eq!(response.calls[0].arguments, expected);
        }
    }
}

#[tokio::test]
async fn initial_messages_stream_input_cannot_hide_duplicate_keys() {
    let wire = messages("{}", true, false).replacen(
        r#""input":{}"#,
        r#""input":{"path":"sensitive-first","path":"sensitive-last"}"#,
        1,
    );
    let error = complete(true, true, wire).await.err().unwrap();
    assert!(!error.to_string().contains("sensitive"));
}

#[tokio::test]
async fn argument_nesting_still_obeys_checked_tool_call_depth() {
    for depth in [64, 65] {
        let mut arguments = Value::Null;
        for _ in 0..depth {
            arguments = json!({"nested":arguments});
        }
        let encoded = arguments.to_string();
        for messages_protocol in [false, true] {
            for stream in [false, true] {
                let wire = if messages_protocol {
                    messages(&encoded, stream, false)
                } else {
                    chat(&encoded, stream, false)
                };
                let result = complete(messages_protocol, stream, wire).await;
                if depth == 64 {
                    assert_eq!(result.unwrap().calls[0].arguments, arguments);
                } else {
                    assert!(result.is_err());
                }
            }
        }
    }
}

fn payload() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<u64>().prop_map(|n| json!(n)),
        (-1e6f64..1e6).prop_map(|n| json!(n)),
        prop::collection::vec(any::<char>(), 0..32)
            .prop_map(|chars| Value::String(chars.into_iter().collect())),
    ]
    .prop_recursive(4, 96, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map("[a-z]{0,8}", inner, 0..8)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn unique_argument_values_preserve_standard_json_meaning(value in payload()) {
        let arguments = json!({"value":value}).to_string();
        let expected: Value = serde_json::from_str(&arguments).unwrap();
        let response = decode_response(serde_json::from_str(&chat(&arguments, false, false)).unwrap()).unwrap();
        prop_assert_eq!(&response.calls[0].arguments, &expected);
        let encoded = serde_json::to_vec(&response).unwrap();
        prop_assert_eq!(serde_json::from_slice::<ModelResponse>(&encoded).unwrap(), response);
    }

    #[test]
    fn duplicate_argument_keys_are_rejected_at_any_nested_location(
        key in "[a-z]{1,12}", first in payload(), last in payload(),
        wrappers in prop::collection::vec(any::<bool>(), 0..8),
    ) {
        let escaped_key = format!("\\u{:04x}{}", key.as_bytes()[0], &key[1..]);
        let mut arguments = format!(r#"{{"{key}":{first},"{escaped_key}":{last}}}"#);
        for array in wrappers {
            arguments = if array { format!("[{arguments}]") } else { format!(r#"{{"nested":{arguments}}}"#) };
        }
        arguments = format!(r#"{{"input":{arguments}}}"#);
        prop_assert!(decode_response(serde_json::from_str(&chat(&arguments, false, false)).unwrap()).is_err());
    }
}

#[tokio::test]
async fn truncated_argument_fragments_are_discarded_without_admission() {
    let arguments = r#"{"path":"first","path":"last"}"#;
    for messages_protocol in [false, true] {
        for stream in [false, true] {
            // Nonstreaming Messages input is an object in the outer JSON,
            // whereas the other paths defer parsing an argument string.
            if messages_protocol && !stream {
                continue;
            }
            let wire = if messages_protocol {
                messages(arguments, stream, true)
            } else {
                chat(arguments, stream, true)
            };
            let response = complete(messages_protocol, stream, wire).await.unwrap();
            assert_eq!(response.finish, ModelFinish::MaxTokens);
            assert!(response.calls.is_empty());
        }
    }
}
