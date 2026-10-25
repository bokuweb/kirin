use kirin_spill::{LocalSpillOptions, TokenTextRetention, estimate_text_tokens};
use proptest::prelude::*;
use serde_json::json;

#[test]
fn token_pricing_counts_utf16_and_each_block_frame() {
    for (text, tokens) in [
        ("", 4),
        ("a", 5),
        ("abcd", 5),
        ("abcde", 6),
        ("日本語", 5),
        ("🦀🦀🦀", 6),
    ] {
        assert_eq!(estimate_text_tokens(text), tokens);
    }
    let retained = TokenTextRetention::try_new(&["a".into(), "b".into()], 10).unwrap();
    assert_eq!(retained.head(), &["a"]);
    assert_eq!(retained.tail(), &["b"]);
    assert_eq!(retained.omitted_bytes(), 0);
}

#[test]
fn token_options_are_checked_exclusive_and_roundtrip() {
    let options = LocalSpillOptions::try_new_tokens("spill".into(), 0).unwrap();
    assert_eq!(options.max_inline_tokens(), Some(0));
    assert_eq!(options.max_inline_bytes(), None);
    let wire = serde_json::to_value(&options).unwrap();
    assert_eq!(wire, json!({"directory":"spill", "max_inline_tokens":0}));
    let decoded: LocalSpillOptions = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded.max_inline_tokens(), Some(0));
    for fields in [
        json!({}),
        json!({"max_inline_tokens":-1}),
        json!({"max_inline_tokens":1.5}),
        json!({"max_inline_tokens":"80"}),
        json!({"max_inline_tokens":9007199254740992u64}),
        json!({"max_inline_bytes":640,"max_inline_tokens":80}),
        json!({"max_inline_tokens":null}),
        json!({"max_inline_tokens":80,"unchecked":true}),
    ] {
        let mut wire = fields;
        wire["directory"] = json!("spill");
        assert!(
            serde_json::from_value::<LocalSpillOptions>(wire.clone()).is_err(),
            "{wire}"
        );
    }
    assert!(LocalSpillOptions::try_new_tokens("spill".into(), 9007199254740992).is_err());
    assert!(TokenTextRetention::try_new(&[], u64::MAX).is_err());
}

#[test]
fn actual_pinned_token_cases() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/deepseek_token_retention.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let blocks: Vec<String> = case["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().into())
            .collect();
        assert_eq!(
            blocks.iter().map(|s| estimate_text_tokens(s)).sum::<u64>(),
            case["estimated_tokens"].as_u64().unwrap(),
            "{case}"
        );
        let retained =
            TokenTextRetention::try_new(&blocks, case["budget"].as_u64().unwrap()).unwrap();
        assert_eq!(
            serde_json::to_value(retained.head()).unwrap(),
            case["head"],
            "{case}"
        );
        assert_eq!(
            serde_json::to_value(retained.tail()).unwrap(),
            case["tail"],
            "{case}"
        );
        assert_eq!(
            retained.omitted_bytes(),
            case["omitted_bytes"].as_u64().unwrap() as usize,
            "{case}"
        );
    }
}

// A scalar-wise oracle that reprices each candidate instead of inverting density.
fn price(text: &str) -> u64 {
    let units: u64 = text
        .chars()
        .map(|ch| if u32::from(ch) > 0xffff { 2 } else { 1 })
        .sum();
    units.div_ceil(4) + 4
}
fn end(text: &str, budget: u64, tail: bool) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    if tail {
        chars.reverse();
    }
    let mut selected = Vec::new();
    for ch in chars {
        let mut candidate = selected.clone();
        candidate.push(ch);
        let text: String = candidate.iter().collect();
        if price(&text) > budget {
            break;
        }
        selected = candidate;
    }
    if tail {
        selected.reverse();
    }
    selected.iter().collect()
}
fn model(blocks: &[String], cap: u64) -> (Vec<String>, Vec<String>, usize) {
    let mut remaining = blocks.to_vec();
    let mut head = vec![];
    let mut budget = cap.div_ceil(2);
    while let Some(block) = remaining.first() {
        if price(block) <= budget {
            budget -= price(block);
            head.push(remaining.remove(0));
        } else {
            let text = end(block, budget, false);
            remaining[0] = block[text.len()..].into();
            if !text.is_empty() {
                head.push(text);
            }
            break;
        }
    }
    let mut tail = vec![];
    budget = cap / 2;
    while let Some(block) = remaining.last() {
        if price(block) <= budget {
            budget -= price(block);
            tail.push(remaining.pop().unwrap());
        } else {
            let text = end(block, budget, true);
            if !text.is_empty() {
                tail.push(text);
            }
            break;
        }
    }
    tail.reverse();
    let kept: usize = head.iter().chain(&tail).map(String::len).sum();
    (
        head,
        tail,
        blocks.iter().map(String::len).sum::<usize>() - kept,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn token_retention_matches_independent_scalar_model(
        blocks in proptest::collection::vec(proptest::collection::vec(any::<char>(), 0..80).prop_map(|cs| cs.into_iter().collect::<String>()), 0..10),
        cap in 0u64..250,
    ) {
        let actual = TokenTextRetention::try_new(&blocks, cap).unwrap();
        let (head, tail, omitted) = model(&blocks, cap);
        prop_assert_eq!(actual.head(), &head);
        prop_assert_eq!(actual.tail(), &tail);
        prop_assert_eq!(actual.omitted_bytes(), omitted);
        prop_assert!(actual.head().iter().chain(actual.tail()).map(|s| price(s)).sum::<u64>() <= cap);
    }
}
