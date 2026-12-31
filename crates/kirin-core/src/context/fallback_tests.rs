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

#[test]
fn repeated_failed_summaries_do_not_bury_the_goal_under_nested_labels() {
    let mut history = vec![
        Message::try_new(MessageData::User {
            text: "甲と乙を比較する".into(),
        })
        .unwrap(),
    ];
    let limit = 180;
    let first = fallback_summary(&history, limit);
    for _ in 0..12 {
        history = vec![summary_message(&fallback_summary(&history, limit))];
    }
    assert_eq!(fallback_summary(&history, limit), first);
}

#[test]
fn successive_corrections_keep_the_goal_and_latest_change_in_order() {
    let goal = "Compare fees in EUR.";
    let user = |text| Message::try_new(MessageData::User { text }).unwrap();
    for limit in [128, 179, 300] {
        let mut summary = fallback_summary(&[user(goal.into())], limit);
        for round in 1..=12 {
            let change = format!("締切は{round}日😀");
            let history = [summary_message(&summary), user(change.clone())];
            summary = fallback_summary(&history, limit);
            assert!(summary.chars().count() <= limit);
            assert!(summary.contains(goal), "round {round}: {summary}");
            assert!(summary.contains(&change), "round {round}: {summary}");
            assert_eq!(
                fallback_summary(&[summary_message(&summary)], limit),
                summary
            );
        }
        assert!(summary.find(goal) < summary.find("締切は12日😀"));
    }
}

#[test]
fn failed_summaries_keep_the_latest_change_after_work_has_started() {
    let previous = summary_message("Compare regions A and B.");
    let change = "対象は A と C に変更。送信は不要。";
    let input = Message::try_new(MessageData::User {
        text: change.into(),
    })
    .unwrap();
    let progress = Message::try_new(MessageData::Assistant {
        text: "Work in progress.".into(),
        reasoning: None,
        replay: None,
        calls: vec![],
    })
    .unwrap();
    let history = [previous, input, progress];
    let summary = fallback_summary(&history, 300);
    assert!(summary.contains(change));
    assert!(summary.contains("Compare regions A and B."));
    assert!(summary.ends_with(SUFFIX));
    assert_eq!(fallback_summary(&[summary_message(&summary)], 300), summary);
}

#[test]
fn fallback_keeps_a_bounded_suffix_of_consecutive_updates() {
    let user = |text: &str| Message::try_new(MessageData::User { text: text.into() }).unwrap();
    let history = [
        summary_message("Original goal"),
        user("Older request"),
        user(UNFINISHED_REMINDER),
        user("対象は国内のみ"),
        user("Use EUR 😀"),
        user("Totals only"),
    ];
    for limit in 0..=400 {
        let summary = fallback_summary(&history, limit);
        assert!(summary.chars().count() <= limit);
        assert!(!summary.contains("Older request") && !summary.contains(UNFINISHED_REMINDER));
        if limit >= 100 {
            assert!(summary.contains("Original goal") && summary.contains("Totals only"));
        }
        if limit >= 300 {
            assert!(summary.find("対象は国内のみ").unwrap() < summary.find("Use EUR 😀").unwrap());
            assert!(summary.find("Use EUR 😀").unwrap() < summary.find("Totals only").unwrap());
        }
        assert_eq!(
            fallback_summary(&[summary_message(&summary)], limit),
            summary
        );
    }
}

#[test]
fn recovery_preserves_both_ends_of_a_long_update_and_ignores_the_engine_reminder() {
    let update = format!("修正😀{}送信禁止", "文".repeat(100_000));
    let history = [
        summary_message("Initial goal"),
        Message::try_new(MessageData::User { text: update }).unwrap(),
        Message::try_new(MessageData::Assistant {
            text: "draft".into(),
            reasoning: None,
            replay: None,
            calls: vec![],
        })
        .unwrap(),
        Message::try_new(MessageData::User {
            text: UNFINISHED_REMINDER.into(),
        })
        .unwrap(),
    ];
    for limit in 0..=300 {
        let summary = fallback_summary(&history, limit);
        assert!(summary.chars().count() <= limit);
        assert!(!summary.contains(UNFINISHED_REMINDER));
        if limit >= 120 {
            assert!(
                summary.contains("修正😀") && summary.contains("…") && summary.contains("送信禁止")
            );
            assert!(summary.contains("Initial goal"));
        }
        assert_eq!(
            fallback_summary(&[summary_message(&summary)], limit),
            summary
        );
    }
}

#[test]
fn fallback_retains_the_scope_at_the_end_of_a_long_opening_after_work_starts() {
    let user = |text| Message::try_new(MessageData::User { text }).unwrap();
    let mut history = vec![
        user(format!("Compare {} 日本国内のみ", "😀文".repeat(1000))),
        Message::try_new(MessageData::Assistant {
            text: "Checking records".into(),
            reasoning: None,
            replay: None,
            calls: vec![],
        })
        .unwrap(),
    ];
    for updated in [false, true] {
        if updated {
            history.push(user("Totals only".into()));
        }
        for limit in 0..=400 {
            let summary = fallback_summary(&history, limit);
            assert!(summary.chars().count() <= limit);
            assert_eq!(
                fallback_summary(&[summary_message(&summary)], limit),
                summary
            );
            if limit >= 180 {
                assert!(summary.starts_with(&format!("{PREFIX}Compare ")));
                assert!(summary.contains('…') && summary.contains("日本国内のみ"));
                assert_eq!(summary.ends_with("Totals only"), updated);
            }
        }
    }
}

#[test]
fn recompression_keeps_the_previous_scope_when_a_new_update_needs_space() {
    let body = format!("Compare {} 国内のみ", "😀文".repeat(1000));
    let later = Message::try_new(MessageData::User {
        text: "Totals only".into(),
    })
    .unwrap();
    for label in ["", PREFIX] {
        let saved = summary_message(&format!("{label}{body}"));
        let first = fallback_summary(&[saved], 240);
        let second = fallback_summary(&[summary_message(&first), later.clone()], 240);
        assert!(second.starts_with(&format!("{label}Compare ")));
        assert!(second.contains("国内のみ"));
        assert!(second.ends_with("Totals only"));
        assert_eq!(second.chars().count(), 240);
        assert_eq!(fallback_summary(&[summary_message(&second)], 240), second);
    }
}
