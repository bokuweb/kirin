use kirin_model::decode_response;
use proptest::prelude::*;
use serde_json::{Value, json};

fn response(usage: Value) -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"answer"}}],"usage":usage})
}

#[test]
fn cache_aliases_and_nullable_buckets_preserve_known_and_unknown_counts() {
    let base = json!({"prompt_tokens":10,"completion_tokens":6,"total_tokens":16});
    for variant in 0..7 {
        let mut usage = base.clone();
        let mut expected = json!({"inputTokens":10,"outputTokens":6,"totalTokens":16});
        match variant {
            0 => {
                usage["prompt_cache_hit_tokens"] = json!(4);
                usage["prompt_cache_miss_tokens"] = json!(6);
                expected["cacheReadTokens"] = json!(4);
            }
            1 => {
                usage["prompt_tokens_details"] = json!({"cached_tokens":4,"cache_write_tokens":2});
                usage["prompt_cache_hit_tokens"] = json!(4);
                usage["prompt_cache_miss_tokens"] = json!(6);
                usage["completion_tokens_details"] = json!({"reasoning_tokens":3});
                expected["cacheReadTokens"] = json!(4);
                expected["cacheWriteTokens"] = json!(2);
                expected["reasoningTokens"] = json!(3);
            }
            2 => {
                usage["prompt_tokens_details"] =
                    json!({"cached_tokens":null,"cache_write_tokens":null});
                usage["completion_tokens_details"] = json!({"reasoning_tokens":null});
                usage["prompt_cache_hit_tokens"] = Value::Null;
                usage["prompt_cache_miss_tokens"] = Value::Null;
            }
            3 => {
                usage["prompt_cache_miss_tokens"] = json!(10);
                // A miss does not establish a write or an inferred cache hit.
            }
            4 => {
                usage["prompt_tokens_details"] = json!({"cached_tokens":0,"cache_write_tokens":0});
                usage["completion_tokens_details"] = json!({"reasoning_tokens":0});
                usage["prompt_cache_hit_tokens"] = json!(0);
                usage["prompt_cache_miss_tokens"] = json!(10);
                expected["cacheReadTokens"] = json!(0);
                expected["cacheWriteTokens"] = json!(0);
                expected["reasoningTokens"] = json!(0);
            }
            _ => {
                usage["prompt_tokens_details"] =
                    json!({"cached_tokens":if variant == 5 { Value::Null } else { json!(4) }});
                usage["prompt_cache_hit_tokens"] =
                    if variant == 5 { json!(4) } else { Value::Null };
                usage["prompt_cache_miss_tokens"] = json!(6);
                expected["cacheReadTokens"] = json!(4);
            }
        }
        let result = decode_response(response(usage.clone())).unwrap();
        assert_eq!(
            serde_json::to_value(result.usage.as_ref().unwrap()).unwrap(),
            expected,
            "{usage}"
        );
    }
}

#[test]
fn malformed_or_contradictory_cache_counters_are_rejected() {
    let base = json!({"prompt_tokens":10,"completion_tokens":6});
    let patches = [
        json!({"prompt_cache_hit_tokens":-1}),
        json!({"prompt_cache_hit_tokens":11}),
        json!({"prompt_cache_miss_tokens":11}),
        json!({"prompt_cache_miss_tokens":"6"}),
        json!({"prompt_cache_hit_tokens":4,"prompt_cache_miss_tokens":7}),
        json!({"prompt_tokens_details":{"cached_tokens":4},"prompt_cache_miss_tokens":7}),
        json!({"prompt_cache_hit_tokens":5,"prompt_tokens_details":{"cached_tokens":4}}),
        json!({"prompt_cache_hit_tokens":4,"prompt_tokens_details":{"cached_tokens":false}}),
        json!({"prompt_cache_hit_tokens":false,"prompt_tokens_details":{"cached_tokens":4}}),
        json!({"prompt_tokens_details":{"cache_write_tokens":-1}}),
        json!({"prompt_tokens_details":{"cache_write_tokens":"2"}}),
        json!({"prompt_tokens_details":{"cache_write_tokens":[]}}),
        json!({"prompt_tokens":u64::MAX,"prompt_cache_hit_tokens":u64::MAX,"prompt_cache_miss_tokens":1}),
    ];
    for patch in patches {
        let mut usage = base.clone();
        usage
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(decode_response(response(usage.clone())).is_err(), "{usage}");
    }
}

#[test]
fn known_usage_counts_obey_chat_completion_relationships() {
    let base = json!({"prompt_tokens":10,"completion_tokens":6});
    for patch in [
        json!({"total_tokens":15}),
        json!({"total_tokens":17}),
        json!({"prompt_tokens_details":{"cached_tokens":11}}),
        json!({"prompt_tokens_details":{"cache_write_tokens":11}}),
        json!({"completion_tokens_details":{"reasoning_tokens":7}}),
        json!({"prompt_tokens":u64::MAX,"completion_tokens":1,"total_tokens":u64::MAX}),
    ] {
        let mut usage = base.clone();
        usage
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(decode_response(response(usage.clone())).is_err(), "{usage}");
    }
    // The contract does not establish that reads and writes are disjoint.
    let valid = json!({"prompt_tokens":10,"completion_tokens":6,"total_tokens":16,
        "prompt_tokens_details":{"cached_tokens":10,"cache_write_tokens":10},
        "completion_tokens_details":{"reasoning_tokens":6}});
    let decoded = decode_response(response(valid)).unwrap();
    let counts = decoded.usage.as_ref().unwrap();
    assert_eq!(counts.cache_read_tokens, Some(10));
    assert_eq!(counts.cache_write_tokens, Some(10));
    assert_eq!(counts.reasoning_tokens, Some(6));
    // With no supplied total there is no inferred sum to overflow.
    let decoded = decode_response(response(
        json!({"prompt_tokens":u64::MAX,"completion_tokens":1}),
    ))
    .unwrap();
    assert_eq!(decoded.usage.as_ref().unwrap().total_tokens, None);
    let decoded = decode_response(response(
        json!({"prompt_tokens":u64::MAX,"completion_tokens":0,"total_tokens":u64::MAX}),
    ))
    .unwrap();
    assert_eq!(decoded.usage.as_ref().unwrap().total_tokens, Some(u64::MAX));
}

#[test]
fn maximum_input_count_does_not_overflow_cache_partition() {
    let result = decode_response(response(
        json!({"prompt_tokens":u64::MAX,"completion_tokens":0,
        "prompt_cache_hit_tokens":u64::MAX,"prompt_cache_miss_tokens":0}),
    ))
    .unwrap();
    let usage = result.usage.as_ref().unwrap();
    assert_eq!(usage.cache_read_tokens, Some(u64::MAX));
    assert_eq!(usage.total_tokens, None);
    assert_eq!(usage.cache_write_tokens, None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn cache_wire_representations_agree_with_logical_counts(
        hit in 0u64..1_000_000,
        miss in 0u64..1_000_000,
        output in 0u64..1_000_000,
        write in prop::option::of(0u64..1_000_000),
        reasoning in prop::option::of(0u64..1_000_000),
        layout in 0u8..3,
    ) {
        let input = hit + miss;
        let write = write.map(|n| n.min(input));
        let reasoning = reasoning.map(|n| n.min(output));
        let mut usage = json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":input+output,
            "prompt_tokens_details":{"cache_write_tokens":write},"completion_tokens_details":{"reasoning_tokens":reasoning}});
        if layout != 0 { usage["prompt_tokens_details"]["cached_tokens"] = json!(hit); }
        if layout != 1 {
            usage["prompt_cache_hit_tokens"] = json!(hit);
            usage["prompt_cache_miss_tokens"] = json!(miss);
        }
        let decoded = decode_response(response(usage.clone())).unwrap();
        let counts = decoded.usage.as_ref().unwrap();
        prop_assert_eq!(counts.input_tokens, input);
        prop_assert_eq!(counts.output_tokens, output);
        prop_assert_eq!(counts.total_tokens, Some(input + output));
        prop_assert_eq!(counts.cache_read_tokens, Some(hit));
        prop_assert_eq!(counts.cache_write_tokens, write);
        prop_assert_eq!(counts.reasoning_tokens, reasoning);
        for patch in [
            json!({"total_tokens":input + output + 1}),
            json!({"prompt_tokens_details":{"cached_tokens":input + 1},"prompt_cache_hit_tokens":null,"prompt_cache_miss_tokens":null}),
            json!({"prompt_tokens_details":{"cache_write_tokens":input + 1}}),
            json!({"completion_tokens_details":{"reasoning_tokens":output + 1}}),
        ] {
            let mut malformed = usage.clone();
            malformed.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
            prop_assert!(decode_response(response(malformed)).is_err());
        }
        if layout != 1 {
            usage["prompt_cache_miss_tokens"] = json!(miss + 1);
            prop_assert!(decode_response(response(usage)).is_err());
        }
    }
}
