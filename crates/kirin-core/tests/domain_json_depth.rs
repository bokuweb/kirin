use kirin_core::*;
use kirin_store::FileStore;
use serde_json::{Value, json};

fn nested(depth: usize, arrays: bool) -> Value {
    (0..depth).fold(Value::Null, |value, _| {
        if arrays {
            Value::Array(vec![value])
        } else {
            json!({"child": value})
        }
    })
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Call,
    VerificationArguments,
    VerificationExpected,
    PendingArguments,
    PendingResult,
    InputSchema,
    OutputSchema,
    CheckpointExtension,
    RunExtension,
}
const FIELDS: [Field; 9] = [
    Field::Call,
    Field::VerificationArguments,
    Field::VerificationExpected,
    Field::PendingArguments,
    Field::PendingResult,
    Field::InputSchema,
    Field::OutputSchema,
    Field::CheckpointExtension,
    Field::RunExtension,
];

fn verification() -> Value {
    json!({"tool":"read","arguments":{},"expected":{"":null}})
}

impl Field {
    fn wire(self, payload: Value) -> Value {
        match self {
            Self::Call => json!({"id":"call","name":"read","arguments":payload}),
            Self::VerificationArguments | Self::VerificationExpected => {
                let mut wire = verification();
                match self {
                    Self::VerificationArguments => wire["arguments"] = payload,
                    _ => wire["expected"][""] = payload,
                }
                wire
            }
            Self::PendingArguments | Self::PendingResult => {
                let mut wire = json!({"mutation_id":"call","verification":verification(),"arguments":{},"result":null});
                wire[match self {
                    Self::PendingArguments => "arguments",
                    _ => "result",
                }] = payload;
                wire
            }
            Self::InputSchema | Self::OutputSchema => {
                let mut wire = json!({"name":"read","input_schema":{"type":"object"},"policy":{"kind":"read_only"}});
                // Replace the object root without adding another nesting level.
                wire[match self {
                    Self::InputSchema => "input_schema",
                    _ => "output_schema",
                }] = json!({"type":"object","default":payload["child"]});
                wire
            }
            Self::CheckpointExtension => json!({"extensions":{"host":payload}}),
            Self::RunExtension => {
                json!({"output":"","termination":"interrupted","revision":0,"progress":Progress::default(),"pending":[],"task":null,"extensions":{"host":payload}})
            }
        }
    }

    fn construct(self, wire: Value) -> Option<Value> {
        macro_rules! admit {
            ($instance:ident, $data:ident) => {
                $instance::try_new(serde_json::from_value::<$data>(wire).unwrap())
                    .ok()
                    .map(|value| serde_json::to_value(value).unwrap())
            };
        }
        match self {
            Self::Call => admit!(ToolCall, ToolCallData),
            Self::VerificationArguments | Self::VerificationExpected => {
                admit!(Verification, VerificationData)
            }
            Self::PendingArguments | Self::PendingResult => {
                admit!(PendingVerification, PendingVerificationData)
            }
            Self::InputSchema | Self::OutputSchema => admit!(ToolSpec, ToolSpecData),
            Self::CheckpointExtension => admit!(Checkpoint, CheckpointData),
            Self::RunExtension => admit!(RunResult, RunResultData),
        }
    }

    fn decode(self, wire: &[u8]) -> Option<Value> {
        macro_rules! decode {
            ($instance:ident) => {
                serde_json::from_slice::<$instance>(wire)
                    .ok()
                    .map(|value| serde_json::to_value(value).unwrap())
            };
        }
        match self {
            Self::Call => decode!(ToolCall),
            Self::VerificationArguments | Self::VerificationExpected => decode!(Verification),
            Self::PendingArguments | Self::PendingResult => decode!(PendingVerification),
            Self::InputSchema | Self::OutputSchema => decode!(ToolSpec),
            Self::CheckpointExtension => decode!(Checkpoint),
            Self::RunExtension => decode!(RunResult),
        }
    }
}

#[test]
fn constructors_reject_deep_domain_payloads() {
    let mut accepted = vec![];
    for field in FIELDS {
        for arrays in [false, true] {
            for depth in [65, 128, 256] {
                let payload = json!({"child":nested(depth - 1, arrays)});
                if field.construct(field.wire(payload)).is_some() {
                    accepted.push((field, depth, arrays));
                }
            }
        }
    }
    assert!(accepted.is_empty(), "accepted deep payloads: {accepted:?}");
}

#[test]
fn deserialization_checks_every_domain_payload() {
    let mut accepted = vec![];
    for field in FIELDS {
        for arrays in [false, true] {
            let wire = field.wire(json!({"child":nested(64, arrays)}));
            if field.decode(&serde_json::to_vec(&wire).unwrap()).is_some() {
                accepted.push((field, arrays));
            }
        }
    }
    assert!(accepted.is_empty(), "decoded deep payloads: {accepted:?}");
}

#[test]
fn inclusive_depth_boundary_round_trips_for_every_domain_payload() {
    for field in FIELDS {
        for arrays in [false, true] {
            let wire = field.wire(json!({"child":nested(63, arrays)}));
            let admitted = field.construct(wire).expect("depth 64 is valid");
            assert_eq!(
                field.decode(&serde_json::to_vec(&admitted).unwrap()),
                Some(admitted),
                "{field:?}, arrays={arrays}"
            );
        }
    }
}

#[tokio::test]
async fn depth_boundary_remains_readable_in_a_durable_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let payload = json!({"child":nested(63, false)});
    let verification = Verification::try_new(VerificationData {
        tool: "read".into(),
        arguments: payload.clone(),
        expected: [("".into(), payload.clone())].into(),
    })
    .unwrap();
    let checkpoint = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Assistant {
                text: String::new(),
                calls: vec![ToolCall::try_call("call", "write", payload.clone()).unwrap()],
                reasoning: None,
                replay: None,
            })
            .expect("valid message"),
            Message::try_new(MessageData::Tool {
                call_id: "call".into(),
                result: ToolResult::text("done"),
                read_only: false,
            })
            .expect("valid message"),
        ],
        verifications: vec![
            PendingVerification::try_new(PendingVerificationData {
                mutation_id: "call".into(),
                verification,
                arguments: payload.clone(),
                result: Some(payload.clone()),
            })
            .unwrap(),
        ],
        extensions: [("host".into(), payload)].into(),
        ..Default::default()
    })
    .unwrap();
    let key = digest("depth-boundary");
    let store = FileStore::try_new(dir.path()).unwrap();
    store.save(&key, 0, &checkpoint).await.unwrap();
    drop(store);
    let reopened = FileStore::try_new(dir.path())
        .unwrap()
        .load(&key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reopened.messages, checkpoint.messages);
    assert_eq!(reopened.verifications, checkpoint.verifications);
    assert_eq!(reopened.extensions, checkpoint.extensions);
}

#[test]
fn existing_byte_limits_and_large_legacy_payloads_are_preserved() {
    let payload = json!({"child":"文😀".repeat(300_000)});
    for field in FIELDS {
        let admitted = field.construct(field.wire(payload.clone()));
        assert_eq!(
            admitted.is_some(),
            !matches!(field, Field::Call),
            "{field:?}"
        );
        if let Some(admitted) = admitted {
            assert_eq!(
                field.decode(&serde_json::to_vec(&admitted).unwrap()),
                Some(admitted)
            );
        }
    }
    assert!(ToolCall::try_call("call", "read", json!({"text":"x".repeat(999_000)})).is_ok());
    assert!(ToolCall::try_call("call", "read", json!({"text":"x".repeat(1_000_000)})).is_err());
}

#[test]
fn recursive_schema_keywords_are_bounded_before_schema_compilation() {
    for depth in [64, 65, 128, 256] {
        let schema = (1..depth).fold(json!(true), |schema, _| json!({"not":schema}));
        let schema = json!({"type":"object","not":schema});
        assert_eq!(ToolSpec::try_read("read", schema).is_ok(), depth == 64);
    }
}

#[test]
fn raw_argument_validation_rejects_deep_values() {
    let tool = ToolSpec::try_read("read", json!({"type":"object"})).unwrap();
    for depth in [64, 65, 128, 256] {
        let args = json!({"child":nested(depth - 1, false)});
        assert_eq!(validate_arguments(&tool, &args).is_ok(), depth == 64);
    }
}

#[test]
fn bindings_enforce_the_depth_of_the_composed_value() {
    for source in ["$args", "$result"] {
        let template = json!({"slot":{source:""}});
        for arrays in [false, true] {
            let within = nested(63, arrays);
            let bound = bind_value(&template, &within, Some(&within)).unwrap();
            assert_eq!(bound, json!({"slot":within}));
            let over = nested(64, arrays);
            assert!(
                bind_value(&template, &over, Some(&over)).is_err(),
                "{source}"
            );
        }
    }
    assert!(bind_value(&nested(64, false), &Value::Null, None).is_ok());
    assert!(bind_value(&nested(65, false), &Value::Null, None).is_err());
    // Unused sources do not affect the depth of a literal binding result.
    assert_eq!(
        bind_value(&json!(1), &nested(128, false), None).unwrap(),
        json!(1)
    );
}
