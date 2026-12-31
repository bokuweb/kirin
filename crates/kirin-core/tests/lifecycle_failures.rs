use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use serde_json::{Value, json};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct FaultStore {
    inner: MemoryStore,
    fail_save: AtomicUsize,
    cancel_on_failure: Mutex<Option<CancellationToken>>,
}
#[async_trait]
impl CheckpointStore for FaultStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.inner.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.inner.load(key).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.inner.load_revision(key, revision).await
    }
    async fn save(&self, key: &str, expected: u64, cp: &Checkpoint) -> Result<u64> {
        if self
            .fail_save
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            == Ok(1)
        {
            if let Some(cancel) = self.cancel_on_failure.lock().unwrap().as_ref() {
                cancel.cancel();
            }
            return Err(Error::Adapter("private storage error".into()));
        }
        self.inner.save(key, expected, cp).await
    }
}
#[derive(Default)]
struct Events(Mutex<Vec<Event>>);
impl EventSink for Events {
    fn emit(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}
impl Events {
    fn phases(&self) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| e.lifecycle.as_ref())
            .map(|v| serde_json::to_value(v).unwrap())
            .collect()
    }
}
#[derive(Default)]
struct Tools {
    fail_catalog: AtomicUsize,
    fail_after_execute: AtomicBool,
    calls: AtomicUsize,
}
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        if self.calls.load(Ordering::SeqCst) > 0
            && self.fail_after_execute.swap(false, Ordering::SeqCst)
        {
            return Err(Error::Adapter("private catalog error".into()));
        }
        if self
            .fail_catalog
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            == Ok(1)
        {
            return Err(Error::Adapter("private catalog error".into()));
        }
        Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult::text("read result"))
    }
}
struct Model {
    call: bool,
    calls: AtomicUsize,
}
#[async_trait]
impl kirin_core::Model for Model {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
        ModelResponse::try_new(ModelResponseData {
            text: "answer".into(),
            calls: if self.call && first {
                vec![ToolCall::try_call("read-1", "read", json!({}))?]
            } else {
                vec![]
            },
            input_tokens: 3,
            output_tokens: 4,
            usage: Some(ModelUsage::try_new(ModelUsageData {
                input_tokens: 3,
                output_tokens: 4,
                ..Default::default()
            })?),
            ..Default::default()
        })
    }
}
fn input(prompt: &str) -> RunInput {
    RunInput::try_prompt(
        Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: "failure-history".into(),
        })
        .unwrap(),
        prompt,
    )
    .unwrap()
}
fn engine<'a>(
    model: &'a Model,
    tools: &'a Tools,
    store: &'a FaultStore,
    events: &'a Events,
) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model,
        tools,
        store,
        events,
        skills: None,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap()
}

#[tokio::test]
async fn direct_resume_preserves_recovered_history_when_replacement_admission_fails() {
    let model = Model {
        call: false,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = FaultStore::default();
    let events = Events::default();
    let key = input("hello").scope.key().unwrap();
    let original = Checkpoint::try_new(CheckpointData {
        turn: 1,
        run_journal: Some(
            RunJournal::try_start(1)
                .unwrap()
                .try_append(
                    RunLifecycle::try_new(RunLifecycleData::StepStart { turn: 1, step: 1 })
                        .unwrap(),
                )
                .unwrap(),
        ),
        ..Default::default()
    })
    .unwrap();
    store.save(&key, 0, &original).await.unwrap();
    let original = store.load(&key).await.unwrap().unwrap();
    store.fail_save.store(2, Ordering::SeqCst);
    assert!(matches!(
        engine(&model, &tools, &store, &events)
            .run(input("hello"), CancellationToken::new())
            .await,
        Err(Error::Adapter(_))
    ));
    let mut expected = original.clone();
    assert_eq!(expected.repair_interrupted(), 2);
    let mut data = expected.into_data();
    data.revision += 1;
    data.session_scope = Some(input("hello").scope.clone());
    let recovered = store.load(&key).await.unwrap().unwrap();
    assert_eq!(recovered, Checkpoint::try_new(data).unwrap());
    assert_eq!(
        store.load_revision(&key, original.revision).await.unwrap(),
        original
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    assert!(events.phases().is_empty());
}

#[tokio::test]
async fn failed_final_save_balances_lifecycle_without_claiming_a_commit() {
    let model = Model {
        call: false,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = FaultStore::default();
    let events = Events::default();
    store.fail_save.store(3, Ordering::SeqCst);
    assert!(matches!(
        engine(&model, &tools, &store, &events)
            .run(input("hello"), CancellationToken::new())
            .await,
        Err(Error::Adapter(_))
    ));
    assert_eq!(
        events.phases(),
        vec![
            json!({"phase":"turn_start","turn":1}),
            json!({"phase":"step_start","turn":1,"step":1}),
            json!({"phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":3,"outputTokens":4}}),
            json!({"phase":"turn_end","turn":1,"reason":"fatal_error"}),
        ]
    );
    let key = input("hello").scope.key().unwrap();
    let cp = store.load(&key).await.unwrap().unwrap();
    assert_eq!(cp.session_scope.as_ref(), Some(&input("hello").scope));
    assert_eq!(
        cp.messages,
        vec![
            Message::try_new(MessageData::User {
                text: "hello".into()
            })
            .expect("valid message")
        ]
    );
    assert_eq!(cp.revision, 2);
    assert!(
        events
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|e| e.kind != "run_finished")
    );
}

#[tokio::test]
async fn catalog_failure_before_a_step_closes_only_the_open_turn() {
    let model = Model {
        call: false,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    tools.fail_catalog.store(2, Ordering::SeqCst);
    let store = FaultStore::default();
    let events = Events::default();
    assert!(matches!(
        engine(&model, &tools, &store, &events)
            .run(input("hello"), CancellationToken::new())
            .await,
        Err(Error::Adapter(_))
    ));
    assert_eq!(
        events.phases(),
        vec![
            json!({"phase":"turn_start","turn":1}),
            json!({"phase":"turn_end","turn":1,"reason":"fatal_error"}),
        ]
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn tool_save_failures_balance_events_and_preserve_the_last_durable_state() {
    // Admission, step start, planned call, dispatch intent, result. A failed write must not
    // advance the durable revision or authorize an unrecorded dispatch.
    for failed_save in 3..=5 {
        let model = Model {
            call: true,
            calls: AtomicUsize::new(0),
        };
        let tools = Tools::default();
        let store = FaultStore::default();
        let events = Events::default();
        store.fail_save.store(failed_save, Ordering::SeqCst);
        assert!(
            matches!(
                engine(&model, &tools, &store, &events)
                    .run(input("hello"), CancellationToken::new())
                    .await,
                Err(Error::Adapter(_))
            ),
            "save {failed_save}"
        );
        let phases = events.phases();
        assert_eq!(phases.len(), 4, "save {failed_save}: {phases:?}");
        assert_eq!(
            phases[2],
            json!({"phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":3,"outputTokens":4}})
        );
        assert_eq!(
            phases[3],
            json!({"phase":"turn_end","turn":1,"reason":"fatal_error"})
        );
        let cp = store
            .load(&input("hello").scope.key().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.revision, (failed_save - 1) as u64);
        assert_eq!(
            tools.calls.load(Ordering::SeqCst),
            usize::from(failed_save == 5)
        );
        assert!(
            !cp.messages
                .iter()
                .any(|m| matches!(m.as_ref(), MessageData::Tool { .. }))
        );
        if failed_save >= 4 {
            let pending = cp.pending.values().next().unwrap();
            assert_eq!(
                pending.state,
                if failed_save == 5 {
                    PendingState::Started
                } else {
                    PendingState::Unstarted
                }
            );
        }
        assert!(
            !events
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|e| e.kind == "run_finished")
        );
    }
}

#[tokio::test]
async fn catalog_failure_after_a_tool_result_does_not_repeat_step_end() {
    let model = Model {
        call: true,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    tools.fail_after_execute.store(true, Ordering::SeqCst);
    let store = FaultStore::default();
    let events = Events::default();
    assert!(matches!(
        engine(&model, &tools, &store, &events)
            .run(input("hello"), CancellationToken::new())
            .await,
        Err(Error::Adapter(_))
    ));
    let phases = events.phases();
    assert_eq!(phases.len(), 4);
    assert_eq!(phases[2]["phase"], "step_end");
    assert_eq!(
        phases[3],
        json!({"phase":"turn_end","turn":1,"reason":"fatal_error"})
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    assert_eq!(tools.calls.load(Ordering::SeqCst), 1);
    let cp = store
        .load(&input("hello").scope.key().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cp.revision, 5);
    assert!(matches!(
        (cp.messages.last()).map(Message::as_ref),
        Some(MessageData::Tool { .. })
    ));
    assert!(cp.pending.is_empty());
}

use proptest::prelude::*;
#[derive(Clone, Debug)]
enum Command {
    Complete,
    FailAdmission,
    FailCatalog,
    FailFinalSave,
    Reject,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        Just(Command::Complete),
        Just(Command::FailAdmission),
        Just(Command::FailCatalog),
        Just(Command::FailFinalSave),
        Just(Command::Reject)
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn mixed_failures_and_resumes_match_durable_history(commands in prop::collection::vec(command(), 1..9)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let store = FaultStore::default();
            let key = input("scope").scope.key().unwrap();
            let mut revision = 0u64;
            let mut turn = 0u64;
            let mut interrupted = false;
            let mut messages = Vec::<Message>::new();
            let mut historical = std::collections::BTreeMap::<u64, Value>::new();
            for (index, command) in commands.iter().enumerate() {
                let model = Model { call: false, calls: AtomicUsize::new(0) };
                let tools = Tools::default();
                let events = Events::default();
                let prompt = format!("request {index}");
                let recover = interrupted && !matches!(command, Command::Reject);
                let admission_revision = revision + u64::from(recover);
                store.fail_save.store(match command { Command::FailAdmission => 1 + usize::from(recover), Command::FailFinalSave => 3 + usize::from(recover), _ => 0 }, Ordering::SeqCst);
                tools.fail_catalog.store(usize::from(matches!(command, Command::FailCatalog)) * 2, Ordering::SeqCst);
                let previous_revision = revision;
                let expected_phases = match command {
                    Command::Reject => {
                        assert!(matches!(RunInput::try_prompt(input("scope").scope.clone(), ""), Err(Error::Invalid(_))), "step {index}: {command:?}");
                        vec![]
                    }
                    _ => {
                        let result = engine(&model, &tools, &store, &events).run(input(&prompt), CancellationToken::new()).await;
                        if matches!(command, Command::Complete) {
                            assert!(matches!(result, Ok(ref r) if r.termination == Termination::FinalResponse && r.revision == admission_revision + 3), "step {index}: {command:?}: {result:?}");
                        } else {
                            let expected_error = if matches!(command, Command::FailCatalog) { "private catalog error" } else { "private storage error" };
                            assert!(matches!(result, Err(Error::Adapter(ref e)) if e == expected_error), "step {index}: {command:?}: {result:?}");
                        }
                        revision = admission_revision;
                        if recover { interrupted = false; }
                        if matches!(command, Command::FailAdmission) { vec![] } else {
                            interrupted = !matches!(command, Command::Complete);
                            turn += 1;
                            revision += 1;
                            messages.push(Message::try_new(MessageData::User { text: prompt }).expect("valid message"));
                            let mut phases = vec![json!({"phase":"turn_start","turn":turn})];
                            if !matches!(command, Command::FailCatalog) {
                                revision += 1;
                                phases.push(json!({"phase":"step_start","turn":turn,"step":1}));
                                phases.push(json!({"phase":"step_end","turn":turn,"step":1,"usage":{"inputTokens":3,"outputTokens":4}}));
                            }
                            let reason = if matches!(command, Command::Complete) {
                                revision += 1;
                                messages.push(Message::try_new(MessageData::Assistant { replay: None, reasoning: None, text: "answer".into(), calls: vec![] }).expect("valid message"));
                                "final_response"
                            } else { "fatal_error" };
                            phases.push(json!({"phase":"turn_end","turn":turn,"reason":reason}));
                            phases
                        }
                    }
                };
                assert_eq!(events.phases(), expected_phases, "step {index}: {command:?}");
                assert_eq!(model.calls.load(Ordering::SeqCst), usize::from(matches!(command, Command::Complete | Command::FailFinalSave)), "step {index}: {command:?}");
                assert_eq!(events.0.lock().unwrap().iter().filter(|e| e.kind == "run_finished").count(), usize::from(matches!(command, Command::Complete)));
                {
                    let emitted = events.0.lock().unwrap();
                    assert!(emitted.iter().all(|e| e.revision <= revision));
                    let commits: Vec<_> = emitted.iter().filter(|e| e.kind == "checkpoint_committed").map(|e| e.revision).collect();
                    assert_eq!(commits, ((previous_revision + 1)..=revision).collect::<Vec<_>>(), "step {index}: {command:?}");
                    let lifecycle_revisions: Vec<_> = emitted.iter().filter(|e| e.lifecycle.is_some()).map(|e| e.revision).collect();
                    let expected_revisions = match command {
                        Command::Complete => vec![admission_revision + 1, admission_revision + 2, admission_revision + 2, revision],
                        Command::FailFinalSave => vec![admission_revision + 1, revision, revision, revision],
                        Command::FailCatalog => vec![revision; 2],
                        Command::FailAdmission | Command::Reject => vec![],
                    };
                    assert_eq!(lifecycle_revisions, expected_revisions, "step {index}: {command:?}");
                }
                let cp = store.load(&key).await.unwrap();
                if revision == 0 { assert!(cp.is_none(), "step {index}: {command:?}"); }
                else {
                    let cp = cp.unwrap();
                    assert_eq!(cp.revision, revision, "step {index}: {command:?}");
                    assert_eq!(cp.turn, turn, "step {index}: {command:?}");
                    assert_eq!(cp.messages, messages, "step {index}: {command:?}");
                    assert!(cp.pending.is_empty());
                    assert_eq!(matches!(&**cp.run_journal.as_ref().unwrap().events.last().unwrap(), RunLifecycleData::TurnEnd {..}), !interrupted);
                    let value = serde_json::to_value(&cp).unwrap();
                    let restored: Checkpoint = serde_json::from_value(value.clone()).unwrap();
                    assert_eq!(serde_json::to_value(restored).unwrap(), value);
                }
                for r in 1..=revision {
                    let value = serde_json::to_value(store.load_revision(&key, r).await.unwrap()).unwrap();
                    if let Some(previous) = historical.get(&r) { assert_eq!(&value, previous, "step {index}: revision {r}"); }
                    else { historical.insert(r, value); }
                }
            }
        });
    }
}

#[tokio::test]
async fn concurrent_cancellation_closes_the_turn_without_replacing_the_storage_error() {
    let model = Model {
        call: false,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = FaultStore::default();
    let events = Events::default();
    let cancel = CancellationToken::new();
    *store.cancel_on_failure.lock().unwrap() = Some(cancel.clone());
    store.fail_save.store(3, Ordering::SeqCst);
    assert!(
        matches!(engine(&model, &tools, &store, &events).run(input("hello"), cancel).await, Err(Error::Adapter(ref e)) if e == "private storage error")
    );
    assert_eq!(
        events.phases().last().unwrap(),
        &json!({"phase":"turn_end","turn":1,"reason":"cancelled"})
    );
    assert_eq!(events.phases().len(), 4);
}

#[tokio::test]
async fn failed_finalization_save_closes_both_steps_once() {
    let model = Model {
        call: true,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = FaultStore::default();
    let events = Events::default();
    let mut budget = Budget::default().to_data();
    budget.model_turns = 1;
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        events: &events,
        skills: None,
        budget: Budget::try_new(budget).unwrap(),
        system: "Help".into(),
    })
    .unwrap();
    store.fail_save.store(7, Ordering::SeqCst);
    assert!(matches!(
        engine.run(input("hello"), CancellationToken::new()).await,
        Err(Error::Adapter(_))
    ));
    assert_eq!(
        events.phases(),
        vec![
            json!({"phase":"turn_start","turn":1}),
            json!({"phase":"step_start","turn":1,"step":1}),
            json!({"phase":"step_end","turn":1,"step":1,"usage":{"inputTokens":3,"outputTokens":4}}),
            json!({"phase":"step_start","turn":1,"step":2}),
            json!({"phase":"step_end","turn":1,"step":2,"usage":{"inputTokens":3,"outputTokens":4}}),
            json!({"phase":"turn_end","turn":1,"reason":"fatal_error"}),
        ]
    );
    let cp = store
        .load(&input("hello").scope.key().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cp.revision, 6);
    assert!(matches!(
        (cp.messages.last()).map(Message::as_ref),
        Some(MessageData::Tool { .. })
    ));
    assert_eq!(model.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn failed_step_start_write_never_dispatches_the_model() {
    let model = Model {
        call: false,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = FaultStore::default();
    let events = Events::default();
    store.fail_save.store(2, Ordering::SeqCst);
    assert!(
        engine(&model, &tools, &store, &events)
            .run(input("hello"), CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        events.phases(),
        vec![
            json!({"phase":"turn_start","turn":1}),
            json!({"phase":"turn_end","turn":1,"reason":"fatal_error"})
        ]
    );
    let mut cp = store
        .load(&input("hello").scope.key().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cp.run_journal.as_ref().unwrap().events.len(), 1);
    assert_eq!(cp.repair_interrupted(), 1);
}

#[tokio::test]
async fn dropped_model_future_leaves_a_durable_step_that_recovers_once() {
    struct Waiting<'a> {
        store: &'a MemoryStore,
        entered: &'a tokio::sync::Notify,
    }
    #[async_trait]
    impl kirin_core::Model for Waiting<'_> {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            let saved = self
                .store
                .load(&input("hello").scope.key()?)
                .await?
                .unwrap();
            assert_eq!(
                serde_json::to_value(saved.run_journal.as_ref().unwrap().events.last().unwrap())?,
                json!({"phase":"step_start","turn":1,"step":1})
            );
            self.entered.notify_one();
            std::future::pending().await
        }
    }
    let store = MemoryStore::default();
    let entered = tokio::sync::Notify::new();
    let model = Waiting {
        store: &store,
        entered: &entered,
    };
    let tools = Tools::default();
    let events = Events::default();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        events: &events,
        skills: None,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap();
    {
        let run = engine.run(input("hello"), CancellationToken::new());
        tokio::pin!(run);
        tokio::select! { _ = entered.notified() => {}, r = &mut run => panic!("unexpected result: {r:?}"), _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("model never entered") }
    }
    let key = input("hello").scope.key().unwrap();
    let _lease = store.acquire(&key).await.unwrap();
    let before = store.load(&key).await.unwrap().unwrap();
    let mut recovered = before.clone();
    assert_eq!(recovered.repair_interrupted(), 2);
    let revision = store.save(&key, before.revision, &recovered).await.unwrap();
    let mut saved = store.load(&key).await.unwrap().unwrap();
    assert_eq!(saved.revision, revision);
    assert_eq!(saved.repair_interrupted(), 0);
    assert_eq!(saved.run_journal.as_ref().unwrap().events.len(), 4);
    assert_eq!(
        serde_json::to_value(saved.run_journal.as_ref().unwrap().events.last().unwrap()).unwrap(),
        json!({"phase":"turn_end","turn":1,"reason":"interrupted"})
    );
    assert_eq!(
        store.load_revision(&key, before.revision).await.unwrap(),
        before
    );
    assert_eq!(tools.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn failed_steering_save_keeps_the_whole_batch_for_redelivery() {
    let model = Model {
        call: false,
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = FaultStore::default();
    let events = Events::default();
    let request = input("hello");
    let key = request.scope.key().unwrap();
    let steering = Steering::try_with_capacity(request.scope.clone(), 2).unwrap();
    steering.try_submit("in Japanese").unwrap();
    steering.try_submit("one line").unwrap();
    store.fail_save.store(2, Ordering::SeqCst);
    let engine = engine(&model, &tools, &store, &events).with_steering(&steering);
    assert!(matches!(
        engine.run(request.clone(), CancellationToken::new()).await,
        Err(Error::Adapter(_))
    ));
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    let pending = steering.pending_messages();
    assert_eq!(
        pending.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
        ["in Japanese", "one line"]
    );
    assert_eq!(store.load(&key).await.unwrap().unwrap().messages.len(), 1);
    let mut resume = request.into_data();
    resume.prompt = None;
    engine
        .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    assert!(steering.pending().is_none());
    let saved = store.load(&key).await.unwrap().unwrap();
    assert_eq!(
        saved
            .messages
            .iter()
            .filter_map(|m| match m.as_ref() {
                MessageData::User { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        ["hello", "in Japanese", "one line"]
    );
}
