use kirin_core::*;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use serde_json::{Value, json};

fn event(value: Value) -> RunLifecycle {
    serde_json::from_value(value).unwrap()
}
fn start(step: u32) -> RunLifecycle {
    event(json!({"phase":"step_start","turn":1,"step":step}))
}
fn end(step: u32) -> RunLifecycle {
    event(json!({"phase":"step_end","turn":1,"step":step}))
}
fn close() -> RunLifecycle {
    event(json!({"phase":"turn_end","turn":1,"reason":"final_response"}))
}
#[test]
fn constructors_and_deserialization_reject_invalid_histories() {
    assert!(RunJournal::try_start(0).is_err());
    for values in [
        json!({"events":[]}),
        json!({"events":[{"phase":"step_start","turn":1,"step":1}]}),
        json!({"events":[{"phase":"turn_start","turn":1},{"phase":"turn_end","turn":2,"reason":"final_response"}]}),
        json!({"events":[{"phase":"turn_start","turn":1}],"unknown":true}),
    ] {
        assert!(serde_json::from_value::<RunJournal>(values).is_err());
    }
    let journal = RunJournal::try_start(1).unwrap();
    assert!(journal.try_append(end(1)).is_err());
    assert!(journal.try_append(start(2)).is_err());
    let journal = journal.try_append(start(1)).unwrap();
    assert!(journal.try_append(start(2)).is_err());
    assert!(journal.try_append(end(2)).is_err());
    assert!(journal.try_append(close()).is_err());
    let journal = journal
        .try_append(end(1))
        .unwrap()
        .try_append(close())
        .unwrap();
    assert!(journal.try_append(start(2)).is_err());
    assert_eq!(journal.repair_interrupted().1, 0);
}
#[test]
fn recovery_closes_only_missing_boundaries_and_keeps_known_usage() {
    let usage_end = event(
        json!({"phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":3,"outputTokens":4}}),
    );
    for (journal, expected) in [
        (RunJournal::try_start(1).unwrap(), 1),
        (
            RunJournal::try_start(1)
                .unwrap()
                .try_append(start(1))
                .unwrap(),
            2,
        ),
        (
            RunJournal::try_start(1)
                .unwrap()
                .try_append(start(1))
                .unwrap()
                .try_append(usage_end.clone())
                .unwrap(),
            1,
        ),
    ] {
        let (repaired, count) = journal.repair_interrupted();
        assert_eq!(count, expected);
        assert_eq!(&repaired.events[..journal.events.len()], &journal.events);
        assert_eq!(
            serde_json::to_value(repaired.events.last().unwrap()).unwrap(),
            json!({"phase":"turn_end","turn":1,"reason":"interrupted"})
        );
        assert_eq!(repaired.repair_interrupted().1, 0);
        assert_eq!(repaired.repair_interrupted().0, repaired);
    }
}
#[test]
fn maximum_step_prefix_always_has_room_for_recovery_closers() {
    let mut events = vec![event(json!({"phase":"turn_start","turn":1}))];
    for step in 1..=10_001 {
        events.push(start(step));
        if step < 10_001 {
            events.push(end(step));
        }
    }
    let journal = RunJournal::try_new(RunJournalData { events }).unwrap();
    let (closed, count) = journal.repair_interrupted();
    assert_eq!(count, 2);
    assert_eq!(closed.events.len(), 20_004);
    assert_eq!(closed.repair_interrupted(), (closed.clone(), 0));
    assert!(closed.try_append(start(10_002)).is_err());
    let ended = journal.try_append(end(10_001)).unwrap();
    assert!(ended.try_append(start(10_002)).is_err());
    assert_eq!(ended.repair_interrupted().0, closed);
    let mut invalid = ended.to_data();
    invalid.events.push(start(10_002));
    assert!(RunJournal::try_new(invalid.clone()).is_err());
    assert!(serde_json::from_value::<RunJournal>(serde_json::to_value(invalid).unwrap()).is_err());
}
#[test]
fn checkpoint_checks_turn_binding_and_legacy_compatibility() {
    let legacy: Checkpoint = serde_json::from_value(json!({"turn":4})).unwrap();
    assert!(legacy.run_journal.is_none());
    assert!(
        Checkpoint::try_new(CheckpointData {
            turn: 2,
            run_journal: Some(RunJournal::try_start(1).unwrap()),
            ..Default::default()
        })
        .is_err()
    );
    let mut cp = Checkpoint::try_new(CheckpointData {
        turn: 1,
        run_journal: Some(
            RunJournal::try_start(1)
                .unwrap()
                .try_append(start(1))
                .unwrap(),
        ),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(cp.repair_interrupted(), 2);
    assert_eq!(cp.repair_interrupted(), 0);
}

#[derive(Clone, Debug)]
enum Command {
    Start(u32),
    End(u32),
    Close,
    Recover,
    Reload,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        6 => Just(Command::Start(1)), 6 => Just(Command::End(1)),
        3 => Just(Command::Start(2)), 3 => Just(Command::End(2)),
        2 => (0u32..8).prop_map(Command::Start), 2 => (0u32..8).prop_map(Command::End),
        1 => Just(Command::Close), 1 => Just(Command::Recover), 2 => Just(Command::Reload)
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn mixed_journal_histories_match_reloaded_checkpoints(commands in prop::collection::vec(command(), 1..65)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let store = MemoryStore::default();
            let mut expected = vec![json!({"phase":"turn_start","turn":1})];
            let mut step = 0;
            let mut open = false;
            let mut closed = false;
            let mut revision = 1;
            let cp = Checkpoint::try_new(CheckpointData {turn:1, run_journal:Some(RunJournal::try_start(1).unwrap()), ..Default::default()}).unwrap();
            store.save("journal", 0, &cp).await.unwrap();
            for (index, command) in commands.iter().enumerate() {
                let cp = store.load("journal").await.unwrap().unwrap();
                let journal = cp.run_journal.as_ref().unwrap();
                let mut changed = false;
                let result = match command {
                    Command::Start(n) => {
                        let allowed = !closed && !open && *n == step + 1;
                        let result = if *n == 0 { Err(Error::Invalid("zero".into())) } else { journal.try_append(start(*n)) };
                        assert_eq!(result.is_ok(), allowed, "step {index}: {command:?}");
                        if allowed { step = *n; open = true; changed = true; expected.push(json!({"phase":"step_start","turn":1,"step":n})); }
                        result.ok()
                    }
                    Command::End(n) => {
                        let allowed = !closed && open && *n == step;
                        let result = if *n == 0 { Err(Error::Invalid("zero".into())) } else { journal.try_append(end(*n)) };
                        assert_eq!(result.is_ok(), allowed, "step {index}: {command:?}");
                        if allowed { open = false; changed = true; expected.push(json!({"phase":"step_end","turn":1,"step":n})); }
                        result.ok()
                    }
                    Command::Close => {
                        let allowed = !closed && !open;
                        let result = journal.try_append(close());
                        assert_eq!(result.is_ok(), allowed, "step {index}: {command:?}");
                        if allowed { closed = true; changed = true; expected.push(json!({"phase":"turn_end","turn":1,"reason":"final_response"})); }
                        result.ok()
                    }
                    Command::Recover => {
                        let (result, count) = journal.repair_interrupted();
                        assert_eq!(count, if closed {0} else if open {2} else {1});
                        if !closed {
                            if open { expected.push(json!({"phase":"step_end","turn":1,"step":step})); }
                            expected.push(json!({"phase":"turn_end","turn":1,"reason":"interrupted"}));
                            open = false; closed = true; changed = true;
                        }
                        Some(result)
                    }
                    Command::Reload => None,
                };
                if changed {
                    let mut data = cp.into_data();
                    data.run_journal = result;
                    let next = Checkpoint::try_new(data).unwrap();
                    store.save("journal", revision, &next).await.unwrap();
                    revision += 1;
                }
                let saved = store.load("journal").await.unwrap().unwrap();
                let wire = serde_json::to_value(saved.run_journal.as_ref().unwrap()).unwrap();
                assert_eq!(&wire["events"], &json!(expected), "step {index}: {command:?}");
                assert_eq!(saved.revision, revision);
                let restored: Checkpoint = serde_json::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
                assert_eq!(restored, saved);
                assert_eq!(store.load_revision("journal", 1).await.unwrap().run_journal.as_ref().unwrap().events.len(), 1);
            }
        });
    }
}
