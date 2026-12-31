use kirin_core::*;
use serde_json::json;

#[test]
fn errors_cannot_carry_a_turn_conclusion() {
    assert!(
        serde_json::from_value::<ToolResult>(json!({
            "content":[{"type":"text","text":"failed"}],
            "isError":true,"concludesTurn":true
        }))
        .is_err()
    );
}

use async_trait::async_trait;
use kirin_store::FileStore;
use proptest::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

struct Script;
#[async_trait]
impl Model for Script {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let (round, end) = request
            .messages
            .iter()
            .rev()
            .find_map(|m| match m.as_ref() {
                MessageData::User { text } => text
                    .strip_prefix("round ")
                    .and_then(|s| s.split_once(' '))
                    .map(|(n, b)| (n.parse::<usize>().unwrap(), b == "true")),
                _ => None,
            })
            .unwrap();
        let issued = request.messages.iter().any(|m| matches!(m.as_ref(),MessageData::Assistant {calls,..} if calls.iter().any(|c| c.id==format!("{round}-a"))));
        ModelResponse::try_new(ModelResponseData {
            text: if issued {
                "answer".into()
            } else {
                String::new()
            },
            calls: if issued {
                vec![]
            } else {
                ['a', 'b', 'c']
                    .into_iter()
                    .map(|suffix| {
                        ToolCall::try_call(
                            &format!("{round}-{suffix}"),
                            if suffix == 'c' { "local" } else { "end" },
                            json!({"end":end}),
                        )
                        .unwrap()
                    })
                    .collect()
            },
            ..Default::default()
        })
    }
}
#[derive(Default)]
struct Tools(AtomicUsize);
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut local = ToolSpec::try_read("local", json!({"type":"object"}))?.into_data();
        local.local = true;
        Ok(vec![
            ToolSpec::try_read("end", json!({"type":"object"}))?,
            ToolSpec::try_new(local)?,
        ])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ToolResult::text("body").try_with_conclusion(call.arguments["end"] == true)
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "conclusion".into(),
    })
    .unwrap()
}
fn engine<'a>(tools: &'a dyn Toolbox, store: &'a dyn CheckpointStore) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model: &Script,
        tools,
        store,
        skills: None,
        events: &NoEvents,
        system: "help".into(),
        budget: Budget::try_new(BudgetData {
            history_messages: 1024,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
}
fn resume() -> RunInputData {
    let mut d = RunInput::try_prompt(scope(), "unused").unwrap().into_data();
    d.prompt = None;
    d
}
#[derive(Clone, Copy, Debug)]
enum Command {
    Start(bool),
    Settle(bool),
    Reopen,
    Resume,
    BadToken,
    Cancel,
}
async fn history(commands: Vec<Command>) {
    let root = tempfile::tempdir().unwrap();
    let mut store = FileStore::try_new(root.path()).unwrap();
    let tools = Tools::default();
    let mut round = 0;
    let mut waiting = false;
    let mut requested = false;
    let mut bodies = 0;
    for (step, command) in std::iter::once(Command::Start(true))
        .chain(commands)
        .enumerate()
    {
        match command {
            Command::Start(end) if !waiting => {
                round += 1;
                waiting = true;
                requested = end;
                bodies += if end { 2 } else { 1 };
                let result = engine(&tools, &store)
                    .run(
                        RunInput::try_prompt(scope(), format!("round {round} {end}")).unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    result.termination,
                    Termination::LocalToolPending,
                    "{step}: {command:?}"
                );
            }
            Command::Settle(end) if waiting => {
                let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                let call = &cp.pending[&format!("{round}-c")];
                let PendingState::Local { token } = &call.state else {
                    panic!("local")
                };
                let mut input = resume();
                input.local_result = Some(
                    LocalResult::try_new(LocalResultData {
                        call_id: call.call.id.clone(),
                        token: token.clone(),
                        result: ToolResult::text("local").try_with_conclusion(end).unwrap(),
                    })
                    .unwrap(),
                );
                let result = engine(&tools, &store)
                    .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
                    .await
                    .unwrap();
                assert_eq!(
                    result.termination,
                    if requested || end {
                        Termination::ToolConcluded
                    } else {
                        Termination::FinalResponse
                    },
                    "{step}: {command:?}"
                );
                assert_eq!(
                    result.progress.model_turns,
                    if requested || end { 0 } else { 1 }
                );
                if requested || end {
                    assert!(result.output.is_empty());
                    let mut invalid = result.to_data();
                    invalid.output = "fabricated answer".into();
                    assert!(RunResult::try_new(invalid).is_err());
                }
                waiting = false;
                requested = false;
            }
            Command::Reopen => {
                drop(store);
                store = FileStore::try_new(root.path()).unwrap();
            }
            Command::Resume => {
                let result = engine(&tools, &store)
                    .run(
                        RunInput::try_new(resume()).unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    result.termination,
                    if waiting {
                        Termination::LocalToolPending
                    } else {
                        Termination::FinalResponse
                    }
                );
            }
            Command::Cancel => {
                let token = CancellationToken::new();
                token.cancel();
                let _ = engine(&tools, &store)
                    .run(RunInput::try_new(resume()).unwrap(), token)
                    .await;
            }
            Command::Start(_) | Command::Settle(_) | Command::BadToken => {
                let before = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                let input = if matches!(command, Command::Start(_)) {
                    RunInput::try_prompt(scope(), "round 999 true").unwrap()
                } else {
                    let mut d = resume();
                    d.local_result = Some(
                        LocalResult::try_new(LocalResultData {
                            call_id: format!("{round}-c"),
                            token: digest("wrong"),
                            result: ToolResult::text("never").try_with_conclusion(true).unwrap(),
                        })
                        .unwrap(),
                    );
                    RunInput::try_new(d).unwrap()
                };
                assert!(
                    engine(&tools, &store)
                        .run(input, CancellationToken::new())
                        .await
                        .is_err()
                );
                let after = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                assert_eq!(before.messages, after.messages);
                assert_eq!(
                    before.tool_conclusion_pending,
                    after.tool_conclusion_pending
                );
            }
        }
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert_eq!(
            cp.pending.len(),
            usize::from(waiting),
            "{step}: {command:?}"
        );
        assert_eq!(cp.tool_conclusion_pending, requested, "{step}: {command:?}");
        assert_eq!(
            tools.0.load(Ordering::SeqCst),
            bodies,
            "terminal reads bypass cache"
        );
        validate_messages(&cp.messages, waiting).unwrap();
    }
}
#[tokio::test]
async fn batch_conclusion_waits_for_local_result_survives_reopen_and_does_not_repeat() {
    history(vec![
        Command::Reopen,
        Command::BadToken,
        Command::Cancel,
        Command::Resume,
        Command::Settle(false),
        Command::Reopen,
        Command::Resume,
        Command::Start(false),
        Command::Settle(true),
        Command::Start(false),
        Command::Settle(false),
    ])
    .await;
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn persisted_conclusion_histories(commands in prop::collection::vec(prop_oneof![any::<bool>().prop_map(Command::Start),any::<bool>().prop_map(Command::Settle),Just(Command::Reopen),Just(Command::Resume),Just(Command::BadToken),Just(Command::Cancel)],1..17)){
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(history(commands));
    }
}
#[test]
fn successful_conclusion_has_checked_wire_and_no_model_control_leak() {
    let result = ToolResult::text("done").try_with_conclusion(true).unwrap();
    let wire = serde_json::to_value(&result).unwrap();
    assert_eq!(wire["concludesTurn"], true);
    assert!(
        serde_json::from_value::<ToolResult>(wire)
            .unwrap()
            .concludes_turn
    );
    assert!(!result.model_content().unwrap().contains("concludesTurn"));
    assert!(
        ToolResult::error("failed")
            .try_with_conclusion(true)
            .is_err()
    );
    assert!(
        !serde_json::from_value::<ToolResult>(json!({"content":[]}))
            .unwrap()
            .concludes_turn
    );
}

#[test]
fn checkpoint_rejects_conclusion_without_a_committed_success() {
    assert!(
        Checkpoint::try_new(CheckpointData {
            tool_conclusion_pending: true,
            ..Default::default()
        })
        .is_err()
    );
}

struct MutationModel;
#[async_trait]
impl Model for MutationModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let issued = request.messages.iter().any(
            |m| matches!(m.as_ref(),MessageData::Assistant {calls,..} if calls.iter().any(|c| c.name=="write")),
        );
        ModelResponse::try_new(ModelResponseData {
            text: if issued {
                "answer".into()
            } else {
                String::new()
            },
            calls: if issued {
                vec![]
            } else {
                vec![ToolCall::try_call("write", "write", json!({}))?]
            },
            ..Default::default()
        })
    }
}
struct MutationTools {
    matched: std::sync::atomic::AtomicBool,
    conclude: bool,
}
#[async_trait]
impl Toolbox for MutationTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let read = ToolSpec::try_read("read", json!({"type":"object"}))?;
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
        write.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "read".into(),
                arguments: json!({}),
                expected: std::collections::BTreeMap::from([("/ok".into(), json!(true))]),
            })?,
        };
        Ok(vec![read, ToolSpec::try_new(write)?])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        if call.name == "write" {
            ToolResult::text("changed").try_with_conclusion(self.conclude)
        } else {
            ToolResult::try_new(ToolResultData {
                structured_content: Some(json!({"ok":self.matched.load(Ordering::SeqCst)})),
                ..ToolResult::text("readback").into_data()
            })?
            .try_with_conclusion(true)
        }
    }
}
fn mutation_engine<'a>(tools: &'a MutationTools, store: &'a dyn CheckpointStore) -> Engine<'a> {
    mutation_engine_with_budget(tools, store, Budget::default())
}
fn mutation_engine_with_budget<'a>(
    tools: &'a dyn Toolbox,
    store: &'a dyn CheckpointStore,
    budget: Budget,
) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model: &MutationModel,
        tools,
        store,
        skills: None,
        events: &NoEvents,
        system: "help".into(),
        budget,
    })
    .unwrap()
}
#[tokio::test]
async fn conclusion_waits_for_verification_and_survives_reopen() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let tools = MutationTools {
        matched: std::sync::atomic::AtomicBool::new(false),
        conclude: true,
    };
    let first = mutation_engine(&tools, &store)
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(first.termination, Termination::NoProgress);
    assert_eq!(first.progress.model_turns, 1);
    assert_eq!(first.verifications.len(), 1);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(cp.tool_conclusion_pending);
    drop(store);
    let store = FileStore::try_new(root.path()).unwrap();
    tools.matched.store(true, Ordering::SeqCst);
    let next = mutation_engine(&tools, &store)
        .run(
            RunInput::try_new(resume()).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(next.termination, Termination::ToolConcluded);
    assert_eq!(next.progress.model_turns, 0);
    assert!(next.verifications.is_empty());
    assert!(next.output.is_empty());
}
#[tokio::test]
async fn interrupted_conclusion_reopens_only_the_connections_needed_for_readback() {
    use kirin_store::MemoryStore;
    struct Reopened<'a> {
        readback: Option<&'a MutationTools>,
    }
    #[async_trait]
    impl Toolbox for Reopened<'_> {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            self.readback.ok_or(Error::Transient)?.catalog().await
        }
        fn cache_epoch(&self) -> Result<u64> {
            Err(Error::Adapter("submission closed".into()))
        }
        async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
            assert_eq!(call.name, "read");
            self.readback.unwrap().execute(call, cancel).await
        }
    }
    struct Check;
    impl CompletionCheck for Check {
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            panic!("the turn already concluded")
        }
    }
    let starts = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = starts.clone();
    let gate = CompletionGate::new(1, move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Check
    })
    .with_cache_epoch_tracking();
    let tools = MutationTools {
        matched: std::sync::atomic::AtomicBool::new(true),
        conclude: true,
    };
    let history = MemoryStore::default();
    let result = mutation_engine(&tools, &history)
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    let key = scope().key().unwrap();
    // Reopen snapshots from either side of the verification, before TurnEnd.
    let mut checked = [false; 2];
    for revision in 1..result.revision {
        let cp = history.load_revision(&key, revision).await.unwrap();
        if !cp.tool_conclusion_pending || !cp.pending.is_empty() {
            continue;
        }
        let needs_read = !cp.verifications.is_empty();
        let cp = if needs_read {
            cp
        } else {
            // The package may also be offline. Closing the turn must keep
            // its saved selection for validation on the next real request.
            let mut data = cp.into_data();
            data.active_skills.insert("research".into(), digest("body"));
            data.skill_origins
                .insert("research".into(), SkillOrigin::User);
            Checkpoint::try_new(data).unwrap()
        };
        let store = MemoryStore::default();
        store.save(&key, 0, &cp).await.unwrap();
        let offline = Reopened { readback: None };
        let offline_engine = engine(&offline, &store).with_completion_gate(&gate);
        assert!(matches!(
            offline_engine
                .run(
                    RunInput::try_prompt(scope(), "new request").unwrap(),
                    CancellationToken::new()
                )
                .await,
            Err(Error::Transient)
        ));
        if needs_read {
            assert!(matches!(
                offline_engine
                    .run(
                        RunInput::try_new(resume()).unwrap(),
                        CancellationToken::new()
                    )
                    .await,
                Err(Error::Transient)
            ));
        }
        let reopened = Reopened {
            readback: needs_read.then_some(&tools),
        };
        let before = starts.load(Ordering::SeqCst);
        let next = engine(&reopened, &store)
            .with_completion_gate(&gate)
            .run(
                RunInput::try_new(resume()).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(next.termination, Termination::ToolConcluded);
        assert_eq!(starts.load(Ordering::SeqCst), before + 1);
        assert_eq!(next.progress.model_turns, 0);
        assert_eq!(next.progress.mutations, 0);
        assert_eq!(next.progress.tool_calls, u32::from(needs_read));
        let saved = store.load(&key).await.unwrap().unwrap();
        assert!(!saved.tool_conclusion_pending && saved.verifications.is_empty());
        assert_eq!(saved.turn, cp.turn + 1);
        assert_eq!(saved.active_skills, cp.active_skills);
        assert_eq!(saved.skill_origins, cp.skill_origins);
        checked[needs_read as usize] = true;
    }
    assert_eq!(checked, [true, true]);
}

#[tokio::test]
async fn concluding_write_on_last_call_defers_readback_until_reconnect() {
    struct DisconnectAfterWrite(MutationTools);
    #[async_trait]
    impl Toolbox for DisconnectAfterWrite {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            if self.0.matched.load(Ordering::SeqCst) {
                return Err(Error::Adapter("session closed".into()));
            }
            self.0.catalog().await
        }
        async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
            assert_eq!(call.name, "write");
            assert!(!self.0.matched.swap(true, Ordering::SeqCst));
            self.0.execute(call, cancel).await
        }
    }
    for tool_calls in [1, 2] {
        let tools = DisconnectAfterWrite(MutationTools {
            matched: std::sync::atomic::AtomicBool::new(false),
            conclude: true,
        });
        let root = tempfile::tempdir().unwrap();
        let store = FileStore::try_new(root.path()).unwrap();
        let budget = Budget::try_new(BudgetData {
            tool_calls,
            ..Default::default()
        })
        .unwrap();
        let result = mutation_engine_with_budget(&tools, &store, budget)
            .run(
                RunInput::try_prompt(scope(), "change").unwrap(),
                CancellationToken::new(),
            )
            .await;
        if tool_calls == 2 {
            // A readback could still run. Do not fall back to the old catalog.
            assert!(matches!(result, Err(Error::Adapter(reason)) if reason == "session closed"));
        } else {
            let result = result.unwrap();
            assert_eq!(result.termination, Termination::NoProgress);
            assert_eq!(result.progress.tool_calls, 1);
            assert_eq!(result.progress.mutations, 1);
            assert_eq!(result.verifications.len(), 1);
        }
        let next = mutation_engine(&tools.0, &store)
            .run(
                RunInput::try_new(resume()).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(next.termination, Termination::ToolConcluded);
        assert_eq!(next.progress.model_turns, 0);
        assert_eq!(next.progress.tool_calls, 1);
        assert_eq!(next.progress.mutations, 0);
        assert!(next.verifications.is_empty());
    }
}

#[tokio::test]
async fn verification_readback_does_not_forward_turn_control() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let tools = MutationTools {
        matched: std::sync::atomic::AtomicBool::new(true),
        conclude: false,
    };
    let result = mutation_engine(&tools, &store)
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
}

struct OversizedTools;
#[async_trait]
impl Toolbox for OversizedTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Tools::default().catalog().await
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        ToolResult::text("x".repeat(150_000)).try_with_conclusion(true)
    }
}
#[tokio::test]
async fn oversized_adapter_and_local_results_cannot_conclude_a_turn() {
    for large_adapter in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let store = FileStore::try_new(root.path()).unwrap();
        let ordinary = Tools::default();
        let tools: &dyn Toolbox = if large_adapter {
            &OversizedTools
        } else {
            &ordinary
        };
        let first = engine(tools, &store)
            .run(
                RunInput::try_prompt(scope(), "round 1 false").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(first.termination, Termination::LocalToolPending);
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(!cp.tool_conclusion_pending);
        if large_adapter {
            assert!(
                cp.messages
                    .iter()
                    .filter_map(|m| match m.as_ref() {
                        MessageData::Tool { result, .. } => Some(result),
                        _ => None,
                    })
                    .all(|r| r.is_error && !r.concludes_turn)
            );
        }
        let PendingState::Local { token } = &cp.pending["1-c"].state else {
            panic!("local")
        };
        let mut input = resume();
        input.local_result = Some(
            LocalResult::try_new(LocalResultData {
                call_id: "1-c".into(),
                token: token.clone(),
                result: ToolResult::text(if large_adapter {
                    "small".into()
                } else {
                    "x".repeat(150_000)
                })
                .try_with_conclusion(!large_adapter)
                .unwrap(),
            })
            .unwrap(),
        );
        let result = engine(tools, &store)
            .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.output, "answer");
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(!cp.tool_conclusion_pending);
        if !large_adapter {
            assert!(cp.messages.iter().any(|m| matches!(m.as_ref(),MessageData::Tool {call_id,result,..} if call_id=="1-c" && result.is_error && !result.concludes_turn && result.text_content().starts_with("TOOL_OUTPUT_TOO_LARGE"))));
        }
    }
}

#[tokio::test]
async fn a_tool_concluded_turn_does_not_complete_an_unfinished_task() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let task = TaskState::try_new(TaskStateData {
        goal: "more work".into(),
        steps: vec![
            TaskStep::try_new(TaskStepData {
                description: "remaining".into(),
                status: StepStatus::Pending,
            })
            .unwrap(),
        ],
    })
    .unwrap();
    store
        .save(
            &scope().key().unwrap(),
            0,
            &Checkpoint::try_new(CheckpointData {
                task: Some(task.clone()),
                ..Default::default()
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let tools = MutationTools {
        matched: std::sync::atomic::AtomicBool::new(true),
        conclude: true,
    };
    let result = mutation_engine(&tools, &store)
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(result.task, Some(task.clone()));
    assert!(!task.complete());
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(cp.task, Some(task));
}

#[tokio::test]
async fn steering_replaces_a_proposed_conclusion_but_never_replays_a_completed_one() {
    struct Submit<'a>(&'a Steering);
    #[async_trait]
    impl Model for Submit<'_> {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            let revised = request.messages.iter().any(|m| matches!(m.as_ref(), MessageData::User {text} if text == "Use the updated total"));
            if !revised {
                self.0.try_submit("Use the updated total")?;
            }
            ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call(
                    "submit",
                    "finish",
                    json!({"updated": revised}),
                )?],
                ..Default::default()
            })
        }
    }
    struct Finish<'a>(&'a Steering, AtomicUsize);
    #[async_trait]
    impl Toolbox for Finish<'_> {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![ToolSpec::try_read(
                "finish",
                json!({"type":"object"}),
            )?])
        }
        async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            assert_eq!(call.arguments["updated"], true);
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.try_submit("Also show subtotals")?;
            ToolResult::text("submitted").try_with_conclusion(true)
        }
    }
    let inbox = Steering::new(scope());
    let tools = Finish(&inbox, AtomicUsize::new(0));
    let store = kirin_store::MemoryStore::default();
    let result = Engine::try_new(EngineOptions {
        model: &Submit(&inbox),
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        system: "help".into(),
        budget: Budget::default(),
    })
    .unwrap()
    .with_steering(&inbox)
    .run(
        RunInput::try_prompt(scope(), "Report a total").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(result.progress.model_turns, 2);
    assert_eq!(tools.1.load(Ordering::SeqCst), 1);
    assert_eq!(inbox.pending().as_deref(), Some("Also show subtotals"));
}
