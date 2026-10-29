use super::*;
use proptest::prelude::*;

const PREFIX: &str = "Original request / retained context: ";
const SUFFIX: &str = "\nEarlier details omitted. Re-read external state for evidence; consult task state and verification obligations.";

// Legacy, unbounded construction is the compatibility oracle only in tests.
fn expected(original: &str, limit: usize) -> String {
    format!("{PREFIX}{original}{SUFFIX}")
        .chars()
        .take(limit)
        .collect()
}

#[test]
fn fallback_preserves_legacy_text_at_every_unicode_boundary() {
    for original in ["", "ASCII", "文😀e\u{301}\n\0"] {
        let messages = vec![
            Message::try_new(MessageData::User {
                text: original.into(),
            })
            .expect("valid message"),
        ];
        let len = format!("{PREFIX}{original}{SUFFIX}").chars().count();
        for limit in (0..=len + 1).chain([usize::MAX]) {
            assert_eq!(
                fallback_summary(&messages, limit),
                expected(original, limit)
            );
        }
    }
}

#[test]
fn fallback_selects_the_first_user_or_context_even_when_empty() {
    let ignored = Message::try_new(MessageData::Assistant {
        text: "DO_NOT_RETAIN".into(),
        calls: vec![],
        reasoning: None,
        replay: None,
    })
    .expect("valid message");
    for messages in [
        vec![],
        vec![ignored.clone()],
        vec![
            ignored.clone(),
            Message::try_new(MessageData::Context {
                text: String::new(),
            })
            .expect("valid message"),
            Message::try_new(MessageData::User {
                text: "later".into(),
            })
            .expect("valid message"),
        ],
    ] {
        assert_eq!(
            fallback_summary(&messages, usize::MAX),
            expected("", usize::MAX)
        );
    }
    for first in [
        Message::try_new(MessageData::Context {
            text: "retained".into(),
        })
        .expect("valid message"),
        Message::try_new(MessageData::User {
            text: "retained".into(),
        })
        .expect("valid message"),
    ] {
        let messages = vec![
            ignored.clone(),
            first,
            Message::try_new(MessageData::User {
                text: "later".into(),
            })
            .expect("valid message"),
        ];
        assert_eq!(
            fallback_summary(&messages, usize::MAX),
            expected("retained", usize::MAX)
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn bounded_fallback_matches_the_legacy_unicode_prefix(
        chars in prop::collection::vec(any::<char>(), 0..512),
        context in any::<bool>(),
        limit in prop_oneof![0..700usize, Just(usize::MAX)],
    ) {
        let original: String = chars.into_iter().collect();
        let message = if context { Message::try_new(MessageData::Context { text: original.clone() }).expect("valid message") }
            else { Message::try_new(MessageData::User { text: original.clone() }).expect("valid message") };
        let messages = vec![message, Message::try_new(MessageData::User { text: "later".into() }).expect("valid message")];
        let before = serde_json::to_vec(&messages).unwrap();
        let actual = fallback_summary(&messages, limit);
        prop_assert_eq!(&actual, &expected(&original, limit));
        prop_assert!(actual.chars().count() <= limit);
        prop_assert_eq!(serde_json::to_vec(&messages).unwrap(), before);
    }
}

#[test]
fn a_large_original_request_only_needs_a_short_fallback() {
    let messages = vec![
        Message::try_new(MessageData::User {
            text: "x".repeat(32 * 1024 * 1024),
        })
        .expect("valid message"),
    ];
    let summary = fallback_summary(&messages, 128);
    assert_eq!(
        summary,
        format!("{PREFIX}{}", "x".repeat(128 - PREFIX.len()))
    );
    assert!(
        matches!(messages[0].as_ref(), MessageData::User { text } if text.len() == 32 * 1024 * 1024)
    );
}
