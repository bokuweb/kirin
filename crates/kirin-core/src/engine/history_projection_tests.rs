use super::history_projection::summary_history_json;
use super::*;
use proptest::prelude::*;
use serde_json::Value;

fn expected_size(messages: &[Message]) -> usize {
    let projected: Vec<_> = messages
        .iter()
        .map(|message| match message.as_ref() {
            MessageData::Tool {
                call_id,
                result,
                read_only,
            } => Message::try_new(MessageData::Tool {
                call_id: call_id.clone(),
                result: ToolResult::text(result.model_content().unwrap()),
                read_only: *read_only,
            })
            .expect("valid message"),
            _ => message.clone(),
        })
        .collect();
    serde_json::to_vec(&projected).unwrap().len()
}

fn expected_summary(messages: &[Message]) -> String {
    let projected: Vec<_> = messages
        .iter()
        .map(|message| match message.as_ref() {
            MessageData::Tool {
                call_id,
                result,
                read_only,
            } => Message::try_new(MessageData::Tool {
                call_id: call_id.clone(),
                result: ToolResult::text(result.model_content().unwrap()),
                read_only: *read_only,
            })
            .expect("valid message"),
            MessageData::Assistant { text, calls, .. } => {
                Message::try_new(MessageData::Assistant {
                    text: text.clone(),
                    calls: calls.clone(),
                    reasoning: None,
                    replay: None,
                })
                .expect("valid message")
            }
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
            Message::try_new(MessageData::User {
                text: format!("user:{text}"),
            })
            .expect("valid message"),
            Message::try_new(MessageData::Context {
                text: format!("context:{text}"),
            })
            .expect("valid message"),
            Message::try_new(MessageData::SkillCatalog {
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
            })
            .expect("valid message"),
            Message::try_new(MessageData::Assistant {
                text: answer,
                replay,
                reasoning,
                calls: vec![call],
            })
            .expect("valid message"),
            Message::try_new(MessageData::Tool {
                call_id: format!("call-{i}"),
                result,
                read_only: flags & 2 != 0,
            })
            .expect("valid message"),
            Message::try_new(MessageData::ToolContext { context }).expect("valid message"),
        ]);
    }
    messages
}

#[test]
fn empty_and_escaped_histories_keep_both_exact_projections() {
    assert_eq!(model_history_size(&[]).unwrap(), 2);
    assert_eq!(summary_history_json(&[], usize::MAX).unwrap(), "[]");
    for text in ["", "ascii", "\"\\\n\t\u{0000}", "文😀"] {
        for flags in 0..=u8::MAX {
            let messages = history(vec![(text.into(), flags)]);
            assert_eq!(
                model_history_size(&messages).unwrap(),
                expected_size(&messages)
            );
            assert_eq!(
                summary_history_json(&messages, usize::MAX).unwrap(),
                expected_summary(&messages)
            );
        }
    }
}

fn exact_or_excerpt(row: &Value, original: &Value, label: &str) -> bool {
    if row == original {
        return true;
    }
    let source = original["text"].as_str().unwrap();
    row["role"] == "context"
        && row["text"]
            .as_str()
            .and_then(|text| text.strip_prefix(&format!("{label} (excerpt): ")))
            .is_some_and(|body| {
                body.match_indices('…').any(|(i, marker)| {
                    let head = &body[..i];
                    let tail = &body[i + marker.len()..];
                    !head.is_empty()
                        && !tail.is_empty()
                        && head.len() + tail.len() < source.len()
                        && source.starts_with(head)
                        && source.ends_with(tail)
                })
            })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn complete_histories_match_ordinary_model_and_summary_projections(
        items in prop::collection::vec(
            (prop::collection::vec(any::<char>(), 0..48), any::<u8>()), 0..12,
        ),
        limit in 0usize..2000,
    ) {
        let messages = history(items.into_iter().map(|(chars, flags)| {
            (chars.into_iter().collect(), flags)
        }).collect());
        let before = serde_json::to_vec(&messages).unwrap();
        let identities: Vec<_> = messages.iter().filter_map(|message| match message.as_ref() {
            MessageData::Tool { result, .. } => Some(result.identity()),
            _ => None,
        }).collect();
        prop_assert_eq!(model_history_size(&messages).unwrap(), expected_size(&messages));
        let expected = expected_summary(&messages);
        prop_assert_eq!(summary_history_json(&messages, usize::MAX).unwrap(), expected.as_str());
        let prefix = expected.chars().take(limit).collect::<String>();
        prop_assert_eq!(summary_history_json(&messages, limit).unwrap(), prefix.as_str());
        let prompt = summary_prompt(&messages, limit).unwrap();
        prop_assert!(prompt.chars().count() <= limit);
        if prompt != prefix {
            let rows: Vec<Value> = serde_json::from_str(&prompt).unwrap();
            let all: Vec<Value> = serde_json::from_str(&expected).unwrap();
            let gap = rows.iter().position(|row| row["text"] == "[History omitted]").unwrap();
            prop_assert!(gap > 0 && gap + 1 < rows.len());
            let mut tail = &rows[gap + 1..];
            let pair = gap == 1 && rows.len() == 4 && rows[3]["text"] == "[History omitted]";
            if pair {
                prop_assert!(all.len() >= 12);
                prop_assert!(exact_or_excerpt(&rows[0], &all[0], "Opening context"));
                prop_assert!(exact_or_excerpt(&rows[2], &all[all.len() - 6], "Recent user input"));
                tail = &[];
            } else if tail.get(1).is_some_and(|row| row["text"] == "[History omitted]") {
                // The latest user message starts the last generated batch.
                prop_assert_eq!(&tail[0], &all[all.len() - 6]);
                prop_assert!(gap < all.len() - 6);
                tail = &tail[2..];
                prop_assert!(tail.len() < 5);
            }
            prop_assert!(pair || all.starts_with(&rows[..gap]));
            prop_assert!(all.ends_with(tail));
            prop_assert!(rows.len() <= all.len());
            // Each generated batch ends with assistant + tool + attached context.
            prop_assert!(gap % 6 <= 3);
            prop_assert!((all.len() - tail.len()) % 6 <= 3);
        }
        prop_assert_eq!(serde_json::to_vec(&messages).unwrap(), before);
        let after: Vec<_> = messages.iter().filter_map(|message| match message.as_ref() {
            MessageData::Tool { result, .. } => Some(result.identity()),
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
    let messages = [Message::try_new(MessageData::Tool {
        call_id: "call".into(),
        result,
        read_only: true,
    })
    .expect("valid message")];
    assert_eq!(
        model_history_size(&messages).unwrap(),
        expected_size(&messages)
    );
    assert_eq!(
        summary_history_json(&messages, usize::MAX).unwrap(),
        expected_summary(&messages)
    );
    let MessageData::Tool { result, .. } = messages[0].as_ref() else {
        unreachable!()
    };
    assert_eq!(
        result.content[0]["text"].as_str().unwrap().len(),
        32 * 1024 * 1024
    );
}

#[test]
fn summary_prefix_matches_every_character_boundary() {
    let messages = history(vec![("é文😀\"\\\n\t\u{0000}".into(), u8::MAX)]);
    let expected = expected_summary(&messages);
    for limit in 0..=expected.chars().count() + 1 {
        assert_eq!(
            summary_history_json(&messages, limit).unwrap(),
            expected.chars().take(limit).collect::<String>(),
            "limit {limit}",
        );
    }
    assert_eq!(summary_history_json(&[], 0).unwrap(), "");
    assert_eq!(summary_history_json(&[], 1).unwrap(), "[");
    assert_eq!(summary_history_json(&[], 2).unwrap(), "[]");
}

#[test]
fn oversized_summary_keeps_recent_corrections_and_complete_projected_reads() {
    let mut messages = history(vec![("old".into(), 0), ("更新😀".into(), u8::MAX)]);
    let MessageData::Tool { result, .. } = messages[4].as_ref() else {
        unreachable!()
    };
    let mut large = result.clone().into_data();
    large.model_text = Some("old evidence ".repeat(4096));
    messages[4] = Message::try_new(MessageData::Tool {
        call_id: "call-0".into(),
        result: ToolResult::try_new(large).unwrap(),
        read_only: true,
    })
    .unwrap();
    let projected = expected_summary(&messages);
    let limit = 2048;
    let prompt = summary_prompt(&messages, limit).unwrap();
    assert!(prompt.chars().count() <= limit);
    assert!(prompt.contains("user:old"));
    assert!(prompt.contains("user:更新😀"));
    assert!(prompt.contains("model:更新😀"));
    assert!(!prompt.contains("call-0"));
    assert!(!prompt.contains("opaque"));
    assert!(!prompt.contains("reason:"));
    let rows: Vec<Value> = serde_json::from_str(&prompt).unwrap();
    let expected: Vec<Value> = serde_json::from_str(&projected).unwrap();
    assert!(rows.ends_with(&expected[6..]));
    assert_eq!(
        summary_prompt(&messages, projected.chars().count()).unwrap(),
        projected
    );
}

#[test]
fn keep_the_latest_request_between_oversized_batches() {
    let mut messages = history(vec![("old".into(), 0), ("締切を変更😀".into(), 0)]);
    for i in [4, 10] {
        messages[i] = Message::try_new(MessageData::Tool {
            call_id: format!("call-{}", i / 6),
            result: ToolResult::text("large ".repeat(1024)),
            read_only: true,
        })
        .unwrap();
    }
    let correction = "user:締切を変更😀";
    for with_tail in [false, true] {
        if with_tail {
            messages.push(
                Message::try_new(MessageData::User {
                    text: UNFINISHED_REMINDER.into(),
                })
                .unwrap(),
            );
        }
        let limit = 768;
        let prompt = summary_prompt(&messages, limit).unwrap();
        assert!(prompt.chars().count() <= limit);
        assert!(prompt.contains("user:old"));
        assert_eq!(prompt.matches(correction).count(), 1);
        assert_eq!(prompt.matches("[History omitted]").count(), 2);
        assert_eq!(prompt.contains(UNFINISHED_REMINDER), with_tail);
        assert!(!prompt.contains("call-"));
        let rows: Vec<Message> = serde_json::from_str(&prompt).unwrap();
        crate::validate_messages(&rows, false).unwrap();
    }
    // Only the older part of the tail needs to give way to the correction.
    let expected = summary_prompt(&messages, 768).unwrap();
    let spare = 768 - expected.chars().count();
    messages.insert(
        12,
        Message::try_new(MessageData::Context {
            text: "x".repeat(spare),
        })
        .unwrap(),
    );
    assert_eq!(summary_prompt(&messages, 768).unwrap(), expected);
}

#[test]
fn adjacent_updates_between_large_results_keep_their_order_and_json_budget() {
    let mut messages = history(vec![("old".into(), 0), ("Totals only".into(), 0)]);
    for i in [4, 10] {
        messages[i] = Message::try_new(MessageData::Tool {
            call_id: format!("call-{}", i / 6),
            result: ToolResult::text("large ".repeat(1024)),
            read_only: true,
        })
        .unwrap();
    }
    let change = Message::try_new(MessageData::User {
        text: "地域😀\n\"A\"\0".into(),
    })
    .unwrap();
    messages.insert(6, change);
    for limit in [384, 511, 672, 768] {
        let prompt = summary_prompt(&messages, limit).unwrap();
        assert!(prompt.chars().count() <= limit);
        let rows: Vec<Message> = serde_json::from_str(&prompt).unwrap();
        crate::validate_messages(&rows, false).unwrap();
        assert!(
            rows.windows(2).any(|pair| pair == &messages[6..8]),
            "{prompt}"
        );
        assert_eq!(prompt.matches("[History omitted]").count(), 2);
        assert!(!prompt.contains("call-"));
    }
}

#[test]
fn only_mark_missing_updates_when_they_do_not_fit() {
    let user = |text: String| Message::try_new(MessageData::User { text }).unwrap();
    let mut messages = [
        user("opening ".repeat(1024)),
        user("国内のみ".into()),
        user("Totals only".into()),
    ];
    for omitted in [false, true] {
        let prompt = summary_prompt(&messages, 384).unwrap();
        assert!(prompt.chars().count() <= 384);
        let rows: Vec<Message> = serde_json::from_str(&prompt).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2], messages[2]);
        if omitted {
            assert!(
                matches!(rows[1].as_ref(), MessageData::Context { text } if text == "[History omitted]")
            );
        } else {
            assert_eq!(rows[1], messages[1]);
        }
        messages[1] = user("long update ".repeat(1024));
    }
}

#[test]
fn oversized_opening_keeps_both_ends_and_complete_recent_evidence_when_possible() {
    let mut messages = history(vec![("verified".into(), 0)]);
    let opening = format!("Compare {} only in Japan", "😀日\0\n\"".repeat(1000));
    messages[0] = Message::try_new(MessageData::User {
        text: opening.clone(),
    })
    .unwrap();
    let all: Vec<Value> = serde_json::from_str(&expected_summary(&messages)).unwrap();
    let batch_budget = 2 * expected_summary(&messages[3..]).chars().count() + 64;
    let full_tail_budget = 2 * expected_summary(&messages[1..]).chars().count() + 64;
    for limit in [160, 256, batch_budget, full_tail_budget] {
        let prompt = summary_prompt(&messages, limit).unwrap();
        assert!(prompt.chars().count() <= limit);
        let rows: Vec<Value> = serde_json::from_str(&prompt).unwrap();
        assert!(exact_or_excerpt(&rows[0], &all[0], "Opening context"));
        assert!(rows[0]["text"].as_str().unwrap().ends_with("only in Japan"));
        if limit <= 256 {
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1]["text"], "[History omitted]");
        } else {
            assert!(rows.ends_with(&all[3..]));
            let projected: Vec<Message> = serde_json::from_str(&prompt).unwrap();
            crate::validate_messages(&projected, false).unwrap();
        }
        if limit == batch_budget {
            assert_eq!(rows[1]["text"], "[History omitted]");
        } else if limit == full_tail_budget {
            assert_eq!(rows[1..], all[1..]);
        }
    }
    // A short final row may fit in half the budget even when the opening
    // excerpt cannot. Keep the request ahead of that row.
    messages.push(
        Message::try_new(MessageData::Context {
            text: "Info".into(),
        })
        .unwrap(),
    );
    let tiny = summary_prompt(&messages, 128).unwrap();
    let rows: Vec<Value> = serde_json::from_str(&tiny).unwrap();
    assert!(tiny.chars().count() <= 128);
    assert!(exact_or_excerpt(&rows[0], &all[0], "Opening context"));
    assert_eq!(rows[1]["text"], "[History omitted]");

    let single = summary_prompt(&messages[..1], 128).unwrap();
    let rows: Vec<Value> = serde_json::from_str(&single).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(exact_or_excerpt(&rows[0], &all[0], "Opening context"));
}

#[test]
fn long_opening_and_corrections_leave_room_for_recent_evidence() {
    let mut messages = history(vec![
        ("old".into(), 0),
        ("国内のみ".into(), 0),
        ("確定😀".into(), 62),
    ]);
    messages[0] = Message::try_new(MessageData::User {
        text: format!("Compare {} in July", "地域\n\"\0".repeat(4096)),
    })
    .unwrap();
    // Two adjacent corrections followed by a fully projected tool batch.
    messages.drain(7..12);
    let all: Vec<Value> = serde_json::from_str(&expected_summary(&messages)).unwrap();
    // Split evenly between the opening excerpt and the corrections plus
    // evidence, after charging one gap on each side of the corrections.
    let gap = json!({"role":"context","text":"[History omitted]"});
    let cost = |rows: &[Message]| expected_summary(rows).chars().count() - 1;
    let batch_limit =
        2 * (gap.to_string().len() + 1 + cost(&messages[6..8]) + cost(&messages[10..]));
    let full_limit = 2 * cost(&messages[6..]);
    for limit in [batch_limit - 1, batch_limit, full_limit] {
        let prompt = summary_prompt(&messages, limit).unwrap();
        assert!(prompt.chars().count() <= limit);
        let rows: Vec<Value> = serde_json::from_str(&prompt).unwrap();
        assert!(exact_or_excerpt(&rows[0], &all[0], "Opening context"));
        assert!(rows[0]["text"].as_str().unwrap().ends_with("in July"));
        assert_eq!(rows[1], gap);
        assert_eq!(rows[2..4], all[6..8]);
        if limit == full_limit {
            assert_eq!(rows[4..], all[8..]);
        } else {
            assert_eq!(rows[4], gap);
            if limit == batch_limit {
                assert_eq!(rows[5..], all[10..]);
            } else {
                assert_eq!(rows.len(), 5);
            }
        }
        assert!(!prompt.contains("opaque") && !prompt.contains("reason:"));
        let projected: Vec<Message> = serde_json::from_str(&prompt).unwrap();
        crate::validate_messages(&projected, false).unwrap();
    }
}

#[test]
fn oversized_requests_keep_the_goal_and_latest_qualification_as_data() {
    let huge = "項目😀\u{0000}\n\"\\".repeat(2000);
    for long_goal in [false, true] {
        for long_update in [false, true] {
            let goal = format!("集計開始{}対象地域", if long_goal { &huge } else { "" });
            let update = format!(
                "期間を変更{}未確認分は除外",
                if long_update { &huge } else { "" }
            );
            let mut messages = history(vec![("old".into(), 0), ("new".into(), 0)]);
            for (i, text) in [(0, &goal), (6, &update)] {
                messages[i] = Message::try_new(MessageData::User { text: text.clone() }).unwrap();
            }
            messages.push(
                Message::try_new(MessageData::User {
                    text: UNFINISHED_REMINDER.into(),
                })
                .unwrap(),
            );
            for limit in [384, 511, 512, 513] {
                let prompt = summary_prompt(&messages, limit).unwrap();
                assert!(prompt.chars().count() <= limit);
                assert!(
                    prompt.contains("集計開始") && prompt.contains("期間を変更"),
                    "{long_goal} {long_update} {limit}"
                );
                assert!(prompt.contains("対象地域") && prompt.contains("未確認分は除外"));
                let rows: Vec<Message> = serde_json::from_str(&prompt).unwrap();
                crate::validate_messages(&rows, false).unwrap();
                for (text, long) in [(&goal, long_goal), (&update, long_update)] {
                    assert_eq!(
                        rows.iter().any(
                            |m| matches!(m.as_ref(), MessageData::User { text: t } if t == text)
                        ),
                        !long
                    );
                }
                assert!(!prompt.contains("opaque") && !prompt.contains("reason:"));
            }
        }
    }
}

#[test]
fn keep_a_visible_correction_and_the_newest_read_when_the_opening_exceeds_half() {
    let mut messages = history(vec![("確定😀".into(), 62)]);
    messages[0] = Message::try_new(MessageData::User {
        text: "Compare regions. ".repeat(48),
    })
    .unwrap();
    messages[1] = Message::try_new(MessageData::User {
        text: "国内のみ".into(),
    })
    .unwrap();
    messages[2] = Message::try_new(MessageData::Context {
        text: "earlier notes".repeat(1024),
    })
    .unwrap();

    let mut projected = messages.clone();
    projected[2] = Message::try_new(MessageData::Context {
        text: "[History omitted]".into(),
    })
    .unwrap();
    let expected = expected_summary(&projected);
    let limit = expected.chars().count();
    let prefix = summary_history_json(&messages, limit).unwrap();
    assert!(prefix.contains("国内のみ") && !prefix.contains("確定"));
    assert_eq!(summary_prompt(&messages, limit).unwrap(), expected);
    // With no room for the complete read, the original prefix is more useful.
    assert_eq!(
        summary_prompt(&messages, limit - 1).unwrap(),
        summary_history_json(&messages, limit - 1).unwrap()
    );
}

#[test]
fn recent_results_must_not_displace_a_visible_user_correction() {
    let mut messages = history(vec![("first".into(), 0)]);
    messages[1] = Message::try_new(MessageData::Context {
        text: "x".repeat(250),
    })
    .unwrap();
    messages[2] = Message::try_new(MessageData::User {
        text: "Exclude archived entries".into(),
    })
    .unwrap();
    messages.push(
        Message::try_new(MessageData::Assistant {
            text: "Reviewing results".into(),
            calls: vec![],
            reasoning: None,
            replay: None,
        })
        .unwrap(),
    );
    let limit = 512;
    let prefix = summary_history_json(&messages, limit).unwrap();
    assert!(prefix.contains("Exclude archived entries"));
    assert!(
        summary_prompt(&messages, limit)
            .unwrap()
            .contains("Exclude archived entries")
    );
}

#[test]
fn large_semantic_history_keeps_only_the_requested_summary_prefix() {
    let text = "文😀".repeat(2 * 1024 * 1024);
    let messages = [Message::try_new(MessageData::Context { text }).expect("valid message")];
    let prefix = summary_history_json(&messages, 128).unwrap();
    assert_eq!(
        prefix,
        format!("[{{\"role\":\"context\",\"text\":\"{}", "文😀".repeat(128))
            .chars()
            .take(128)
            .collect::<String>()
    );
    assert_eq!(prefix.chars().count(), 128);
    let MessageData::Context { text } = messages[0].as_ref() else {
        unreachable!()
    };
    assert_eq!(text.len(), 14 * 1024 * 1024);
}

#[test]
fn recompression_keeps_the_previous_scope_without_a_new_user_message() {
    let mut messages = history(vec![("read".into(), 0)]);
    let body = format!("Compare {} 国内のみ", "😀文".repeat(1000));
    crate::compact_messages(&mut messages, 4, &body);
    let all: Vec<Value> = serde_json::from_str(&expected_summary(&messages)).unwrap();
    let prompt = summary_prompt(&messages, 384).unwrap();
    let rows: Vec<Value> = serde_json::from_str(&prompt).unwrap();
    assert!(prompt.chars().count() <= 384);
    assert!(exact_or_excerpt(&rows[0], &all[0], "Opening context"));
    let text = rows[0]["text"].as_str().unwrap();
    assert!(text.contains("Compare ") && text.ends_with("国内のみ"));
    assert_eq!(rows[1]["text"], "[History omitted]");
}
