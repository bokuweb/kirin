use axum::{Router, body::Body, response::IntoResponse, routing::post};
use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};
use std::convert::Infallible;
use tokio_util::sync::CancellationToken;

fn call() -> Value {
    json!({"id":"lookup-1","type":"function","function":{"name":"read","arguments":"{}"}})
}

#[test]
fn nullable_tools_are_empty_while_malformed_tools_still_fail() {
    for calls in [Value::Null, json!([])] {
        for finish in ["stop", "length"] {
            let response = decode_response(json!({"choices":[{"finish_reason":finish,
                "message":{"role":"assistant","content":"回答🌸","tool_calls":calls,"function_call":null}
            }]})).unwrap();
            assert_eq!(response.text, "回答🌸");
            assert!(response.calls.is_empty());
            assert_eq!(
                response.finish,
                if finish == "length" {
                    ModelFinish::MaxTokens
                } else {
                    ModelFinish::Complete
                }
            );
        }
    }
    for calls in [json!(false), json!(0), json!(""), json!({})] {
        assert!(
            decode_response(json!({"choices":[{"finish_reason":"stop",
                "message":{"content":"answer","tool_calls":calls}
            }]}))
            .is_err()
        );
    }
}

#[test]
fn contradictory_finishes_wrong_roles_and_legacy_calls_cannot_complete() {
    let base = json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"answer"}}]});
    let mut cases = vec![];
    let mut missing = base.clone();
    missing["choices"][0]["finish_reason"] = json!("tool_calls");
    cases.push(missing);
    for calls in [Value::Null, json!([])] {
        let mut reply = base.clone();
        reply["choices"][0]["finish_reason"] = json!("tool_calls");
        reply["choices"][0]["message"]["tool_calls"] = calls;
        cases.push(reply);
    }
    let mut reply = base.clone();
    reply["choices"][0]["message"]["tool_calls"] = json!([call()]);
    cases.push(reply);
    for role in [json!("user"), json!("tool"), Value::Null, json!(7)] {
        let mut reply = base.clone();
        reply["choices"][0]["message"]["role"] = role;
        cases.push(reply);
    }
    for legacy in [
        json!({"name":"read","arguments":"{}"}),
        json!(""),
        json!(false),
    ] {
        let mut reply = base.clone();
        reply["choices"][0]["message"]["function_call"] = legacy;
        cases.push(reply);
    }
    for reply in cases {
        assert!(decode_response(reply.clone()).is_err(), "{reply}");
    }
    // Older compatible gateways omit the finish reason and role. Their valid
    // structured tool calls must retain their existing behavior.
    assert_eq!(
        decode_response(json!({"choices":[{"message":{"tool_calls":[call()]}}]}))
            .unwrap()
            .calls
            .len(),
        1
    );
}

async fn complete(
    stream: bool,
    reply: Value,
    deltas: Vec<Value>,
    finish: &str,
) -> Result<ModelResponse> {
    let mut wire = String::new();
    for delta in deltas {
        wire.push_str(&format!(
            "data: {}\n\n",
            json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]})
        ));
    }
    wire.push_str(&format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices":[{"index":0,"delta":{"role":null,"tool_calls":null},"finish_reason":finish}]})));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/",
        post(move || {
            let reply = reply.clone();
            let wire = wire.clone();
            async move {
                if !stream {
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
    let config = serde_json::from_value(
        json!({"endpoint":format!("http://{address}/"),"model":"compatible-model","stream":stream}),
    )
    .unwrap();
    let model = OpenAiModel::try_new(config).unwrap();
    let request = ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User { text: "hi".into() }).expect("valid message"),
        ],
        tools: vec![ToolSpec::try_read("read", json!({"type":"object"})).unwrap()],
        max_output_tokens: 100,
    })
    .unwrap();
    let result = model.complete(request, CancellationToken::new()).await;
    server.abort();
    result
}

#[tokio::test]
async fn nullable_fields_cross_real_json_and_byte_split_sse_http() {
    let nulls = json!({"role":null,"content":null,"reasoning_content":null,"tool_calls":null,"function_call":null});
    for stream in [false, true] {
        let reply = json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"回答🌸","tool_calls":null,"function_call":null}}]});
        let response = complete(
            stream,
            reply,
            vec![nulls.clone(), json!({"content":"回答🌸","tool_calls":null})],
            "stop",
        )
        .await
        .unwrap();
        assert_eq!(response.text, "回答🌸");
        assert!(response.calls.is_empty());
        let reply = json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":null,"tool_calls":[call()],"reasoning_content":"確認"}}]});
        let response = complete(stream, reply, vec![
            nulls.clone(),
            json!({"reasoning_content":"確認","tool_calls":null}),
            json!({"tool_calls":[{"index":0,"id":"lookup-1","type":"function","function":null}]}),
            nulls.clone(),
            json!({"tool_calls":[{"index":0,"id":null,"type":null,"function":{"name":"read","arguments":"{"}}]}),
            json!({"tool_calls":[{"index":0,"function":{"name":null,"arguments":"}"}}]}),
            json!({"tool_calls":[{"index":0}]}),
        ], "tool_calls").await.unwrap();
        assert_eq!(response.calls.len(), 1);
        assert_eq!(response.calls[0].id, "lookup-1");
        assert_eq!(response.calls[0].arguments, json!({}));
        assert_eq!(response.reasoning.as_ref().unwrap().text, "確認");
    }
}

#[tokio::test]
async fn malformed_optional_sse_fields_never_become_a_completed_response() {
    for delta in [
        json!({"role":"user"}),
        json!({"tool_calls":{}}),
        json!({"tool_calls":false}),
        json!({"tool_calls":[{"index":0,"function":false}]}),
        json!({"tool_calls":[{"index":0,"function":[]}]}),
        json!({"tool_calls":[{"index":0,"type":"custom","function":null}]}),
        json!({"tool_calls":[{"index":0,"type":false}]}),
        json!({"function_call":{"name":"read","arguments":"{}"}}),
        json!({"function_call":""}),
        json!({"function_call":false}),
        json!({"tool_calls":[{"index":0,"id":"unfinished","function":null}]}),
    ] {
        let result = complete(
            true,
            Value::Null,
            vec![json!({"content":"partial"}), delta.clone()],
            "stop",
        )
        .await;
        assert!(result.is_err(), "{delta}");
    }
}
