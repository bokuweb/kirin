use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};

fn native() -> Value {
    json!({"type":"message","role":"assistant","model":"test","content":[
        {"type":"thinking","thinking":"調査する","signature":"opaque-sig"},
        {"type":"text","text":"before"},
        {"type":"tool_use","id":"c1","name":"read","input":{"path":"a"}},
        {"type":"text","text":"after"},
        {"type":"redacted_thinking","data":"opaque-data"}
    ],"stop_reason":"tool_use","usage":{"input_tokens":5,"output_tokens":9,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}})
}

#[test]
fn shared_reference_history_projection() {
    let cases: Value =
        serde_json::from_str(include_str!("fixtures/messages_projection.json")).unwrap();
    for case in cases.as_array().unwrap() {
        let request = ModelRequest::try_new(ModelRequestData {
            system: "system".into(),
            messages: serde_json::from_value(case["messages"].clone()).unwrap(),
            tools: vec![],
            max_output_tokens: 100,
        })
        .unwrap();
        let body = encode_messages_request("test", request).unwrap();
        assert_eq!(body["messages"], case["expected"], "{}", case["name"]);
    }
}

#[test]
fn ordered_signed_blocks_roundtrip_and_binding_is_validated() {
    let response = decode_messages_response("test", native()).unwrap();
    assert_eq!(response.text, "beforeafter");
    assert_eq!(response.reasoning.as_ref().unwrap().text, "調査する");
    assert_eq!(response.usage.as_ref().unwrap().cache_write_tokens, Some(2));
    let assistant: Message = serde_json::from_value(json!({"role":"assistant",
        "text":response.text,"reasoning":response.reasoning,"calls":response.calls,"replay":response.replay})).unwrap();
    let request = ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            assistant,
            Message::Tool {
                call_id: "c1".into(),
                result: ToolResult::text("read result"),
                read_only: true,
            },
        ],
        tools: vec![],
        max_output_tokens: 100,
    })
    .unwrap();
    let encoded = encode_messages_request("test", request.clone()).unwrap();
    assert_eq!(encoded["messages"][0]["content"], native()["content"]);
    assert_eq!(encoded["messages"][1]["content"][0]["tool_use_id"], "c1");
    assert!(encode_messages_request("other-model", request.clone()).is_err());
    assert!(encode_request("test", request.clone()).is_err());
    let mut checkpoint = serde_json::to_value(&response).unwrap();
    checkpoint["text"] = json!("tampered");
    assert!(serde_json::from_value::<ModelResponse>(checkpoint).is_err());
    let mut data = request.into_data();
    if let Message::Assistant { text, .. } = &mut data.messages[0] {
        *text = "tampered".into();
    }
    assert!(ModelRequest::try_new(data).is_err());
}

#[test]
fn malformed_or_incomplete_native_response_is_rejected() {
    for patch in [
        json!({"stop_reason":"max_tokens"}),
        json!({"stop_reason":"refusal"}),
        json!({"content":[{"type":"image","source":{}}]}),
        json!({"content":[{"type":"text","text":"answer","citations":[{"type":"web_search_result_location","url":"https://example.com"}]}],"stop_reason":"end_turn"}),
        json!({"content":[{"type":"tool_use","id":"c","name":"read","input":[]}]}),
        json!({"usage":{"input_tokens":-1,"output_tokens":1}}),
    ] {
        let mut value = native();
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(decode_messages_response("test", value).is_err(), "{patch}");
    }
    let mut empty = native();
    empty["content"] = json!([{"type":"thinking","thinking":"private","signature":"sig"}]);
    empty["stop_reason"] = json!("end_turn");
    assert!(matches!(
        decode_messages_response("test", empty),
        Err(Error::Transient)
    ));
}

#[test]
fn protocol_selection_is_strict_and_legacy_configuration_remains_valid() {
    for raw in [
        r#"{"endpoint":"http://localhost","model":"test","model":"other"}"#,
        r#"{"protocol":"messages","protocol":"chat_completions","endpoint":"http://localhost","model":"test"}"#,
    ] {
        assert!(serde_json::from_str::<ModelConfig>(raw).is_err());
    }
    for protocol in [None, Some("chat_completions"), Some("messages")] {
        let mut value = json!({"endpoint":"http://localhost/v1/messages","model":"test"});
        if let Some(protocol) = protocol {
            value["protocol"] = json!(protocol);
        }
        let config: ModelConfig = serde_json::from_value(value).unwrap();
        let serialized = serde_json::to_value(&config).unwrap();
        ConfiguredModel::try_new(config).unwrap();
        ConfiguredModel::try_new(serde_json::from_value(serialized).unwrap()).unwrap();
    }
    for patch in [
        json!({"protocol":"unknown"}),
        json!({"protocol":null}),
        json!({"reasoning_effort":"high"}),
        json!({"thinking":{"type":"enabled","budget_tokens":12}}),
        json!({"endpoint":"file:///tmp/model"}),
        json!({"thinking":{"type":"disabled"},"effort":"high"}),
        json!({"stream_idle_timeout_ms":0}),
        json!({"beta":["bad\r\nheader"]}),
        json!({"model":"bad\nmodel"}),
        json!({"api_key_env":"KIRIN_MISSING_MESSAGES_TEST_KEY"}),
    ] {
        let mut value =
            json!({"protocol":"messages","endpoint":"http://localhost/v1/messages","model":"test"});
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let result = serde_json::from_value::<ModelConfig>(value)
            .map_err(|e| e.to_string())
            .and_then(|c| ConfiguredModel::try_new(c).map_err(|e| e.to_string()));
        assert!(result.is_err(), "{patch}");
    }
}
