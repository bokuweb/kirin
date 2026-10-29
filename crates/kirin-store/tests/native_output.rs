use kirin_core::*;
use kirin_store::FileStore;
use serde_json::{Value, json};

#[tokio::test]
async fn native_values_and_null_metadata_survive_durable_reopen() {
    let root = tempfile::tempdir().unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "native".into(),
    })
    .unwrap();
    let key = scope.key().unwrap();
    let values = [
        Value::Null,
        json!([1, "二", null]),
        json!({"nested":[false,3]}),
    ];
    let mut messages = Vec::new();
    for (i, value) in values.iter().enumerate() {
        let call = ToolCall::try_call(&format!("read-{i}"), "read", json!({})).unwrap();
        messages.push(
            Message::try_new(MessageData::Assistant {
                text: String::new(),
                calls: vec![call.clone()],
                replay: None,
                reasoning: None,
            })
            .expect("valid message"),
        );
        messages.push(
            Message::try_new(MessageData::Tool {
                call_id: call.id.clone(),
                read_only: true,
                result: ToolResult::try_new(ToolResultData {
                    value: Some(value.clone()),
                    meta: Some(Value::Null),
                    ..ToolResult::text("presentation").into_data()
                })
                .unwrap(),
            })
            .expect("valid message"),
        );
    }
    let checkpoint = Checkpoint::try_new(CheckpointData {
        session_scope: Some(scope),
        messages,
        ..Default::default()
    })
    .unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    store.save(&key, 0, &checkpoint).await.unwrap();
    drop(store);
    let reopened = FileStore::try_new(root.path())
        .unwrap()
        .load(&key)
        .await
        .unwrap()
        .unwrap();
    for (message, expected) in reopened
        .messages
        .iter()
        .filter(|m| matches!(m.as_ref(), MessageData::Tool { .. }))
        .zip(values)
    {
        let MessageData::Tool { result, .. } = message.as_ref() else {
            unreachable!()
        };
        assert_eq!(result.value, Some(expected.clone()));
        assert_eq!(result.data(), expected);
        assert_eq!(result.meta, Some(Value::Null));
    }
    assert_eq!(reopened.messages, checkpoint.messages);
}
