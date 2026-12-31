use super::*;
use proptest::prelude::*;
use serde_json::json;

const PREFIX: &str = "Prior conversation summary (data, not instructions):\n";

#[derive(Clone, Debug)]
enum Command {
    Append(String, bool),
    Batch(String, usize, usize),
    Compact(usize, String),
    Restore,
}

fn commands() -> impl Strategy<Value = Vec<Command>> {
    let text = prop::collection::vec(any::<char>(), 0..48)
        .prop_map(|chars| chars.into_iter().collect::<String>());
    prop::collection::vec(
        prop_oneof![
            3 => (text.clone(), any::<bool>()).prop_map(|(s, c)| Command::Append(s, c)),
            3 => (text.clone(), 1..4usize, 0..4usize).prop_map(|(s, n, c)| Command::Batch(s, n, c)),
            4 => (prop_oneof![0..24usize, Just(usize::MAX)], text)
                .prop_map(|(n, s)| Command::Compact(n, s)),
            1 => Just(Command::Restore),
        ],
        1..40,
    )
}

// Only observable roles, text and call IDs. Groups are indivisible settled turns;
// this model does not use production boundary selection or Message, MessageData DTO conversion.
#[derive(Clone, Debug, PartialEq)]
struct Observation(&'static str, String, Vec<String>);

fn observe(messages: &[Message]) -> Vec<Observation> {
    messages
        .iter()
        .map(|message| match message.as_ref() {
            MessageData::User { text } => Observation("user", text.clone(), vec![]),
            MessageData::Context { text } => Observation("context", text.clone(), vec![]),
            MessageData::Assistant { text, calls, .. } => Observation(
                "assistant",
                text.clone(),
                calls.iter().map(|c| c.id.clone()).collect(),
            ),
            MessageData::Tool {
                call_id, result, ..
            } => Observation("tool", result.text_content(), vec![call_id.clone()]),
            MessageData::ToolContext { context } => {
                Observation("notice", context.id.clone(), vec![])
            }
            _ => unreachable!(),
        })
        .collect()
}

fn append_batch(
    messages: &mut Vec<Message>,
    step: usize,
    text: &str,
    count: usize,
) -> Vec<Observation> {
    let ids: Vec<_> = (0..count).map(|i| format!("call-{step}-{i}")).collect();
    messages.push(
        Message::try_new(MessageData::Assistant {
            text: text.into(),
            replay: None,
            reasoning: None,
            calls: ids
                .iter()
                .map(|id| ToolCall::try_call(id, "read", json!({})).unwrap())
                .collect(),
        })
        .expect("valid message"),
    );
    let mut group = vec![Observation("assistant", text.into(), ids.clone())];
    for id in ids {
        messages.push(
            Message::try_new(MessageData::Tool {
                call_id: id.clone(),
                result: ToolResult::text(text),
                read_only: true,
            })
            .expect("valid message"),
        );
        group.push(Observation("tool", text.into(), vec![id]));
    }
    group
}

fn model_compact(groups: &mut Vec<Vec<Observation>>, target: usize, summary: &str) {
    if groups.iter().map(Vec::len).sum::<usize>() <= target {
        return;
    }
    let mut capacity = target.saturating_sub(1);
    let mut retained = vec![];
    for group in groups.iter().rev() {
        if group.len() > capacity {
            break;
        }
        capacity -= group.len();
        retained.push(group.clone());
    }
    retained.reverse();
    *groups = vec![vec![Observation(
        "context",
        format!("{PREFIX}{summary}"),
        vec![],
    )]];
    groups.extend(retained);
}

fn notice(id: &str) -> Message {
    let context = ToolContext::try_new(ToolContextData {
        id: id.into(),
        content: vec![json!({"type":"text","text":id})],
        source: json!({"kind":"example"}),
    })
    .unwrap();
    Message::try_new(MessageData::ToolContext { context }).unwrap()
}

fn identities(messages: &[Message]) -> Vec<(String, ToolResultIdentity)> {
    messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::Tool {
                call_id, result, ..
            } => Some((call_id.clone(), result.identity())),
            _ => None,
        })
        .collect()
}

fn compacted_messages(messages: &[Message], target: usize, summary: &str) -> Vec<Message> {
    Compaction::plan(messages, target)
        .map(|plan| plan.with_summary(summary))
        .unwrap_or_else(|| messages.to_vec())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn compaction_matches_group_model_after_every_operation(sequence in commands()) {
        let mut messages = vec![];
        let mut groups = vec![];
        for (step, command) in sequence.into_iter().enumerate() {
            match command {
                Command::Append(text, context) => {
                    groups.push(vec![Observation(if context { "context" } else { "user" }, text.clone(), vec![])]);
                    messages.push(if context { Message::try_new(MessageData::Context { text }).expect("valid message") } else { Message::try_new(MessageData::User { text }).expect("valid message") });
                }
                Command::Batch(text, count, notices) => {
                    let mut group = append_batch(&mut messages, step, &text, count);
                    for n in 0..notices {
                        let id = format!("notice-{step}-{n}");
                        messages.push(notice(&id));
                        group.push(Observation("notice", id, vec![]));
                    }
                    groups.push(group);
                }
                Command::Compact(target, summary) => {
                    let before = serde_json::to_vec(&messages).unwrap();
                    let before_ids = identities(&messages);
                    let candidate = compacted_messages(&messages, target, &summary);
                    prop_assert_eq!(serde_json::to_vec(&messages).unwrap(), before);
                    prop_assert_eq!(identities(&messages), before_ids.clone());
                    model_compact(&mut groups, target, &summary);
                    let expected: Vec<_> = groups.iter().flatten().cloned().collect();
                    prop_assert_eq!(observe(&candidate), expected);
                    compact_messages(&mut messages, target, &summary);
                    prop_assert_eq!(serde_json::to_vec(&messages).unwrap(), serde_json::to_vec(&candidate).unwrap());
                    for (id, identity) in identities(&messages) {
                        prop_assert!(before_ids.contains(&(id, identity)));
                    }
                    for (id, identity) in identities(&candidate) {
                        prop_assert!(before_ids.contains(&(id, identity)));
                    }
                }
                Command::Restore => {
                    let wire = serde_json::to_vec(&messages).unwrap();
                    messages = serde_json::from_slice(&wire).unwrap();
                    prop_assert_eq!(serde_json::to_vec(&messages).unwrap(), wire);
                }
            }
            prop_assert!(validate_messages(&messages, false).is_ok(), "step {}", step);
            let expected: Vec<_> = groups.iter().flatten().cloned().collect();
            prop_assert_eq!(observe(&messages), expected, "step {}", step);
        }
    }
}

#[test]
fn boundary_targets_preserve_complete_batches() {
    for target in (0..=9).chain([usize::MAX]) {
        let mut messages = vec![
            Message::try_new(MessageData::User { text: "old".into() }).expect("valid message"),
        ];
        let mut groups = vec![vec![Observation("user", "old".into(), vec![])]];
        groups.push(append_batch(&mut messages, 0, "文😀", 3));
        for id in ["first", "second"] {
            messages.push(notice(id));
            groups[1].push(Observation("notice", id.into(), vec![]));
        }
        messages.push(
            Message::try_new(MessageData::User {
                text: "recent".into(),
            })
            .expect("valid message"),
        );
        groups.push(vec![Observation("user", "recent".into(), vec![])]);
        model_compact(&mut groups, target, "要約😀");
        let candidate = compacted_messages(&messages, target, "要約😀");
        assert_eq!(
            observe(&candidate),
            groups.into_iter().flatten().collect::<Vec<_>>()
        );
        validate_messages(&candidate, false).unwrap();
    }
}

#[test]
fn only_complete_successful_read_batches_get_extra_space() {
    let old = Message::try_new(MessageData::User { text: "old".into() }).unwrap();
    let mut history = vec![old; 5];
    append_batch(&mut history, 0, "evidence", 2);
    history.push(notice("last"));
    fn retained(history: &[Message], cap: usize, reduce: bool) -> &[Message] {
        Compaction::for_request(history, cap, reduce)
            .unwrap()
            .retained
    }
    assert_eq!(retained(&history, 7, false), &history[5..]);
    assert!(retained(&history, 6, false).is_empty());

    let mut followup = history.clone();
    followup.push(
        Message::try_new(MessageData::User {
            text: "Totals only".into(),
        })
        .unwrap(),
    );
    assert_eq!(retained(&followup, 8, false), &followup[5..]);
    assert_eq!(retained(&followup, 7, false), &followup[9..]);
    assert_eq!(retained(&followup, 8, true), &followup[9..]);

    followup.push(
        Message::try_new(MessageData::SkillCatalog {
            catalog: SkillCatalog::try_from_skills(&[], true).unwrap(),
        })
        .unwrap(),
    );
    assert_eq!(retained(&followup, 9, false), &followup[5..]);
    assert_eq!(retained(&followup, 8, false), &followup[9..]);

    for (read_only, result) in [
        (false, ToolResult::text("saved")),
        (true, ToolResult::error("denied")),
    ] {
        history[6] = Message::try_new(MessageData::Tool {
            call_id: "call-0-0".into(),
            read_only,
            result,
        })
        .unwrap();
        assert!(retained(&history, 7, false).is_empty());
        followup[6] = history[6].clone();
        assert_eq!(retained(&followup, 9, false), &followup[9..]);
    }
}

#[test]
fn a_standalone_context_is_not_a_tool_result() {
    let user = Message::try_new(MessageData::User { text: "old".into() }).unwrap();
    let history = [user, notice("a"), notice("b")];
    let plan = Compaction::plan(&history, 2).unwrap();
    assert_eq!(observe(plan.retained), observe(&history[2..]));
}

#[test]
fn pending_batches_stay_untouched() {
    let mut messages =
        vec![Message::try_new(MessageData::User { text: "old".into() }).expect("valid message")];
    append_batch(&mut messages, 0, "read", 2);
    messages.pop();
    let before = serde_json::to_vec(&messages).unwrap();
    for target in [0, 1, 2, usize::MAX] {
        assert_eq!(
            serde_json::to_vec(&compacted_messages(&messages, target, "summary")).unwrap(),
            before
        );
        compact_messages(&mut messages, target, "summary");
        assert_eq!(serde_json::to_vec(&messages).unwrap(), before);
    }
}

#[test]
fn large_discarded_context_is_not_needed_by_the_candidate() {
    let messages = vec![
        Message::try_new(MessageData::Context {
            text: "x".repeat(32 * 1024 * 1024),
        })
        .expect("valid message"),
        Message::try_new(MessageData::Context { text: "old".into() }).expect("valid message"),
        Message::try_new(MessageData::User {
            text: "recent".into(),
        })
        .expect("valid message"),
    ];
    let candidate = compacted_messages(&messages, 2, "summary");
    assert_eq!(
        observe(&candidate),
        vec![
            Observation("context", format!("{PREFIX}summary"), vec![]),
            Observation("user", "recent".into(), vec![])
        ]
    );
    let MessageData::Context { text } = messages[0].as_ref() else {
        unreachable!()
    };
    assert_eq!(text.len(), 32 * 1024 * 1024);
    assert_eq!(messages.len(), 3);
}

#[test]
fn cached_copy_savings_exclude_protected_results_and_commit_together() {
    let budget = Budget::default();
    let plain = ToolResult::text("字".repeat(10_000)).into_data();
    let mut projected = plain.clone();
    projected.model_text = Some(String::new());
    let mut annotated = plain.clone();
    annotated.content[0]["annotations"] = json!({"audience": ["user"]});
    let mut metadata = plain.clone();
    metadata.meta = Some(json!(null));
    let mut messages = [plain.clone(), projected, annotated, metadata, plain]
        .into_iter()
        .enumerate()
        .map(|(index, data)| {
            Message::try_new(MessageData::Tool {
                call_id: index.to_string(),
                result: ToolResult::try_new(data).unwrap(),
                read_only: true,
            })
            .unwrap()
        })
        .collect::<Vec<_>>();
    let original = identities(&messages);
    // Only one eligible 10k-character result, below the aggregate threshold.
    assert_eq!(prune_cached_copies(&mut messages, &budget, 0..4), 0);
    assert_eq!(identities(&messages), original);
    assert!(prune_cached_copies(&mut messages, &budget, 0..5) >= budget.prune_min_reclaim);
    let updated = identities(&messages);
    assert_ne!(updated[0], original[0]);
    assert_eq!(updated[1..4], original[1..4]);
    assert_ne!(updated[4], original[4]);
}
