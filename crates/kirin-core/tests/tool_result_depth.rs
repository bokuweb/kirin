use kirin_core::*;
use kirin_store::FileStore;
use serde_json::{Value, json};

fn nested(depth: usize, arrays: bool) -> Value {
    (0..depth).fold(Value::Null, |value, _| {
        if arrays {
            Value::Array(vec![value])
        } else {
            json!({"child": value})
        }
    })
}

fn result_data(depth: usize, content: bool, arrays: bool) -> ToolResultData {
    let mut data = ToolResult::text("retained text").into_data();
    if content {
        data.content[0]["annotations"] = nested(depth - 1, arrays);
    } else {
        data.structured_content = Some(json!({"child": nested(depth - 1, arrays)}));
    }
    data
}

#[test]
fn constructors_reject_deep_presentation_and_structured_payloads() {
    for content in [false, true] {
        for arrays in [false, true] {
            for depth in [65, 128, 256] {
                assert!(
                    ToolResult::try_new(result_data(depth, content, arrays)).is_err(),
                    "accepted depth {depth}, content={content}, arrays={arrays}"
                );
            }
        }
    }
}

#[test]
fn deserialization_checks_presentation_and_structured_depth() {
    for content in [false, true] {
        for arrays in [false, true] {
            let bytes = serde_json::to_vec(&result_data(65, content, arrays)).unwrap();
            assert!(serde_json::from_slice::<ToolResult>(&bytes).is_err());
        }
    }
}

#[tokio::test]
async fn depth_boundary_survives_checkpoint_save_and_reopen() {
    for content in [false, true] {
        for arrays in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let scope = Scope::try_new(ScopeData {
                principal: "p".into(),
                tenant: "t".into(),
                session: "depth".into(),
            })
            .unwrap();
            let key = scope.key().unwrap();
            let result = ToolResult::try_new(result_data(64, content, arrays)).unwrap();
            let checkpoint = Checkpoint::try_new(CheckpointData {
                session_scope: Some(scope),
                messages: vec![
                    Message::try_new(MessageData::Assistant {
                        text: String::new(),
                        calls: vec![ToolCall::try_call("call", "read", json!({})).unwrap()],
                        reasoning: None,
                        replay: None,
                    })
                    .expect("valid message"),
                    Message::try_new(MessageData::Tool {
                        call_id: "call".into(),
                        result,
                        read_only: true,
                    })
                    .expect("valid message"),
                ],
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
            assert_eq!(reopened.messages, checkpoint.messages);
        }
    }
}

#[test]
fn depth_checks_preserve_large_text_for_output_processing() {
    let text = "文😀".repeat(300_000);
    let result = ToolResult::text(text.clone());
    assert_eq!(result.text_content(), text);
    let result = ToolResult::try_new(ToolResultData {
        structured_content: Some(json!({"text": text})),
        ..result.into_data()
    })
    .unwrap();
    let bytes = serde_json::to_vec(&result).unwrap();
    assert_eq!(
        serde_json::from_slice::<ToolResult>(&bytes).unwrap(),
        result
    );
}
