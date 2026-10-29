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
        let model = case["model"].as_str().unwrap_or("test");
        let body = encode_messages_request(model, request).unwrap();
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
            Message::try_new(MessageData::Tool {
                call_id: "c1".into(),
                result: ToolResult::text("read result"),
                read_only: true,
            })
            .expect("valid message"),
        ],
        tools: vec![],
        max_output_tokens: 100,
    })
    .unwrap();
    let encoded = encode_messages_request("test", request.clone()).unwrap();
    assert_eq!(encoded["messages"][0]["content"], native()["content"]);
    assert_eq!(encoded["messages"][1]["content"][0]["tool_use_id"], "c1");
    let migrated = encode_messages_request("other-model", request.clone()).unwrap();
    assert_eq!(
        migrated["messages"][0]["content"],
        json!([
            {"type":"thinking","thinking":"調査する"},
            {"type":"text","text":"before"},
            {"type":"tool_use","id":"c1","name":"read","input":{"path":"a"}},
            {"type":"text","text":"after"}
        ])
    );
    let chat = encode_request("other-model", request.clone()).unwrap();
    assert_eq!(chat["messages"][1]["content"], "beforeafter");
    assert_eq!(chat["messages"][1]["reasoning_content"], "調査する");
    assert_eq!(chat["messages"][1]["tool_calls"][0]["id"], "c1");
    assert!(!chat.to_string().contains("opaque-"));
    // A projection to a different route must not consume the original metadata.
    assert_eq!(
        encode_messages_request("test", request.clone()).unwrap(),
        encoded
    );
    let mut checkpoint = serde_json::to_value(&response).unwrap();
    checkpoint["text"] = json!("tampered");
    assert!(serde_json::from_value::<ModelResponse>(checkpoint).is_err());
    let mut data = request.messages[0].to_data();
    if let MessageData::Assistant { text, .. } = &mut data {
        *text = "tampered".into();
    }
    assert!(Message::try_new(data).is_err());
}

#[test]
fn semantic_reasoning_and_foreign_replay_remain_portable() {
    let response = decode_messages_response("test", native()).unwrap();
    for format in [None, Some("foreign-v2")] {
        let mut replay = response.replay.clone().unwrap().into_data();
        replay.format = format.unwrap_or("messages-v1").into();
        let request = ModelRequest::try_new(ModelRequestData {
            system: "system".into(),
            messages: vec![
                Message::try_new(MessageData::Assistant {
                    text: response.text.clone(),
                    reasoning: response.reasoning.clone(),
                    calls: response.calls.clone(),
                    replay: format.map(|_| AssistantReplay::try_new(replay).unwrap()),
                })
                .expect("valid message"),
                Message::try_new(MessageData::Tool {
                    call_id: "c1".into(),
                    result: ToolResult::text("result"),
                    read_only: true,
                })
                .expect("valid message"),
            ],
            tools: vec![],
            max_output_tokens: 100,
        })
        .unwrap();
        let projected = encode_messages_request("test", request).unwrap();
        let content = &projected["messages"][0]["content"];
        assert!(!content.to_string().contains("opaque-"));
        let expected = if format.is_some() {
            json!([
                {"type":"thinking","thinking":"調査する"},
                {"type":"text","text":"before"},
                {"type":"tool_use","id":"c1","name":"read","input":{"path":"a"}},
                {"type":"text","text":"after"}
            ])
        } else {
            json!([
                {"type":"thinking","thinking":"調査する"},
                {"type":"text","text":"beforeafter"},
                {"type":"tool_use","id":"c1","name":"read","input":{"path":"a"}}
            ])
        };
        assert_eq!(*content, expected);
    }
}

#[test]
fn malformed_or_incomplete_native_response_is_rejected() {
    for patch in [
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
    for content in [json!([]), json!([{"type":"text","text":""}])] {
        let mut empty = native();
        empty["content"] = content;
        empty["stop_reason"] = json!("end_turn");
        assert!(matches!(
            decode_messages_response("test", empty),
            Err(Error::Transient)
        ));
    }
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

#[test]
fn max_tokens_preserves_signed_text_and_discards_every_tool_call() {
    for input in [
        json!({"path":"a"}),
        json!([]),
        json!("{\"path\":"),
        Value::Null,
    ] {
        let mut value = native();
        value["stop_reason"] = json!("max_tokens");
        value["content"][2]["input"] = input;
        let response = decode_messages_response("test", value).unwrap();
        assert_eq!(response.text, "beforeafter");
        assert_eq!(response.reasoning.as_ref().unwrap().text, "調査する");
        assert!(response.calls.is_empty());
        let replay = response.replay.as_ref().unwrap();
        assert_eq!(replay.blocks.len(), 4);
        assert!(
            matches!(&replay.blocks[0], ReplayBlockData::Reasoning { signature:Some(s), .. } if s == "opaque-sig")
        );
        assert!(
            replay
                .blocks
                .iter()
                .all(|block| !matches!(block, ReplayBlockData::ToolCall { .. }))
        );
        assert_eq!(
            serde_json::to_value(&response).unwrap()["finish"],
            "max_tokens"
        );
    }
}
