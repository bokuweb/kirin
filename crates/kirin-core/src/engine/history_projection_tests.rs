use super::*;
use proptest::prelude::*;
use serde_json::Value;

fn expected_size(messages: &[Message]) -> usize {
    let projected: Vec<_> = messages
        .iter()
        .map(|message| match message {
            Message::Tool {
                call_id,
                result,
                read_only,
            } => Message::Tool {
                call_id: call_id.clone(),
                result: ToolResult::text(result.model_content().unwrap()),
                read_only: *read_only,
            },
            _ => message.clone(),
        })
        .collect();
    serde_json::to_vec(&projected).unwrap().len()
}

fn expected_summary(messages: &[Message]) -> String {
    let projected: Vec<_> = messages
        .iter()
        .map(|message| match message {
            Message::Tool {
                call_id,
                result,
                read_only,
            } => Message::Tool {
                call_id: call_id.clone(),
                result: ToolResult::text(result.model_content().unwrap()),
                read_only: *read_only,
            },
            Message::Assistant { text, calls, .. } => Message::Assistant {
                text: text.clone(),
                calls: calls.clone(),
                reasoning: None,
                replay: None,
            },
            _ => message.clone(),
        })
        .collect();
    serde_json::to_string(&projected).unwrap()
}

fn history(items: Vec<(String, u8)>) -> Vec<Message> {
    let mut messages = vec![];
    for (i, (text, flags)) in items.into_iter().enumerate() {
        let call = ToolCall::try_call(&format!("call-{i}"), "read", json!({"text":text})).unwrap();
        let context = ToolContext::try_new(ToolContextData {
            id: format!("context-{i}"),
            content: vec![json!({"type":"text", "text":text})],
            source: json!({"kind":"test", "index":i}),
        })
        .unwrap();
        let reasoning = (flags & 8 != 0).then(|| {
            ModelReasoning::try_new(ModelReasoningData {
                text: format!("reason:{text}"),
            })
            .unwrap()
        });
        let answer = format!("answer:{text}");
        let replay = (flags & 4 != 0).then(|| {
            let mut blocks = vec![ReplayBlockData::RedactedReasoning {
                data: "opaque".into(),
            }];
            if let Some(reasoning) = &reasoning {
                blocks.push(ReplayBlockData::Reasoning {
                    text: reasoning.text.clone(),
                    signature: Some(text.clone()),
                });
            }
            blocks.push(ReplayBlockData::Text {
                text: answer.clone(),
            });
            blocks.push(ReplayBlockData::ToolCall { call: call.clone() });
            AssistantReplay::try_new(AssistantReplayData {
                format: "test".into(),
                model: "model".into(),
                blocks,
            })
            .unwrap()
        });
        let is_error = flags & 1 != 0;
        let result = ToolResult::try_new(ToolResultData {
            content: vec![json!({"type":"text", "text":text})],
            structured_content: (flags & 2 != 0).then(|| json!({"text":text})),
            value: (!is_error && flags & 2 == 0).then_some(Value::Null),
            meta: Some(if flags & 128 != 0 {
                Value::Null
            } else {
                json!({"tag":text})
            }),
            model_text: (flags & 16 != 0).then(|| format!("model:{text}")),
            additional_contexts: if flags & 32 != 0 {
                vec![context.clone()]
            } else {
                vec![]
            },
            concludes_turn: !is_error && flags & 64 != 0,
            is_error,
        })
        .unwrap();
        messages.extend([
            Message::User {
                text: format!("user:{text}"),
            },
            Message::Context {
                text: format!("context:{text}"),
            },
            Message::SkillCatalog {
                catalog: SkillCatalog::try_new(SkillCatalogData {
                    entries: vec![
                        SkillCatalogEntry::try_new(SkillCatalogEntryData {
                            name: "inspect".into(),
                            description: "Read evidence".into(),
                        })
                        .unwrap(),
                    ],
                    update: flags & 2 != 0,
                })
                .unwrap(),
            },
            Message::Assistant {
                text: answer,
                replay,
                reasoning,
                calls: vec![call],
            },
            Message::Tool {
                call_id: format!("call-{i}"),
                result,
                read_only: flags & 2 != 0,
            },
            Message::ToolContext { context },
        ]);
    }
    messages
}

#[test]
fn empty_and_escaped_histories_keep_both_exact_projections() {
    assert_eq!(model_history_size(&[]).unwrap(), 2);
    assert_eq!(summary_history_json(&[]).unwrap(), "[]");
    for text in ["", "ascii", "\"\\\n\t\u{0000}", "文😀"] {
        for flags in 0..=u8::MAX {
            let messages = history(vec![(text.into(), flags)]);
            assert_eq!(
                model_history_size(&messages).unwrap(),
                expected_size(&messages)
            );
            assert_eq!(
                summary_history_json(&messages).unwrap(),
                expected_summary(&messages)
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn complete_histories_match_ordinary_model_and_summary_projections(
        items in prop::collection::vec(
            (prop::collection::vec(any::<char>(), 0..48), any::<u8>()), 0..12,
        ),
    ) {
        let messages = history(items.into_iter().map(|(chars, flags)| {
            (chars.into_iter().collect(), flags)
        }).collect());
        let before = serde_json::to_vec(&messages).unwrap();
        let identities: Vec<_> = messages.iter().filter_map(|message| match message {
            Message::Tool { result, .. } => Some(result.identity()),
            _ => None,
        }).collect();
        prop_assert_eq!(model_history_size(&messages).unwrap(), expected_size(&messages));
        prop_assert_eq!(summary_history_json(&messages).unwrap(), expected_summary(&messages));
        prop_assert_eq!(serde_json::to_vec(&messages).unwrap(), before);
        let after: Vec<_> = messages.iter().filter_map(|message| match message {
            Message::Tool { result, .. } => Some(result.identity()),
            _ => None,
        }).collect();
        prop_assert_eq!(after, identities);
    }
}

#[test]
fn large_host_evidence_does_not_inflate_projected_history() {
    // Move the large string into checked data so measurement includes no fixture clone.
    let content = Value::Object(serde_json::Map::from_iter([
        ("type".into(), Value::String("text".into())),
        ("text".into(), Value::String("x".repeat(32 * 1024 * 1024))),
    ]));
    let result = ToolResult::try_new(ToolResultData {
        content: vec![content],
        model_text: Some("short".into()),
        ..ToolResult::text("").into_data()
    })
    .unwrap();
    let messages = [Message::Tool {
        call_id: "call".into(),
        result,
        read_only: true,
    }];
    assert_eq!(
        model_history_size(&messages).unwrap(),
        expected_size(&messages)
    );
    assert_eq!(
        summary_history_json(&messages).unwrap(),
        expected_summary(&messages)
    );
    let Message::Tool { result, .. } = &messages[0] else {
        unreachable!()
    };
    assert_eq!(
        result.content[0]["text"].as_str().unwrap().len(),
        32 * 1024 * 1024
    );
}
