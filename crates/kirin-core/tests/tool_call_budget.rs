use kirin_core::*;
use proptest::prelude::*;
use serde_json::{Value, json};

#[test]
fn oversized_argument_is_rejected_without_an_instance() {
    let arguments = json!({"text":"x".repeat(32 * 1024 * 1024)});
    assert!(ToolCall::try_call("call", "read", arguments).is_err());
}

#[test]
fn argument_budget_counts_encoded_bytes_at_the_inclusive_boundary() {
    for bytes in [999_999, 1_000_000, 1_000_001] {
        for unit in ["a", "\n", "\u{0000}", "文", "😀"] {
            for shape in 0..3 {
                let mut arguments = match shape {
                    0 => json!({"text":""}),
                    1 => json!({"items":[""]}),
                    _ => json!({"\n":""}),
                };
                let text_bytes = bytes - serde_json::to_vec(&arguments).unwrap().len();
                let unit_bytes = serde_json::to_vec(unit).unwrap().len() - 2;
                let text = format!(
                    "{}{}",
                    unit.repeat(text_bytes / unit_bytes),
                    "a".repeat(text_bytes % unit_bytes)
                );
                match shape {
                    0 => arguments["text"] = json!(text),
                    1 => arguments["items"][0] = json!(text),
                    _ => arguments["\n"] = json!(text),
                }
                assert_eq!(serde_json::to_vec(&arguments).unwrap().len(), bytes);
                let data = ToolCallData {
                    id: "call".into(),
                    name: "read".into(),
                    arguments,
                };
                assert_eq!(
                    ToolCall::try_new(data.clone()).is_ok(),
                    bytes <= 1_000_000,
                    "bytes={bytes}, unit={unit:?}, shape={shape}"
                );
                assert_eq!(
                    serde_json::from_value::<ToolCall>(serde_json::to_value(data).unwrap()).is_ok(),
                    bytes <= 1_000_000
                );
            }
        }
    }
}

fn payload() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        prop::collection::vec(any::<char>(), 0..32)
            .prop_map(|chars| Value::String(chars.into_iter().collect())),
    ]
    .prop_recursive(4, 96, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map("[a-z\n]{0,8}", inner, 0..8)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn argument_size_matches_standard_json_encoding(value in payload(), padding in prop_oneof![0usize..128, 166_640usize..166_680]) {
        let arguments = json!({"value":value, "padding":"\u{0000}".repeat(padding)});
        let expected = serde_json::to_vec(&arguments).unwrap().len() <= 1_000_000;
        let admitted = ToolCall::try_call("call", "read", arguments);
        prop_assert_eq!(admitted.is_ok(), expected);
        if let Ok(call) = admitted {
            prop_assert_eq!(serde_json::from_slice::<ToolCall>(&serde_json::to_vec(&call).unwrap()).unwrap(), call);
        }
    }
}
