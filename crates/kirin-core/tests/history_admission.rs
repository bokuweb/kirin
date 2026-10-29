//! Compare checked history admission with a small, independent command model.
use kirin_core::*;
use proptest::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
enum Command {
    User,
    Context,
    Assistant(Vec<(u8, u8)>),
    Result(u8),
    SetPending(u8, u8, bool),
    RemovePending(u8),
    Repair,
    Decode,
}

#[derive(Clone, Debug, Default)]
struct Oracle {
    used: Vec<u8>,
    pending: BTreeMap<u8, (u8, bool)>,
    messages: usize,
}
impl Oracle {
    fn apply(&self, command: &Command) -> std::result::Result<Self, &'static str> {
        let mut next = self.clone();
        match command {
            Command::User | Command::Context => {
                if !self.pending.is_empty() {
                    return Err("interrupted tool batch");
                }
                next.messages += 1;
            }
            Command::Assistant(calls) => {
                let ids: Vec<_> = calls.iter().map(|(id, _)| id).collect();
                if ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id)) {
                    return Err("assistant message calls");
                }
                if !self.pending.is_empty() {
                    return Err("unsettled tool batch");
                }
                if calls.iter().any(|(id, _)| self.used.contains(id)) {
                    return Err("duplicate or empty call id");
                }
                for &(id, value) in calls {
                    next.used.push(id);
                    next.pending.insert(id, (value, false));
                }
                next.messages += 1;
            }
            Command::Result(id) => {
                if next.pending.remove(id).is_none() {
                    return Err("orphan tool result");
                }
                next.messages += 1;
            }
            Command::SetPending(id, value, started) => {
                if self.pending.get(id).is_none_or(|(old, _)| old != value) {
                    return Err("pending call mismatch");
                }
                next.pending.insert(*id, (*value, *started));
            }
            Command::RemovePending(id) => {
                if self.pending.contains_key(id) {
                    return Err("pending call mismatch");
                }
            }
            Command::Repair => {
                next.messages += next.pending.len();
                next.pending.clear();
            }
            Command::Decode => {}
        }
        Ok(next)
    }
}

fn call(id: u8, value: u8) -> ToolCall {
    ToolCall::try_call(&format!("c{id}"), "read", json!({"value":value})).unwrap()
}
fn pending(id: u8, value: u8, started: bool) -> PendingCall {
    PendingCall::try_new(PendingCallData {
        call: call(id, value),
        state: if started {
            PendingState::Started
        } else {
            PendingState::Unstarted
        },
    })
    .unwrap()
}
fn apply(checkpoint: &Checkpoint, command: &Command) -> Result<Checkpoint> {
    let mut raw = checkpoint.to_data();
    let message = match command {
        Command::User => Some(MessageData::User {
            text: "goal".into(),
        }),
        Command::Context => Some(MessageData::Context {
            text: "summary".into(),
        }),
        Command::Assistant(calls) => {
            for &(id, value) in calls {
                raw.pending
                    .insert(format!("c{id}"), pending(id, value, false));
            }
            Some(MessageData::Assistant {
                text: String::new(),
                replay: None,
                reasoning: None,
                calls: calls.iter().map(|&(id, value)| call(id, value)).collect(),
            })
        }
        Command::Result(id) => {
            raw.pending.remove(&format!("c{id}"));
            Some(MessageData::Tool {
                call_id: format!("c{id}"),
                result: ToolResult::text("done"),
                read_only: true,
            })
        }
        Command::SetPending(id, value, started) => {
            raw.pending
                .insert(format!("c{id}"), pending(*id, *value, *started));
            None
        }
        Command::RemovePending(id) => {
            raw.pending.remove(&format!("c{id}"));
            None
        }
        Command::Repair => {
            let mut repaired = checkpoint.clone();
            repaired.repair_interrupted_tools();
            return Ok(repaired);
        }
        Command::Decode => return Ok(serde_json::from_value(serde_json::to_value(checkpoint)?)?),
    };
    if let Some(message) = message {
        raw.messages.push(Message::try_new(message)?);
    }
    Checkpoint::try_new(raw)
}
fn commands() -> impl Strategy<Value = Command> {
    prop_oneof![
        3 => Just(Command::User),
        1 => Just(Command::Context),
        5 => prop::collection::vec((0u8..32, any::<u8>()), 0..5).prop_map(Command::Assistant),
        4 => (0u8..32).prop_map(Command::Result),
        2 => (0u8..32, any::<u8>(), any::<bool>()).prop_map(|(id, value, started)| Command::SetPending(id, value, started)),
        1 => (0u8..32).prop_map(Command::RemovePending),
        3 => Just(Command::Repair),
        1 => Just(Command::Decode),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn history_and_pending_admission_follow_the_command_model(commands in prop::collection::vec(commands(), 1..97)) {
        let mut oracle = Oracle::default();
        let mut actual = Checkpoint::try_new(CheckpointData::default()).unwrap();
        for (step, command) in commands.iter().enumerate() {
            let before = serde_json::to_value(&actual).unwrap();
            let expected = oracle.apply(command);
            let observed = apply(&actual, command);
            let rejected = observed.is_err();
            prop_assert_eq!(observed.as_ref().err().map(ToString::to_string), expected.as_ref().err().map(|e| format!("invalid input: {e}")), "step {}: {:?}", step, command);
            if let (Ok(next), Ok(admitted)) = (expected, observed) {
                oracle = next;
                actual = admitted;
            }
            // A rejected operation cannot alter the last accepted aggregate.
            if rejected {
                prop_assert_eq!(serde_json::to_value(&actual).unwrap(), before);
            }
            prop_assert_eq!(actual.messages.len(), oracle.messages, "step {}: {:?}", step, command);
            let pending: BTreeMap<_, _> = actual.pending.iter().map(|(id, p)| (id.clone(), (p.call.arguments["value"].as_u64().unwrap() as u8, matches!(p.state, PendingState::Started)))).collect();
            let expected: BTreeMap<_, _> = oracle.pending.iter().map(|(id, value)| (format!("c{id}"), *value)).collect();
            prop_assert_eq!(pending, expected, "step {}: {:?}", step, command);
            prop_assert!(validate_messages(&actual.messages, true).is_ok());
            prop_assert_eq!(validate_messages(&actual.messages, false).is_ok(), oracle.pending.is_empty());
            let wire = serde_json::to_value(&actual).unwrap();
            let decoded: Checkpoint = serde_json::from_value(wire.clone()).unwrap();
            prop_assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
        }
    }
}

#[test]
fn pending_updates_and_out_of_order_settlement_keep_exact_calls() {
    let mut oracle = Oracle::default();
    let mut actual = Checkpoint::try_new(CheckpointData::default()).unwrap();
    for command in [
        Command::User,
        Command::Assistant(vec![(0, 11), (1, 22), (2, 33)]),
        Command::SetPending(0, 11, true),
        Command::SetPending(1, 99, false),
        Command::RemovePending(0),
        Command::Result(1),
        Command::Result(1),
        Command::Decode,
        Command::Context,
        Command::Assistant(vec![]),
        Command::Result(2),
        Command::Repair,
        Command::Repair,
        Command::Assistant(vec![(0, 11)]),
        Command::Assistant(vec![(3, 44)]),
        Command::Result(3),
        Command::Context,
        Command::Assistant(vec![]),
        Command::Decode,
    ] {
        let expected = oracle.apply(&command);
        let observed = apply(&actual, &command);
        assert_eq!(
            observed.as_ref().err().map(ToString::to_string),
            expected
                .as_ref()
                .err()
                .map(|e| format!("invalid input: {e}")),
            "{command:?}"
        );
        if let (Ok(next), Ok(admitted)) = (expected, observed) {
            oracle = next;
            actual = admitted;
        }
        assert_eq!(actual.messages.len(), oracle.messages);
        assert_eq!(actual.pending.len(), oracle.pending.len());
    }
    assert!(actual.pending.is_empty());
    assert!(validate_messages(&actual.messages, false).is_ok());
}

#[test]
fn maximum_pending_batch_compares_keys_names_and_nested_arguments() {
    let calls: Vec<_> = (0..128)
        .map(|id| {
            ToolCall::try_call(
                &format!("呼🌸{id}"),
                "read",
                json!({"nested":[{"id":id,"value":[null,true,1.5,"🌸"]}]}),
            )
            .unwrap()
        })
        .collect();
    let original = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Assistant {
                text: String::new(),
                replay: None,
                reasoning: None,
                calls: calls.clone(),
            })
            .unwrap(),
        ],
        pending: calls
            .into_iter()
            .map(|call| {
                (
                    call.id.clone(),
                    PendingCall::try_new(PendingCallData {
                        call,
                        state: PendingState::Unstarted,
                    })
                    .unwrap(),
                )
            })
            .collect(),
        ..CheckpointData::default()
    })
    .unwrap();
    for change in ["key", "id", "name", "argument", "missing", "extra"] {
        let mut raw = original.to_data();
        let mut pending = raw.pending.remove("呼🌸127").unwrap().into_data();
        let mut call = pending.call.into_data();
        let key = match change {
            "key" => "different".to_owned(),
            "id" => {
                call.id = "different".into();
                "呼🌸127".into()
            }
            "name" => {
                call.name = "other".into();
                "呼🌸127".into()
            }
            "argument" => {
                call.arguments["nested"][0]["value"][3] = json!("changed");
                "呼🌸127".into()
            }
            _ => "呼🌸127".into(),
        };
        pending.call = ToolCall::try_new(call).unwrap();
        if change != "missing" {
            raw.pending
                .insert(key, PendingCall::try_new(pending).unwrap());
        }
        if change == "extra" {
            raw.pending.insert("c0".into(), self::pending(0, 0, false));
        }
        let wire = serde_json::to_value(&raw).unwrap();
        assert!(Checkpoint::try_new(raw).is_err(), "{change}");
        assert!(
            serde_json::from_value::<Checkpoint>(wire).is_err(),
            "{change}"
        );
    }
    let wire = serde_json::to_value(&original).unwrap();
    let mut decoded: Checkpoint = serde_json::from_value(wire).unwrap();
    assert_eq!(decoded.repair_interrupted_tools(), 128);
    assert!(decoded.pending.is_empty());
    validate_messages(&decoded.messages, false).unwrap();
}

#[test]
fn long_settled_history_retains_only_the_pending_tail() {
    let mut raw = CheckpointData::default();
    for id in 0..8192 {
        let call = ToolCall::try_call(
            &format!("closed{id}"),
            "read",
            json!({"payload":"x".repeat(256)}),
        )
        .unwrap();
        raw.messages.push(
            Message::try_new(MessageData::Assistant {
                text: String::new(),
                replay: None,
                reasoning: None,
                calls: vec![call],
            })
            .unwrap(),
        );
        raw.messages.push(
            Message::try_new(MessageData::Tool {
                call_id: format!("closed{id}"),
                result: ToolResult::text("done"),
                read_only: true,
            })
            .unwrap(),
        );
    }
    raw.messages.push(
        Message::try_new(MessageData::Assistant {
            text: String::new(),
            replay: None,
            reasoning: None,
            calls: (0..3).map(|id| call(id, id)).collect(),
        })
        .unwrap(),
    );
    raw.pending = (0..3)
        .map(|id| (format!("c{id}"), pending(id, id, false)))
        .collect();
    let started = std::time::Instant::now();
    let admitted = Checkpoint::try_new(raw).unwrap();
    eprintln!("8192 settled calls plus 3 pending: {:?}", started.elapsed());
    assert_eq!(admitted.pending.len(), 3);
    assert_eq!(admitted.messages.len(), 16_385);
    assert!(validate_messages(&admitted.messages, false).is_err());
}
