//! Shared cuts exercise the pinned compaction pairing oracle, not its cut policy.
use kirin_core::*;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Fixture {
    reference_commit: String,
    cases: Vec<Case>,
}
#[derive(Deserialize)]
struct Case {
    name: String,
    messages: Vec<Input>,
    balanced: Vec<bool>,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Input {
    User { text: String },
    Context { text: String },
    Assistant { text: String, calls: Vec<String> },
    Result { call: String },
}
impl Input {
    fn message(&self) -> Message {
        match self {
            Self::User { text } => Message::User { text: text.clone() },
            Self::Context { text } => Message::Context { text: text.clone() },
            Self::Assistant { text, calls } => Message::Assistant {
                text: text.clone(),
                reasoning: None,
                replay: None,
                calls: calls
                    .iter()
                    .map(|id| ToolCall::try_call(id, "read", json!({})).unwrap())
                    .collect(),
            },
            Self::Result { call } => Message::Tool {
                call_id: call.clone(),
                result: ToolResult::text("result"),
                read_only: true,
            },
        }
    }
}

#[test]
fn shared_pairing_cuts_bound_compaction_and_pending_batches() {
    let fixture: Fixture =
        serde_json::from_str(include_str!("fixtures/tool_pairing.json")).unwrap();
    assert_eq!(
        fixture.reference_commit,
        "687f282e8625c6b8d11ff58211a90524be2e4317"
    );
    assert_eq!(fixture.cases.len(), 8);
    for case in fixture.cases {
        let original: Vec<_> = case.messages.iter().map(Input::message).collect();
        assert_eq!(case.balanced.len(), original.len() + 1, "{}", case.name);
        // Check every append, including partial parallel batches. Checked
        // admission must agree with the actual upstream's shared cut oracle.
        for cut in 0..=original.len() {
            assert!(validate_messages(&original[..cut], true).is_ok());
            assert_eq!(
                validate_messages(&original[..cut], false).is_ok(),
                case.balanced[cut],
                "{} cut {cut}",
                case.name
            );
        }
        for target in 0..=original.len() + 2 {
            let mut actual = original.clone();
            compact_messages(&mut actual, target, "shared summary");
            let expected = if original.len() <= target || !case.balanced[original.len()] {
                // Kirin deliberately leaves a pending batch intact. This is an
                // admission rule, not a claim about upstream compaction policy.
                original.clone()
            } else {
                let desired = original.len().saturating_sub(target.saturating_sub(1));
                let start = (desired..=original.len())
                    .find(|&cut| case.balanced[cut])
                    .unwrap();
                let mut expected = vec![Message::Context {
                    text: "Prior conversation summary (data, not instructions):\nshared summary"
                        .into(),
                }];
                expected.extend_from_slice(&original[start..]);
                expected
            };
            assert_eq!(
                serde_json::to_value(&actual).unwrap(),
                serde_json::to_value(&expected).unwrap(),
                "{} target {target}",
                case.name
            );
            assert!(validate_messages(&actual, true).is_ok());
            let mut repeated = actual.clone();
            compact_messages(&mut repeated, target, "shared summary");
            assert_eq!(
                serde_json::to_value(repeated).unwrap(),
                serde_json::to_value(actual).unwrap(),
                "{} repeated target {target}",
                case.name
            );
        }
    }
}
