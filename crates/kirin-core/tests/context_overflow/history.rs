//! Independent run/reopen histories across successful and interrupted recovery.
use super::*;
use proptest::prelude::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
enum Outcome {
    Recover,
    Fallback,
    UnrelatedError,
    Cancel,
}
#[derive(Clone, Debug)]
enum Command {
    Run(Outcome),
    Reopen,
}
fn commands() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![
            3 => Just(Command::Run(Outcome::Recover)),
            2 => Just(Command::Run(Outcome::Fallback)),
            1 => Just(Command::Run(Outcome::UnrelatedError)),
            1 => Just(Command::Run(Outcome::Cancel)),
            2 => Just(Command::Reopen),
        ],
        1..9,
    )
}

// Do not call the production message validator to predict pairing or identity.
fn assert_pairs(messages: &[Message]) {
    let mut seen = BTreeSet::new();
    let mut pending = BTreeSet::new();
    for message in messages {
        match message.as_ref() {
            MessageData::Assistant { calls, .. } => {
                assert!(pending.is_empty());
                for call in calls {
                    assert!(seen.insert(call.id.as_str()));
                    assert!(pending.insert(call.id.as_str()));
                }
            }
            MessageData::Tool { call_id, .. } => assert!(pending.remove(call_id.as_str())),
            _ => assert!(pending.is_empty()),
        }
    }
    assert!(pending.is_empty());
}

async fn exercise(commands: Vec<Command>) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = FileStore::try_new(dir.path()).unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "recovery-history".into(),
    })
    .unwrap();
    let key = scope.key().unwrap();
    let tools = Tools::default();
    // The reference model stores only public run effects and published revisions.
    let mut runs = 0usize;
    let mut expected_trace = vec![];
    let mut revision = 0u64;
    let mut saved = None;
    let prefix = [
        Command::Run(Outcome::Recover),
        Command::Run(Outcome::Cancel),
        Command::Reopen,
        Command::Run(Outcome::Fallback),
        Command::Run(Outcome::UnrelatedError),
    ];
    for (step, command) in prefix.into_iter().chain(commands).enumerate() {
        match &command {
            Command::Reopen => {
                drop(store);
                store = FileStore::try_new(dir.path()).unwrap();
            }
            Command::Run(outcome) => {
                runs += 1;
                expected_trace.extend(["write".to_owned(), "inspect".to_owned()]);
                let (summary, generic, termination, calls, summaries) = match outcome {
                    Outcome::Recover => (Summary::Good, false, Termination::FinalResponse, 3, 1),
                    Outcome::Fallback => (Summary::Failed, false, Termination::FinalResponse, 3, 1),
                    Outcome::UnrelatedError => (Summary::Good, true, Termination::FatalError, 2, 0),
                    Outcome::Cancel => (Summary::Cancel, false, Termination::Cancelled, 2, 1),
                };
                let cancel = CancellationToken::new();
                let model = Script {
                    run: runs,
                    summary,
                    write: true,
                    repeated: false,
                    generic,
                    requests: Mutex::new(vec![]),
                    summaries: AtomicUsize::new(0),
                    cancel: cancel.clone(),
                    store: &store,
                    key: key.clone(),
                };
                let result = Engine::try_new(EngineOptions {
                    model: &model,
                    tools: &tools,
                    store: &store,
                    skills: None,
                    events: &NoEvents,
                    system: "system".into(),
                    budget: Budget::try_new(BudgetData {
                        history_messages: 128,
                        ..Default::default()
                    })
                    .unwrap(),
                })
                .unwrap()
                .run(
                    RunInput::try_prompt(scope.clone(), format!("GOAL; run {runs}")).unwrap(),
                    cancel,
                )
                .await
                .unwrap();
                assert_eq!(result.termination, termination, "step {step}: {command:?}");
                assert_eq!(result.progress.model_turns, calls);
                assert_eq!(model.summaries.load(Ordering::SeqCst), summaries);
                let requests = model.requests.lock().unwrap();
                assert_eq!(requests.len(), calls as usize);
                for request in requests.iter() {
                    assert_pairs(request);
                }
                if matches!(outcome, Outcome::Recover | Outcome::Fallback) {
                    assert!(
                        serde_json::to_vec(&requests[2]).unwrap().len()
                            < serde_json::to_vec(&requests[1]).unwrap().len(),
                        "step {step}: recovery retried without progress"
                    );
                }
            }
        }
        let checkpoint = store.load(&key).await.unwrap().unwrap();
        assert!(checkpoint.pending.is_empty(), "step {step}: {command:?}");
        assert!(
            checkpoint.verifications.is_empty(),
            "step {step}: {command:?}"
        );
        assert_pairs(&checkpoint.messages);
        assert!(
            serde_json::to_string(&checkpoint.messages)
                .unwrap()
                .contains("GOAL")
        );
        let actual = serde_json::to_value(&checkpoint).unwrap();
        match command {
            Command::Reopen => {
                assert_eq!(checkpoint.revision, revision, "step {step}: {command:?}");
                assert_eq!(Some(actual.clone()), saved, "step {step}: {command:?}");
            }
            Command::Run(_) => assert!(checkpoint.revision > revision),
        }
        let immutable = store
            .load_revision(&key, checkpoint.revision)
            .await
            .unwrap();
        assert_eq!(serde_json::to_value(immutable).unwrap(), actual);
        revision = checkpoint.revision;
        saved = Some(actual);
        assert_eq!(
            *tools.trace.lock().unwrap(),
            expected_trace,
            "step {step}: {command:?}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn recovery_survives_mixed_failures_and_disk_reopen(commands in commands()) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(exercise(commands));
    }
}
