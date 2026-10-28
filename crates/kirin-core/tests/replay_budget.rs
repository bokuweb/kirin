use kirin_core::*;
use proptest::prelude::*;

fn replay(blocks: Vec<ReplayBlockData>) -> AssistantReplayData {
    AssistantReplayData {
        format: "messages".into(),
        model: "probe".into(),
        blocks,
    }
}

fn block(shape: usize, text: String) -> ReplayBlockData {
    match shape {
        0 => ReplayBlockData::Text { text },
        1 => ReplayBlockData::Reasoning {
            text,
            signature: Some("signature".into()),
        },
        2 => ReplayBlockData::Reasoning {
            text: "reasoning".into(),
            signature: Some(text),
        },
        _ => ReplayBlockData::RedactedReasoning { data: text },
    }
}

#[test]
fn oversized_replay_is_rejected_without_an_instance() {
    assert!(
        AssistantReplay::try_new(replay(vec![block(0, "x".repeat(32 * 1024 * 1024))])).is_err()
    );
}

#[test]
fn replay_budget_counts_the_complete_encoded_envelope_at_the_boundary() {
    for bytes in [3_999_999, 4_000_000, 4_000_001] {
        for unit in ["a", "\n", "\u{0000}", "文", "😀"] {
            for shape in 0..4 {
                let overhead = serde_json::to_vec(&replay(vec![block(shape, String::new())]))
                    .unwrap()
                    .len();
                let text_bytes = bytes - overhead;
                let unit_bytes = serde_json::to_vec(unit).unwrap().len() - 2;
                let text = format!(
                    "{}{}",
                    unit.repeat(text_bytes / unit_bytes),
                    "a".repeat(text_bytes % unit_bytes)
                );
                let data = replay(vec![block(shape, text)]);
                let wire = serde_json::to_vec(&data).unwrap();
                assert_eq!(wire.len(), bytes);
                assert_eq!(
                    AssistantReplay::try_new(data).is_ok(),
                    bytes <= 4_000_000,
                    "bytes={bytes}, unit={unit:?}, shape={shape}"
                );
                assert_eq!(
                    serde_json::from_slice::<AssistantReplay>(&wire).is_ok(),
                    bytes <= 4_000_000
                );
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn replay_size_matches_standard_json_encoding(
        parts in prop::collection::vec((0usize..4, prop::collection::vec(any::<char>(), 1..32)), 1..8),
        padding in prop_oneof![0usize..128, 666_580usize..666_700],
    ) {
        let mut blocks: Vec<_> = parts.into_iter()
            .map(|(shape, chars)| block(shape, chars.into_iter().collect()))
            .collect();
        blocks.push(ReplayBlockData::Text { text: "\u{0000}".repeat(padding) });
        blocks.push(ReplayBlockData::ToolCall {
            call: ToolCall::try_call("call", "read", serde_json::json!({"text":"文\n"})).unwrap(),
        });
        let data = replay(blocks);
        let wire = serde_json::to_vec(&data).unwrap();
        let expected = wire.len() <= 4_000_000;
        let admitted = AssistantReplay::try_new(data);
        prop_assert_eq!(admitted.is_ok(), expected);
        prop_assert_eq!(serde_json::from_slice::<AssistantReplay>(&wire).is_ok(), expected);
        if let Ok(value) = admitted {
            prop_assert_eq!(serde_json::to_vec(&value).unwrap(), wire);
        }
    }
}
