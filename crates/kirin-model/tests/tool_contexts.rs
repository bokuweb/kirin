use kirin_core::*;
use kirin_model::{encode_messages_request, encode_request};
use serde_json::{Value, json};
fn request(content: Vec<Value>) -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "help".into(),
        messages: vec![
            Message::try_new(MessageData::ToolContext {
                context: ToolContext::try_new(ToolContextData {
                    id: "context-1".into(),
                    source: json!({"kind":"example","form":"notice","summary":"received"}),
                    content,
                })
                .unwrap(),
            })
            .expect("valid message"),
        ],
        tools: vec![],
        max_output_tokens: 100,
    })
    .unwrap()
}
#[test]
fn both_model_routes_deliver_context_as_separate_user_content() {
    let request = request(vec![
        json!({"type":"text","text":"first"}),
        json!({"type":"text","text":"second"}),
    ]);
    let chat = encode_request("test", request.clone()).unwrap();
    assert_eq!(
        chat["messages"][1],
        json!({"role":"user","content":"first\nsecond"})
    );
    let messages = encode_messages_request("test", request).unwrap();
    assert_eq!(
        messages["messages"][0],
        json!({"role":"user","content":[{"type":"text","text":"first\nsecond"}]})
    );
}
#[test]
fn unsupported_rich_context_fails_without_silent_loss() {
    for block in [
        json!({"type":"image","attachment":{"id":"asset"}}),
        json!({"type":"extension","payload":{"retained":true}}),
    ] {
        let request = request(vec![block.clone()]);
        assert!(encode_request("test", request.clone()).is_err());
        assert!(encode_messages_request("test", request.clone()).is_err());
        let decoded: ModelRequest =
            serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        let MessageData::ToolContext { context } = decoded.messages[0].as_ref() else {
            panic!()
        };
        assert_eq!(context.content, vec![block]);
    }
}
