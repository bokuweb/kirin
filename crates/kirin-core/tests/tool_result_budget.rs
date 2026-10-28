use kirin_core::*;
use proptest::prelude::*;
use serde_json::{Value, json};

fn data(value: Value, metadata: bool) -> ToolResultData {
    let mut data = ToolResult::text("presentation").into_data();
    if metadata {
        data.meta = Some(value);
    } else {
        data.value = Some(value);
    }
    data
}

#[test]
fn wide_native_array_is_rejected() {
    let value = Value::Array(vec![Value::Null; 1_000_000]);
    assert!(ToolResult::try_new(data(value, false)).is_err());
}

#[test]
fn native_budget_counts_encoded_bytes_at_the_inclusive_boundary() {
    for metadata in [false, true] {
        for bytes in [1_999_999, 2_000_000, 2_000_001] {
            for escaped in [false, true] {
                for shape in 0..3 {
                    let mut value = match shape {
                        0 => json!(""),
                        1 => json!([""]),
                        _ => json!({"\n":""}),
                    };
                    let text_bytes = bytes - serde_json::to_vec(&value).unwrap().len();
                    let mut text = if escaped {
                        "\n".repeat(text_bytes / 2)
                    } else {
                        "a".repeat(text_bytes)
                    };
                    if escaped && text_bytes % 2 == 1 {
                        text.push('a');
                    }
                    match shape {
                        0 => value = json!(text),
                        1 => value[0] = json!(text),
                        _ => value["\n"] = json!(text),
                    }
                    assert_eq!(serde_json::to_vec(&value).unwrap().len(), bytes);
                    let wire = data(value, metadata);
                    assert_eq!(
                        ToolResult::try_new(wire.clone()).is_ok(),
                        bytes <= 2_000_000,
                        "bytes={bytes}, metadata={metadata}, escaped={escaped}, shape={shape}"
                    );
                    assert_eq!(
                        serde_json::from_value::<ToolResult>(serde_json::to_value(wire).unwrap())
                            .is_ok(),
                        bytes <= 2_000_000
                    );
                }
            }
        }
    }
}

fn max_depth(value: &Value) -> usize {
    let mut pending = vec![(value, 0)];
    let mut deepest = 0;
    while let Some((value, depth)) = pending.pop() {
        deepest = deepest.max(depth);
        match value {
            Value::Array(items) => pending.extend(items.iter().map(|v| (v, depth + 1))),
            Value::Object(items) => pending.extend(items.values().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    deepest
}

fn payload() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        "[a-z\n\t\"\\\\文😀]{0,40}".prop_map(Value::String),
    ]
    .prop_recursive(5, 128, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map("[a-z\n\"\\\\]{0,12}", inner, 0..8)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn native_admission_matches_json_limits(mut value in payload(), wrappers in prop::collection::vec(any::<bool>(), 0..70), metadata in any::<bool>()) {
        for array in wrappers {
            value = if array { Value::Array(vec![value]) } else { json!({"item":value}) };
        }
        let expected = max_depth(&value) <= 64 && serde_json::to_vec(&value).unwrap().len() <= 2_000_000;
        let wire = data(value, metadata);
        let admitted = ToolResult::try_new(wire);
        prop_assert_eq!(admitted.is_ok(), expected);
        if let Ok(admitted) = admitted {
            let encoded = serde_json::to_vec(&admitted).unwrap();
            prop_assert_eq!(serde_json::from_slice::<ToolResult>(&encoded).unwrap(), admitted);
        }
    }
}
