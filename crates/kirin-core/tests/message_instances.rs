use kirin_core::*;
use serde_json::{Value, json};

fn admit(value: Value) -> bool {
    let data: MessageData = serde_json::from_value(value.clone()).unwrap();
    let direct = Message::try_new(data);
    let decoded = serde_json::from_value::<Message>(value);
    assert_eq!(direct.is_ok(), decoded.is_ok());
    if let Ok(message) = &direct {
        message.validate().unwrap();
        assert_eq!(message, decoded.as_ref().unwrap());
    }
    direct.is_ok()
}

#[test]
fn invalid_assistant_instances_fail_before_entering_a_history() {
    let call = json!({"id":"c1","name":"read","arguments":{}});
    assert!(!admit(
        json!({"role":"assistant","text":"", "calls":[call,call]})
    ));
    let calls: Vec<_> = (0..129)
        .map(|i| json!({"id":format!("c{i}"),"name":"read","arguments":{}}))
        .collect();
    assert!(!admit(json!({"role":"assistant","text":"", "calls":calls})));
    assert!(!admit(
        json!({"role":"assistant","text":"different", "replay":{
            "format":"messages-v1","model":"test","blocks":[{"type":"text","text":"original"}]
        }})
    ));
}

#[test]
fn call_and_result_identity_are_checked_without_a_checkpoint() {
    for id in [
        String::new(),
        "a".repeat(257),
        "é".repeat(129),
        "call\n1".into(),
        "call\u{7f}".into(),
    ] {
        assert!(ToolCall::try_call(&id, "read", json!({})).is_err());
        assert!(
            serde_json::from_value::<ToolCall>(json!({"id":id,"name":"read","arguments":{}}))
                .is_err()
        );
        assert!(!admit(json!({"role":"tool","call_id":id,
            "result":ToolResult::text("done"),"read_only":true})));
    }
    for id in ["c1".to_owned(), "é".repeat(128)] {
        assert!(ToolCall::try_call(&id, "read", json!({})).is_ok());
        assert!(admit(json!({"role":"tool","call_id":id,
            "result":ToolResult::text("done"),"read_only":true})));
    }
}

#[test]
fn checked_messages_preserve_existing_wire_shapes_and_pending_batches() {
    let calls: Vec<_> = (0..128)
        .map(|i| json!({"id":format!("c{i}"),"name":"read","arguments":{"i":i}}))
        .collect();
    for wire in [
        json!({"role":"user","text":""}),
        json!({"role":"context","text":"prior 🌸"}),
        json!({"role":"assistant","text":"answer","calls":[]}),
        json!({"role":"assistant","text":"","calls":calls}),
        json!({"role":"tool","call_id":"c1","result":ToolResult::text("done"),"read_only":false}),
    ] {
        assert!(admit(wire.clone()));
        let message: Message = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(message).unwrap(), wire);
    }
    let assistant = Message::try_new(MessageData::Assistant {
        text: "".into(),
        replay: None,
        reasoning: None,
        calls: vec![ToolCall::try_call("c1", "read", json!({})).unwrap()],
    })
    .unwrap();
    assert!(validate_messages(std::slice::from_ref(&assistant), true).is_ok());
    assert!(validate_messages(&[assistant], false).is_err());
}

#[test]
fn editing_raw_data_requires_revalidation_and_keeps_the_original_valid() {
    let message: Message =
        serde_json::from_value(json!({"role":"assistant","text":"original", "replay":{
            "format":"messages-v1","model":"test","blocks":[{"type":"text","text":"original"}]
        }}))
        .unwrap();
    let mut raw = message.to_data();
    let MessageData::Assistant { text, .. } = &mut raw else {
        unreachable!()
    };
    *text = "changed".into();
    assert!(Message::try_new(raw).is_err());
    message.validate().unwrap();
    assert_eq!(serde_json::to_value(&message).unwrap()["text"], "original");
}

#[test]
fn unknown_message_fields_do_not_disappear_during_admission() {
    for wire in [
        json!({"role":"user","text":"goal","calls":[]}),
        json!({"role":"assistant","text":"answer","calls":[],"signed_replay":{}}),
        json!({"role":"tool","call_id":"c1","result":ToolResult::text("done"),"read_only":true,"extra":0}),
    ] {
        assert!(serde_json::from_value::<MessageData>(wire.clone()).is_err());
        assert!(serde_json::from_value::<Message>(wire).is_err());
    }
}

proptest::proptest! {
    #[test]
    fn tool_identity_admission_matches_an_independent_oracle(id in "(?s).{0,300}") {
        // A byte bound, rather than a character bound, applies to wire identities.
        let expected = !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control);
        let call = ToolCall::try_call(&id, "read", json!({}));
        let decoded_call = serde_json::from_value::<ToolCall>(json!({"id":id,"name":"read","arguments":{}}));
        proptest::prop_assert_eq!(call.is_ok(), expected);
        proptest::prop_assert_eq!(decoded_call.is_ok(), expected);
        let raw = MessageData::Tool { call_id: id, result: ToolResult::text("result"), read_only: false };
        let wire = serde_json::to_value(&raw).unwrap();
        let direct = Message::try_new(raw);
        let decoded = serde_json::from_value::<Message>(wire.clone());
        proptest::prop_assert_eq!(direct.is_ok(), expected);
        proptest::prop_assert_eq!(decoded.is_ok(), expected);
        if let Ok(message) = direct {
            proptest::prop_assert_eq!(serde_json::to_value(&message).unwrap(), wire);
            proptest::prop_assert_eq!(&message, &decoded.unwrap());
            let assistant = Message::try_new(MessageData::Assistant {
                text: String::new(), replay: None, reasoning: None, calls: vec![call.unwrap()]
            }).unwrap();
            proptest::prop_assert!(validate_messages(&[assistant, message], false).is_ok());
        }
    }
}
