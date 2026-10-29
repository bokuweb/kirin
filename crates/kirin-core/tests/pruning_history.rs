use kirin_core::*;
use proptest::prelude::*;
use serde_json::{Value, json};

const MARKER: &str = "\n[older read result omitted; call again for fresh evidence]\n";

#[derive(Clone, Debug)]
enum Command {
    Append {
        blocks: Vec<String>,
        kind: u8,
        read_only: bool,
    },
    Prune {
        head: usize,
        tail: usize,
        extra: usize,
        minimum: usize,
    },
    Restore,
}

fn commands() -> impl Strategy<Value = Vec<Command>> {
    let text = (prop::collection::vec(any::<char>(), 0..80), 1..8usize)
        .prop_map(|(chars, repeat)| chars.into_iter().collect::<String>().repeat(repeat));
    prop::collection::vec(
        prop_oneof![
        4 => (prop::collection::vec(text, 0..4),
            prop_oneof![3 => Just(0u8), 1 => 1..10u8],
            prop_oneof![3 => Just(true), 1 => Just(false)])
                .prop_map(|(blocks, kind, read_only)| Command::Append { blocks, kind, read_only }),
            5 => (0..33usize, 0..17usize, 0..128usize, 0..2000usize)
                .prop_map(|(head, tail, extra, minimum)| Command::Prune { head, tail, extra, minimum }),
            1 => Just(Command::Restore),
        ],
        1..40,
    )
}

struct Entry {
    blocks: Vec<String>,
    eligible: bool,
}

fn append(messages: &mut Vec<Message>, blocks: &[String], kind: u8, read_only: bool) {
    let id = format!("call-{}", messages.len() / 2);
    let mut data = ToolResultData {
        content: blocks
            .iter()
            .map(|text| json!({"type":"text", "text":text}))
            .collect(),
        ..ToolResult::text("").into_data()
    };
    match kind {
        1 => data.is_error = true,
        2 => data.structured_content = Some(json!({})),
        3 => data.value = Some(Value::Null),
        4 => data.meta = Some(Value::Null),
        5 => data.model_text = Some(String::new()),
        6 => data.additional_contexts.push(
            ToolContext::try_new(ToolContextData {
                id: "evidence".into(),
                content: vec![],
                source: json!({"kind":"test"}),
            })
            .unwrap(),
        ),
        7 => data.concludes_turn = true,
        8 => data
            .content
            .push(json!({"type":"text", "text":"", "annotations":{}})),
        9 => data.content.push(json!({"type":"image"})),
        _ => {}
    }
    messages.push(
        Message::try_new(MessageData::Assistant {
            text: String::new(),
            replay: None,
            reasoning: None,
            calls: vec![ToolCall::try_call(&id, "read", json!({})).unwrap()],
        })
        .expect("valid message"),
    );
    messages.push(
        Message::try_new(MessageData::Tool {
            call_id: id,
            result: ToolResult::try_new(data).unwrap(),
            read_only,
        })
        .expect("valid message"),
    );
}

// The model keeps only visible text and the admission category supplied by the
// command. It does not call production pruning, validators or DTO conversion.
fn model_prune(
    entries: &mut [Entry],
    head: usize,
    tail: usize,
    threshold: usize,
    minimum: usize,
) -> (usize, Vec<usize>) {
    let mut replacements = vec![];
    let mut reclaimed = 0;
    let message_count = entries.len() * 2;
    for (i, entry) in entries.iter().enumerate() {
        if !entry.eligible || i * 2 + 1 >= message_count.saturating_sub(4) {
            continue;
        }
        let chars: Vec<_> = entry.blocks.join("\n").chars().collect();
        if chars.len() <= threshold {
            continue;
        }
        let shortened = chars[..head].iter().collect::<String>()
            + MARKER
            + &chars[chars.len() - tail..].iter().collect::<String>();
        reclaimed += chars.len().saturating_sub(shortened.chars().count());
        replacements.push((i, shortened));
    }
    if reclaimed == 0 || reclaimed < minimum {
        return (0, vec![]);
    }
    let changed = replacements.iter().map(|(i, _)| i * 2 + 1).collect();
    for (i, text) in replacements {
        entries[i].blocks = vec![text];
    }
    (reclaimed, changed)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn pruning_matches_text_model_after_every_operation(sequence in commands()) {
        let mut messages = vec![];
        let mut model = vec![];
        for (step, command) in sequence.into_iter().enumerate() {
            match command {
                Command::Append { mut blocks, kind, read_only } => {
                    append(&mut messages, &blocks, kind, read_only);
                    if kind == 8 {
                        blocks.push(String::new());
                    }
                    model.push(Entry { blocks, eligible: kind == 0 && read_only });
                }
                Command::Prune { head, tail, extra, minimum } => {
                    let threshold = head + tail + 65 + extra;
                    let budget = Budget::try_new(BudgetData {
                        prune_head: head, prune_tail: tail, prune_threshold: threshold,
                        prune_min_reclaim: minimum, ..Default::default()
                    }).unwrap();
                    let before: Vec<_> = messages.iter().map(|m| serde_json::to_value(m).unwrap()).collect();
                    let identities: Vec<_> = messages.iter().filter_map(|m| match m.as_ref() {
                        MessageData::Tool { result, .. } => Some(result.identity()), _ => None,
                    }).collect();
                    let (expected, changed) = model_prune(&mut model, head, tail, threshold, minimum);
                    prop_assert_eq!(prune_results(&mut messages, &budget), expected, "step {}", step);
                    for (i, message) in messages.iter().enumerate() {
                        if !changed.contains(&i) {
                            prop_assert_eq!(serde_json::to_value(message).unwrap(), before[i].clone(), "step {}, message {}", step, i);
                            if let MessageData::Tool { result, .. } = message.as_ref() {
                                prop_assert_eq!(result.identity(), identities[i / 2].clone());
                            }
                        }
                    }
                }
                Command::Restore => {
                    let wire = serde_json::to_vec(&messages).unwrap();
                    messages = serde_json::from_slice(&wire).unwrap();
                    prop_assert_eq!(serde_json::to_vec(&messages).unwrap(), wire);
                }
            }
            prop_assert_eq!(messages.len(), model.len() * 2);
            prop_assert!(validate_messages(&messages, false).is_ok(), "step {}", step);
            for (i, entry) in model.iter().enumerate() {
                let MessageData::Tool { result, .. } = messages[i * 2 + 1].as_ref() else { unreachable!() };
                prop_assert_eq!(result.text_content(), entry.blocks.join("\n"), "step {}, entry {}", step, i);
            }
        }
    }
}

#[test]
fn useful_savings_boundary_is_atomic() {
    let prune: fn(&mut Vec<Message>, &Budget) -> usize = prune_results;
    let text = "文😀".repeat(500);
    let reclaimed = text.chars().count() - 17 - 11 - MARKER.chars().count();
    for minimum in [reclaimed - 1, reclaimed, reclaimed + 1] {
        let mut messages = vec![];
        for _ in 0..3 {
            append(&mut messages, std::slice::from_ref(&text), 0, true);
        }
        let before = serde_json::to_vec(&messages).unwrap();
        let budget = Budget::try_new(BudgetData {
            prune_threshold: 200,
            prune_head: 17,
            prune_tail: 11,
            prune_min_reclaim: minimum,
            ..Default::default()
        })
        .unwrap();
        let actual = prune(&mut messages, &budget);
        assert_eq!(actual, if minimum <= reclaimed { reclaimed } else { 0 });
        if actual == 0 {
            assert_eq!(serde_json::to_vec(&messages).unwrap(), before);
        }
        validate_messages(&messages, false).unwrap();
    }
}

#[test]
fn large_protected_evidence_is_retained_when_nothing_can_be_pruned() {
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
    let identity = result.identity();
    let mut messages = vec![
        Message::try_new(MessageData::Tool {
            call_id: "old".into(),
            result,
            read_only: true,
        })
        .expect("valid message"),
    ];
    messages.extend((0..4).map(|_| {
        Message::try_new(MessageData::User {
            text: "recent".into(),
        })
        .expect("valid message")
    }));
    assert_eq!(prune_results(&mut messages, &Budget::default()), 0);
    let MessageData::Tool { result, .. } = messages[0].as_ref() else {
        unreachable!()
    };
    assert_eq!(result.identity(), identity);
    assert_eq!(
        result.content[0]["text"].as_str().unwrap().len(),
        32 * 1024 * 1024
    );
}
