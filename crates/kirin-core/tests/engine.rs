use async_trait::async_trait;
use kirin_core::*;
use kirin_store::{FileStore, MemoryStore};
use proptest::prelude::*;
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

struct Script {
    responses: Mutex<VecDeque<ModelResponse>>,
}
impl Script {
    fn new(responses: Vec<ModelResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
        }
    }
}
#[async_trait]
impl Model for Script {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| Error::Adapter("script exhausted".into()))
    }
}
struct Tools {
    calls: Mutex<Vec<String>>,
    value: AtomicUsize,
}
impl Default for Tools {
    fn default() -> Self {
        Self {
            calls: Mutex::new(vec![]),
            value: AtomicUsize::new(0),
        }
    }
}
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let read = ToolSpec::try_read("read", json!({"type":"object"})).unwrap();
        let mut write = ToolSpec::try_read(
            "write",
            json!({"type":"object","properties":{"value":{"type":"integer"}},"required":["value"]}),
        )
        .unwrap()
        .into_data();
        write.policy = ToolPolicy::Mutation {
            approval: true,
            verification: Verification::try_new(VerificationData {
                tool: "read".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/value".into(), json!({"$args":"/value"}))]),
            })
            .unwrap(),
        };
        let mut poll = ToolSpec::try_read("poll", json!({"type":"object"}))
            .unwrap()
            .into_data();
        poll.policy = ToolPolicy::ReadOnly { poll: true };
        let mut local = ToolSpec::try_read("local", json!({"type":"object"}))
            .unwrap()
            .into_data();
        local.local = true;
        Ok(vec![
            read,
            ToolSpec::try_new(write)?,
            ToolSpec::try_new(poll)?,
            ToolSpec::try_new(local)?,
        ])
    }
    async fn execute(&self, c: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.lock().unwrap().push(c.name.clone());
        if c.name == "write" {
            self.value.store(
                c.arguments["value"].as_u64().unwrap() as usize,
                Ordering::SeqCst,
            );
        }
        Ok(ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":self.value.load(Ordering::SeqCst)})),
            ..ToolResult::text("ok").into_data()
        })
        .unwrap())
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "team".into(),
        session: "test".into(),
    })
    .unwrap()
}
fn native_replay(reply: &mut ModelResponseData) -> Result<()> {
    let mut blocks = vec![];
    if let Some(reasoning) = &reply.reasoning {
        blocks.push(ReplayBlockData::Reasoning {
            text: reasoning.text.clone(),
            signature: Some("PRIVATE_SIGNATURE".into()),
        });
    }
    blocks.push(ReplayBlockData::RedactedReasoning {
        data: "PRIVATE_OPAQUE_DATA".into(),
    });
    if !reply.text.is_empty() {
        blocks.push(ReplayBlockData::Text {
            text: reply.text.clone(),
        });
    }
    blocks.extend(
        reply
            .calls
            .iter()
            .cloned()
            .map(|call| ReplayBlockData::ToolCall { call }),
    );
    reply.replay = Some(AssistantReplay::try_new(AssistantReplayData {
        format: "messages-v1".into(),
        model: "test".into(),
        blocks,
    })?);
    Ok(())
}
fn call(id: &str, name: &str, args: serde_json::Value) -> ModelResponse {
    ModelResponse::try_new(ModelResponseData {
        calls: vec![ToolCall::try_call(id, name, args).unwrap()],
        ..Default::default()
    })
    .unwrap()
}
fn done() -> ModelResponse {
    ModelResponse::try_new(ModelResponseData {
        text: "done".into(),
        ..Default::default()
    })
    .unwrap()
}
fn engine<'a>(
    model: &'a dyn Model,
    tools: &'a dyn Toolbox,
    store: &'a dyn CheckpointStore,
) -> Engine<'a> {
    engine_with_budget(model, tools, store, BudgetData::default())
}
fn engine_with_budget<'a>(
    model: &'a dyn Model,
    tools: &'a dyn Toolbox,
    store: &'a dyn CheckpointStore,
    budget: BudgetData,
) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model,
        tools,
        store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(budget).unwrap(),
        system: "Be useful".into(),
    })
    .unwrap()
}

struct GuidedTools {
    instructions: String,
}
#[async_trait]
impl Toolbox for GuidedTools {
    fn instructions(&self) -> Result<String> {
        Ok(self.instructions.clone())
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"contents":[{"blob":"SECRET_BINARY_PAYLOAD"}]})),
            model_text: Some("Binary resource description".into()),
            ..ToolResult::text("Binary resource description").into_data()
        })
    }
}

#[tokio::test]
async fn adapter_guidance_is_literal_and_compaction_uses_model_projections() {
    struct Inspect {
        turns: AtomicUsize,
        summaries: AtomicUsize,
    }
    #[async_trait]
    impl Model for Inspect {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize conversation") {
                let encoded = serde_json::to_string(&request.messages)?;
                assert!(encoded.contains("Binary resource description"));
                assert!(!encoded.contains("SECRET_BINARY_PAYLOAD"));
                assert!(!encoded.contains("REPLAY_ONLY_REASONING"));
                assert!(!encoded.contains("PRIVATE_SIGNATURE"));
                assert!(!encoded.contains("PRIVATE_OPAQUE_DATA"));
                self.summaries.fetch_add(1, Ordering::SeqCst);
                return ModelResponse::try_new(ModelResponseData {
                    text: "Read resources; continue.".into(),
                    ..Default::default()
                });
            }
            assert!(request.system.contains("Host policy first"));
            assert!(request.system.contains("Adapter guidance"));
            assert!(request.system.contains("literal {server} ${value}"));
            let turn = self.turns.fetch_add(1, Ordering::SeqCst);
            Ok(if turn < 2 {
                let mut reply =
                    call(&format!("read-{turn}"), "read", json!({"turn":turn})).into_data();
                reply.reasoning = Some(ModelReasoning::try_new(ModelReasoningData {
                    text: "REPLAY_ONLY_REASONING".into(),
                })?);
                native_replay(&mut reply)?;
                ModelResponse::try_new(reply)?
            } else {
                done()
            })
        }
    }
    let model = Inspect {
        turns: AtomicUsize::new(0),
        summaries: AtomicUsize::new(0),
    };
    let tools = GuidedTools {
        instructions: "literal {server} ${value}".into(),
    };
    let store = MemoryStore::default();
    let options = |tools| EngineOptions {
        model: &model,
        tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(BudgetData {
            history_messages: 4,
            ..Default::default()
        })
        .unwrap(),
        system: "Host policy first".into(),
    };
    let engine = Engine::try_new(options(&tools)).unwrap();
    let result = engine
        .run(
            RunInput::try_prompt(scope(), "Read resources").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(model.summaries.load(Ordering::SeqCst), 1);
    let oversized = GuidedTools {
        instructions: "x".repeat(200_001),
    };
    assert!(Engine::try_new(options(&oversized)).is_err());
}

#[tokio::test]
async fn pruning_keeps_adapter_presentations_through_engine_and_file_store_reopen() {
    struct Inspect {
        expected: ToolResult,
        calls: AtomicUsize,
    }
    #[async_trait]
    impl Model for Inspect {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            assert!(!request.system.starts_with("Summarize"));
            let results = request
                .messages
                .iter()
                .filter_map(|message| match message.as_ref() {
                    MessageData::Tool { result, .. } => Some(result),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(results.len(), 2);
            assert_eq!(results[0], &self.expected);
            assert_eq!(results[0].model_content()?, "concise evidence");
            assert!(
                results[1]
                    .text_content()
                    .contains("older read result omitted")
            );
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(done())
        }
    }

    let root = tempfile::tempdir().unwrap();
    let store = kirin_store::FileStore::try_new(root.path()).unwrap();
    let key = scope().key().unwrap();
    let protected = ToolResult::try_new(ToolResultData {
        model_text: Some("concise evidence".into()),
        meta: Some(json!({"view":"evidence", "source":"read"})),
        ..ToolResult::text("retained canonical text ".repeat(100)).into_data()
    })
    .unwrap();
    let mut messages = vec![
        Message::try_new(MessageData::User {
            text: "read evidence".into(),
        })
        .expect("valid message"),
    ];
    for (id, result) in [
        ("protected", protected.clone()),
        ("plain", ToolResult::text("plain old text ".repeat(100))),
    ] {
        messages.push(
            Message::try_new(MessageData::Assistant {
                replay: None,
                reasoning: None,
                text: String::new(),
                calls: vec![ToolCall::try_call(id, "read", json!({})).unwrap()],
            })
            .expect("valid message"),
        );
        messages.push(
            Message::try_new(MessageData::Tool {
                call_id: id.into(),
                result,
                read_only: true,
            })
            .expect("valid message"),
        );
    }
    messages.extend((0..4).map(|_| {
        Message::try_new(MessageData::User {
            text: "recent history".into(),
        })
        .expect("valid message")
    }));
    store
        .save(
            &key,
            0,
            &Checkpoint::try_new(CheckpointData {
                messages,
                ..Default::default()
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let model = Inspect {
        expected: protected.clone(),
        calls: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(BudgetData {
            prune_threshold: 200,
            prune_head: 50,
            prune_tail: 20,
            prune_min_reclaim: 100,
            ..Default::default()
        })
        .unwrap(),
        system: "Help".into(),
    })
    .unwrap();
    let result = engine
        .run(
            RunInput::try_prompt(scope(), "continue").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.compactions, 0);
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    assert!(tools.calls.lock().unwrap().is_empty());
    drop(store);

    let reopened = kirin_store::FileStore::try_new(root.path()).unwrap();
    let checkpoint = reopened.load(&key).await.unwrap().unwrap();
    checkpoint.validate().unwrap();
    let results = checkpoint
        .messages
        .iter()
        .filter_map(|message| match message.as_ref() {
            MessageData::Tool { result, .. } => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results[0], &protected);
    assert!(
        results[1]
            .text_content()
            .contains("older read result omitted")
    );
}

struct BatchTools {
    tools: Tools,
    approve_second: bool,
    reject_readback: bool,
}
#[async_trait]
impl Toolbox for BatchTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut catalog = self.tools.catalog().await?;
        let mut write = catalog
            .iter()
            .find(|t| t.name == "write")
            .unwrap()
            .to_data();
        if let ToolPolicy::Mutation { approval, .. } = &mut write.policy {
            *approval = false;
        }
        catalog.retain(|t| t.name != "write");
        catalog.push(ToolSpec::try_new(write.clone())?);
        write.name = "second_write".into();
        if let ToolPolicy::Mutation { approval, .. } = &mut write.policy {
            *approval = self.approve_second;
        }
        catalog.push(ToolSpec::try_new(write)?);
        Ok(catalog)
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        if call.name == "read" && self.reject_readback {
            self.tools.calls.lock().unwrap().push("read".into());
            return Ok(ToolResult::error("temporarily unavailable"));
        }
        if call.name == "second_write" {
            let mut data = call.to_data();
            data.name = "write".into();
            return self.tools.execute(&ToolCall::try_new(data)?, cancel).await;
        }
        self.tools.execute(call, cancel).await
    }
}
fn write_batch() -> ModelResponse {
    ModelResponse::try_new(ModelResponseData {
        calls: vec![
            ToolCall::try_call("first", "write", json!({"value":1})).unwrap(),
            ToolCall::try_call("second", "second_write", json!({"value":2})).unwrap(),
        ],
        ..Default::default()
    })
    .unwrap()
}
#[tokio::test]
async fn every_mutation_is_verified_before_the_next_batch_call_changes_state() {
    let model = Script::new(vec![write_batch(), done()]);
    let tools = BatchTools {
        tools: Tools::default(),
        approve_second: false,
        reject_readback: false,
    };
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "make both changes").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert!(result.verifications.is_empty());
    assert_eq!(
        *tools.tools.calls.lock().unwrap(),
        ["write", "read", "write", "read"]
    );
    let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    validate_messages(&checkpoint.messages, false).unwrap();
    assert!(checkpoint.pending.is_empty());
}
#[tokio::test]
async fn a_later_approval_does_not_defer_an_already_executed_mutations_readback() {
    let model = Script::new(vec![write_batch()]);
    let tools = BatchTools {
        tools: Tools::default(),
        approve_second: true,
        reject_readback: false,
    };
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "make both changes").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ApprovalPending);
    assert!(result.verifications.is_empty());
    assert_eq!(*tools.tools.calls.lock().unwrap(), ["write", "read"]);
}
#[tokio::test]
async fn a_failed_readback_pauses_remaining_mutations_and_keeps_the_obligation() {
    let model = Script::new(vec![write_batch(), done()]);
    let tools = BatchTools {
        tools: Tools::default(),
        approve_second: false,
        reject_readback: true,
    };
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "make both changes").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(result.verifications.len(), 1);
    assert!(result.pending.is_empty());
    assert_eq!(*tools.tools.calls.lock().unwrap(), ["write", "read"]);
    let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    validate_messages(&checkpoint.messages, false).unwrap();
    assert_eq!(checkpoint.verifications.len(), 1);
}

#[tokio::test]
async fn excessive_binding_depth_preserves_the_verification_without_replaying_a_mutation() {
    struct DeepVerificationTools(Mutex<Vec<String>>);
    #[async_trait]
    impl Toolbox for DeepVerificationTools {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            let read = ToolSpec::try_read("read", json!({"type":"object"}))?;
            let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
            write.policy = ToolPolicy::Mutation {
                approval: false,
                verification: Verification::try_new(VerificationData {
                    tool: "read".into(),
                    arguments: json!({"payload":{"$args":""}}),
                    expected: [("".into(), json!(null))].into(),
                })?,
            };
            Ok(vec![read, ToolSpec::try_new(write)?])
        }
        async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.0.lock().unwrap().push(call.name.clone());
            Ok(ToolResult::text("done"))
        }
    }
    let arguments = (0..64).fold(json!(null), |v, _| json!({"child":v}));
    let tools = DeepVerificationTools(Mutex::new(vec![]));
    let dir = tempfile::tempdir().unwrap();
    for (index, prompt) in ["write", "resume after reopen"].into_iter().enumerate() {
        let mut responses = vec![];
        if index == 0 {
            responses.push(call("mutation", "write", arguments.clone()));
        }
        // Two blocked completion attempts exhaust the no-progress budget;
        // the third response supplies the final partial-result summary.
        responses.extend([done(), done(), done()]);
        let model = Script::new(responses);
        let store = FileStore::try_new(dir.path()).unwrap();
        let result = engine(&model, &tools, &store)
            .run(
                RunInput::try_prompt(scope(), prompt).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::NoProgress);
        assert!(result.pending.is_empty());
        assert_eq!(result.verifications.len(), 1);
        let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        validate_messages(&checkpoint.messages, false).unwrap();
        assert_eq!(checkpoint.verifications.len(), 1);
        assert_eq!(*tools.0.lock().unwrap(), ["write"]);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn mutation_batches_preserve_order_and_stop_at_failed_verification(
        values in prop::collection::vec(0usize..1000, 2..13),
        reject_readback in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let calls = values.iter().enumerate().map(|(index, value)| {
                ToolCall::try_call(&format!("write-{index}"), "write", json!({"value":value})).unwrap()
            }).collect();
            let batch = ModelResponse::try_new(ModelResponseData { calls, ..Default::default() }).unwrap();
            let model = Script::new(vec![batch, done()]);
            let tools = BatchTools { tools: Tools::default(), approve_second: false, reject_readback };
            let store = MemoryStore::default();
            let e = Engine::try_new(EngineOptions {
                model: &model, tools: &tools, store: &store, skills: None,
                events: &NoEvents, system: "Be useful".into(),
                budget: Budget::try_new(BudgetData { same_call: 32, ..Default::default() }).unwrap(),
            }).unwrap();
            let result = e.run(
                RunInput::try_prompt(scope(), "apply these updates in order").unwrap(),
                CancellationToken::new(),
            ).await.unwrap();
            // Independent oracle: one failed read stops the batch after its first
            // write. Otherwise every requested value must be written and read.
            let completed = if reject_readback { 1 } else { values.len() };
            let expected_calls: Vec<&str> = (0..completed).flat_map(|_| ["write", "read"]).collect();
            let actual_calls = tools.tools.calls.lock().unwrap().clone();
            prop_assert_eq!(actual_calls, expected_calls);
            prop_assert_eq!(tools.tools.value.load(Ordering::SeqCst), values[completed - 1]);
            prop_assert_eq!(result.termination, if reject_readback { Termination::NoProgress } else { Termination::FinalResponse });
            prop_assert_eq!(result.verifications.len(), usize::from(reject_readback));
            let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
            prop_assert!(checkpoint.pending.is_empty());
            prop_assert_eq!(checkpoint.verifications.len(), usize::from(reject_readback));
            prop_assert!(validate_messages(&checkpoint.messages, false).is_ok());
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn approvals_are_bound_and_resume_the_original_call_then_verify() {
    let model = Script::new(vec![call("1", "write", json!({"value":7})), done()]);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let e = engine(&model, &tools, &store);
    let pending = e
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(pending.termination, Termination::ApprovalPending);
    assert!(tools.calls.lock().unwrap().is_empty());
    let intent = match &pending.pending[0].state {
        PendingState::Approval { intent } => intent.clone(),
        _ => panic!(),
    };
    let mut wrong = RunInput::try_prompt(scope(), "placeholder")
        .unwrap()
        .into_data();
    wrong.prompt = None;
    wrong.approved.insert(digest("unrelated-intent"));
    let still_pending = e
        .run(RunInput::try_new(wrong).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(still_pending.termination, Termination::ApprovalPending);
    assert!(tools.calls.lock().unwrap().is_empty());
    let mut resume = RunInput::try_prompt(scope(), "placeholder")
        .unwrap()
        .into_data();
    resume.prompt = None;
    resume.approved.insert(intent);
    let result = e
        .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(*tools.calls.lock().unwrap(), vec!["write", "read"]);
    assert!(
        store
            .load(&scope().key().unwrap())
            .await
            .unwrap()
            .unwrap()
            .verifications
            .is_empty()
    );
}
struct RevisedTools {
    inner: Tools,
    write: ToolSpec,
}
#[async_trait]
impl Toolbox for RevisedTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut catalog = self.inner.catalog().await?;
        *catalog.iter_mut().find(|t| t.name == "write").unwrap() = self.write.clone();
        Ok(catalog)
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        self.inner.execute(call, cancel).await
    }
}

#[tokio::test]
async fn pending_approval_cannot_be_bypassed_by_replacing_the_tool() {
    let original = Tools::default();
    let mut revised = original
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.name == "write")
        .unwrap()
        .into_data();
    revised.description = "Changed operation".into();
    let mut relaxed = revised.clone();
    let ToolPolicy::Mutation { approval, .. } = &mut relaxed.policy else {
        unreachable!()
    };
    *approval = false;
    let mut read = revised.clone();
    read.policy = ToolPolicy::ReadOnly { poll: false };
    let mut local = read.clone();
    local.local = true;
    for definition in [relaxed, read, local, revised] {
        let tools = RevisedTools {
            inner: Tools::default(),
            write: ToolSpec::try_new(definition).unwrap(),
        };
        for decision in [None, Some(false), Some(true)] {
            let model = Script::new(vec![call("1", "write", json!({"value":7})), done()]);
            let store = MemoryStore::default();
            let pending = engine(&model, &original, &store)
                .run(
                    RunInput::try_prompt(scope(), "change").unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let PendingState::Approval { intent } = &pending.pending[0].state else {
                panic!()
            };
            let mut resume = RunInput::try_prompt(scope(), "placeholder")
                .unwrap()
                .into_data();
            resume.prompt = None;
            match decision {
                Some(true) => {
                    resume.approved.insert(intent.clone());
                }
                Some(false) => {
                    resume.rejected.insert(intent.clone());
                }
                None => {}
            }
            let result = engine(&model, &tools, &store)
                .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
                .await
                .unwrap();
            assert!(tools.inner.calls.lock().unwrap().is_empty());
            assert!(result.verifications.is_empty());
            if decision != Some(false)
                && matches!(
                    tools.write.policy,
                    ToolPolicy::Mutation { approval: true, .. }
                )
            {
                assert_eq!(result.termination, Termination::ApprovalPending);
                assert!(
                    matches!(&result.pending[0].state, PendingState::Approval { intent: new } if new != intent)
                );
                continue;
            }
            assert_eq!(result.termination, Termination::FinalResponse);
            let expected = if decision == Some(false) {
                "APPROVAL_REJECTED"
            } else {
                "TOOL_DEFINITION_CHANGED"
            };
            let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
            assert!(cp.messages.iter().any(|m| matches!(m.as_ref(),
                MessageData::Tool { call_id, result, read_only: false }
                if call_id == "1" && result.is_error && result.text_content().starts_with(expected)
            )));
        }
    }
}
fn verify_local_write() -> Verification {
    Verification::try_new(VerificationData {
        tool: "read".into(),
        arguments: json!({"id": {"$result": "/id"}}),
        expected: BTreeMap::from([("/value".into(), json!({"$args":"/value"}))]),
    })
    .unwrap()
}

#[tokio::test]
async fn local_mutation_keeps_its_result_binding_after_reclassification() {
    let model = Script::new(vec![call("1", "write", json!({"value":7})), done()]);
    let store = MemoryStore::default();
    let mut write = ToolSpec::try_read("write", json!({"type":"object"}))
        .unwrap()
        .into_data();
    write.local = true;
    let read = ToolSpec::try_new(write.clone()).unwrap();
    write.policy = ToolPolicy::Mutation {
        approval: false,
        verification: verify_local_write(),
    };
    let mut tools = RevisedTools {
        inner: Tools::default(),
        write: ToolSpec::try_new(write).unwrap(),
    };
    let pending = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let PendingState::Local { token } = &pending.pending[0].state else {
        panic!()
    };
    tools.inner.value.store(7, Ordering::SeqCst);
    tools.write = read;
    let mut resume = RunInput::try_prompt(scope(), "placeholder")
        .unwrap()
        .into_data();
    resume.prompt = None;
    resume.local_result = Some(
        LocalResult::try_new(LocalResultData {
            call_id: "1".into(),
            token: token.clone(),
            result: ToolResult::try_new(ToolResultData {
                structured_content: Some(json!({"id":"created"})),
                ..ToolResult::text("ok").into_data()
            })
            .unwrap(),
        })
        .unwrap(),
    );
    let result = engine(&model, &tools, &store)
        .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    assert!(result.verifications.is_empty());
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(*tools.inner.calls.lock().unwrap(), ["read"]);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(cp.messages.iter().any(|m| matches!(m.as_ref(),
        MessageData::Tool { call_id, read_only: false, .. } if call_id == "1"
    )));
    assert!(cp.messages.iter().any(|m| matches!(m.as_ref(),
        MessageData::Assistant { calls, .. } if calls.iter().any(|c| c.name == "read" && c.arguments == json!({"id":"created"}))
    )));
}

#[tokio::test]
async fn compaction_does_not_free_a_call_id_still_needed_for_verification() {
    let model = Script::new(vec![call("1", "local", json!({}))]);
    let store = MemoryStore::default();
    let tools = Tools::default();
    let cp = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Context {
                text: "Earlier write pending verification".into(),
            })
            .unwrap(),
        ],
        verifications: vec![
            PendingVerification::try_new(PendingVerificationData {
                mutation_id: "1".into(),
                verification: verify_local_write(),
                arguments: json!({"value":7}),
                result: None,
            })
            .unwrap(),
        ],
        ..Default::default()
    })
    .unwrap();
    store.save(&scope().key().unwrap(), 0, &cp).await.unwrap();
    let result = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "continue").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FatalError);
    assert!(result.pending.is_empty());
    assert_eq!(result.verifications, cp.verifications);
    assert!(tools.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cached_reads_are_invalidated_by_mutations_and_pollers_are_fresh() {
    let model = Script::new(vec![
        call("1", "read", json!({})),
        call("2", "read", json!({})),
        call("3", "poll", json!({})),
        call("4", "poll", json!({})),
        done(),
    ]);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let r = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "read").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.termination, Termination::FinalResponse);
    assert_eq!(r.progress.cache_hits, 1);
    assert_eq!(*tools.calls.lock().unwrap(), vec!["read", "poll", "poll"]);
}
#[tokio::test]
async fn local_result_requires_matching_token_and_can_only_settle_once() {
    let model = Script::new(vec![call("1", "local", json!({})), done()]);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let e = engine(&model, &tools, &store);
    let r = e
        .run(
            RunInput::try_prompt(scope(), "local").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.termination, Termination::LocalToolPending);
    let token = match &r.pending[0].state {
        PendingState::Local { token } => token.clone(),
        _ => panic!(),
    };
    let mut resume = RunInput::try_prompt(scope(), "placeholder")
        .unwrap()
        .into_data();
    resume.prompt = None;
    resume.local_result = Some(
        LocalResult::try_new(LocalResultData {
            call_id: "1".into(),
            token: digest("wrong"),
            result: ToolResult::text("ok"),
        })
        .unwrap(),
    );
    assert!(
        e.run(
            RunInput::try_new(resume.clone()).unwrap(),
            CancellationToken::new()
        )
        .await
        .is_err()
    );
    let mut local = resume.local_result.take().unwrap().into_data();
    local.token = token;
    resume.local_result = Some(LocalResult::try_new(local).unwrap());
    assert_eq!(
        e.run(
            RunInput::try_new(resume.clone()).unwrap(),
            CancellationToken::new()
        )
        .await
        .unwrap()
        .termination,
        Termination::FinalResponse
    );
    assert!(
        e.run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
            .await
            .is_err()
    );
}
#[tokio::test]
async fn cancellation_before_execution_dispatches_nothing() {
    let model = Script::new(vec![done()]);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let r = engine(&model, &tools, &store)
        .run(RunInput::try_prompt(scope(), "hello").unwrap(), cancel)
        .await
        .unwrap();
    assert_eq!(r.termination, Termination::Cancelled);
    assert!(tools.calls.lock().unwrap().is_empty());
}
#[tokio::test]
async fn unknown_tool_never_dispatches() {
    let model = Script::new(vec![call("1", "unknown", json!({})), done()]);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let r = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.termination, Termination::FinalResponse);
    assert!(tools.calls.lock().unwrap().is_empty());
}
struct FailingStore;
struct TestLease;
impl SessionLease for TestLease {}
#[async_trait]
impl CheckpointStore for FailingStore {
    async fn acquire(&self, _: &str) -> Result<Box<dyn SessionLease>> {
        Ok(Box::new(TestLease))
    }
    async fn load(&self, _: &str) -> Result<Option<Checkpoint>> {
        Ok(None)
    }
    async fn save(&self, _: &str, _: u64, _: &Checkpoint) -> Result<u64> {
        Err(Error::Adapter("storage unavailable".into()))
    }
    async fn load_revision(&self, _: &str, _: u64) -> Result<Checkpoint> {
        Err(Error::Integrity)
    }
}
#[tokio::test]
async fn failed_durable_save_prevents_any_tool_dispatch() {
    let model = Script::new(vec![call("1", "read", json!({}))]);
    let tools = Tools::default();
    assert!(
        engine(&model, &tools, &FailingStore)
            .run(
                RunInput::try_prompt(scope(), "go").unwrap(),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    assert!(tools.calls.lock().unwrap().is_empty());
}
struct PolicyTools {
    inner: Tools,
    local_write: bool,
}
#[async_trait]
impl Toolbox for PolicyTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut out = vec![];
        for t in self.inner.catalog().await? {
            let mut d = t.into_data();
            if d.name == "write" {
                if let ToolPolicy::Mutation { approval, .. } = &mut d.policy {
                    *approval = false;
                }
                d.local = self.local_write;
            }
            out.push(ToolSpec::try_new(d)?);
        }
        Ok(out)
    }
    async fn execute(&self, c: &ToolCall, t: CancellationToken) -> Result<ToolResult> {
        self.inner.execute(c, t).await
    }
}
#[tokio::test]
async fn mutation_invalidates_cached_reads_and_local_mutations_are_counted() {
    let model = Script::new(vec![
        call("1", "read", json!({})),
        call("2", "write", json!({"value":7})),
        call("3", "read", json!({})),
        done(),
    ]);
    let tools = PolicyTools {
        inner: Tools::default(),
        local_write: false,
    };
    let store = MemoryStore::default();
    let r = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.progress.mutations, 1);
    assert_eq!(r.progress.cache_hits, 0);
    assert_eq!(
        *tools.inner.calls.lock().unwrap(),
        vec!["read", "write", "read", "read"]
    );
    let model = Script::new(vec![call("1", "write", json!({"value":7}))]);
    let tools = PolicyTools {
        inner: Tools::default(),
        local_write: true,
    };
    let store = MemoryStore::default();
    let r = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.termination, Termination::LocalToolPending);
    assert_eq!(r.progress.mutations, 1);
    assert_eq!(r.progress.tool_calls, 1);
}
#[tokio::test(start_paused = true)]
async fn work_deadline_during_dispatch_save_skips_the_batch_without_a_phantom_write() {
    struct SlowDispatch(MemoryStore);
    #[async_trait]
    impl CheckpointStore for SlowDispatch {
        async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
            self.0.acquire(key).await
        }
        async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
            self.0.load(key).await
        }
        async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
            self.0.load_revision(key, revision).await
        }
        async fn save(&self, key: &str, expected: u64, cp: &Checkpoint) -> Result<u64> {
            let revision = self.0.save(key, expected, cp).await?;
            if cp
                .pending
                .values()
                .any(|p| matches!(p.state, PendingState::Started))
            {
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            }
            Ok(revision)
        }
    }
    for first in ["write", "read"] {
        let args = if first == "write" {
            json!({"value":7})
        } else {
            json!({})
        };
        let mut batch = call("z", first, args).into_data();
        batch
            .calls
            .push(ToolCall::try_call("a", "read", json!({})).unwrap());
        let model = Script::new(vec![ModelResponse::try_new(batch).unwrap(), done()]);
        let tools = PolicyTools {
            inner: Tools::default(),
            local_write: false,
        };
        let store = SlowDispatch(MemoryStore::default());
        let result = engine_with_budget(
            &model,
            &tools,
            &store,
            BudgetData {
                wall_time_ms: 150,
                finalization_ms: 100,
                ..Default::default()
            },
        )
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(tools.inner.calls.into_inner().unwrap().is_empty());
        assert_eq!(result.budget_exhausted_by.as_deref(), Some("wall_time"));
        assert_eq!(result.progress.mutations, 0);
        assert_eq!(result.progress.tool_calls, 0);
        assert_eq!(result.output, "done");
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(cp.pending.is_empty() && cp.verifications.is_empty());
        let skipped: Vec<_> = cp
            .messages
            .iter()
            .filter_map(|m| match m.as_ref() {
                MessageData::Tool {
                    call_id, result, ..
                } if result.text_content().starts_with("TOOL_NOT_STARTED") => {
                    Some(call_id.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(skipped, ["z", "a"]);
    }
}
#[derive(Default)]
struct SlowMutation {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    calls: Mutex<Vec<String>>,
}
#[async_trait]
impl Toolbox for SlowMutation {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        PolicyTools {
            inner: Tools::default(),
            local_write: false,
        }
        .catalog()
        .await
    }
    async fn execute(&self, c: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.lock().unwrap().push(c.name.clone());
        if c.name == "write" {
            self.started.notify_one();
            self.release.notified().await;
        }
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":7})),
            ..ToolResult::text("ok").into_data()
        })
    }
}
#[tokio::test(start_paused = true)]
async fn work_deadline_during_a_dispatched_write_still_allows_readback() {
    let model = Script::new(vec![call("1", "write", json!({"value":7})), done()]);
    let tools = SlowMutation::default();
    let store = MemoryStore::default();
    let e = engine_with_budget(
        &model,
        &tools,
        &store,
        BudgetData {
            wall_time_ms: 150,
            finalization_ms: 100,
            ..Default::default()
        },
    );
    let running = e.run(
        RunInput::try_prompt(scope(), "go").unwrap(),
        CancellationToken::new(),
    );
    let finish_write = async {
        tools.started.notified().await;
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        tools.release.notify_one();
    };
    let (result, _) = tokio::join!(running, finish_write);
    let result = result.unwrap();
    assert_eq!(result.budget_exhausted_by.as_deref(), Some("wall_time"));
    assert_eq!(result.progress.mutations, 1);
    assert_eq!(*tools.calls.lock().unwrap(), ["write", "read"]);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(cp.pending.is_empty() && cp.verifications.is_empty());
}
#[tokio::test]
async fn cancellation_during_mutation_waits_for_readback_and_cannot_run_concurrently() {
    let model = Script::new(vec![call("1", "write", json!({"value":7})), done()]);
    let tools = SlowMutation::default();
    let store = MemoryStore::default();
    let cancel = CancellationToken::new();
    let e = engine(&model, &tools, &store);
    let running = e.run(RunInput::try_prompt(scope(), "go").unwrap(), cancel.clone());
    let control = async {
        tools.started.notified().await;
        assert!(matches!(
            e.run(
                RunInput::try_prompt(scope(), "race").unwrap(),
                CancellationToken::new()
            )
            .await,
            Err(Error::Conflict)
        ));
        cancel.cancel();
        tools.release.notify_one();
    };
    let (result, _) = tokio::join!(running, control);
    let result = result.unwrap();
    assert_eq!(result.termination, Termination::Cancelled);
    assert_eq!(*tools.calls.lock().unwrap(), vec!["write", "read"]);
    assert!(
        store
            .load(&scope().key().unwrap())
            .await
            .unwrap()
            .unwrap()
            .verifications
            .is_empty()
    );
}
#[tokio::test(start_paused = true)]
async fn model_deadlines_signal_each_adapter_before_dropping_its_request() {
    #[derive(Default)]
    struct Slow {
        first: Mutex<Option<CancellationToken>>,
        dropped: Mutex<Vec<(&'static str, bool)>>,
    }
    struct Pending<'a>(&'a Slow, &'static str, CancellationToken);
    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            self.0
                .dropped
                .lock()
                .unwrap()
                .push((self.1, self.2.is_cancelled()));
        }
    }
    #[async_trait]
    impl Model for Slow {
        async fn complete(
            &self,
            r: ModelRequest,
            child: CancellationToken,
        ) -> Result<ModelResponse> {
            if self.first.lock().unwrap().is_none() {
                *self.first.lock().unwrap() = Some(child);
                let mut reply = call("read", "read", json!({})).into_data();
                reply.input_tokens = Budget::default().context_tokens;
                return ModelResponse::try_new(reply);
            }
            let phase = if r.system.starts_with("Summarize conversation") {
                "summary"
            } else if r.tools.is_empty() {
                "finalizer"
            } else {
                "work"
            };
            let _pending = Pending(self, phase, child);
            std::future::pending().await
        }
    }
    let model = Slow::default();
    let parent = CancellationToken::new();
    let tools = Tools::default();
    let result = engine(&model, &tools, &MemoryStore::default())
        .run(RunInput::try_prompt(scope(), "go").unwrap(), parent.clone())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert!(!parent.is_cancelled());
    assert!(!model.first.into_inner().unwrap().unwrap().is_cancelled());
    assert_eq!(tools.calls.into_inner().unwrap(), ["read"]);
    assert_eq!(
        model.dropped.into_inner().unwrap(),
        [("summary", true), ("work", true), ("finalizer", true)]
    );
}

#[tokio::test(start_paused = true)]
async fn timed_out_reads_signal_the_adapter_before_retry_or_verification_exit() {
    #[derive(Default)]
    struct SlowReads {
        calls: Mutex<Vec<(String, CancellationToken)>>,
        dropped: Mutex<Vec<bool>>,
    }
    struct Pending<'a>(&'a SlowReads, CancellationToken);
    impl Drop for Pending<'_> {
        fn drop(&mut self) {
            self.0.dropped.lock().unwrap().push(self.1.is_cancelled());
        }
    }
    #[async_trait]
    impl Toolbox for SlowReads {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            PolicyTools {
                inner: Tools::default(),
                local_write: false,
            }
            .catalog()
            .await
        }
        async fn execute(&self, call: &ToolCall, token: CancellationToken) -> Result<ToolResult> {
            self.calls
                .lock()
                .unwrap()
                .push((call.name.clone(), token.clone()));
            if call.name == "read" && self.dropped.lock().unwrap().is_empty() {
                let _pending = Pending(self, token);
                return std::future::pending().await;
            }
            Ok(ToolResult::text("ok"))
        }
    }
    for write in [false, true] {
        let first = if write {
            call("1", "write", json!({"value":7}))
        } else {
            call("1", "read", json!({}))
        };
        let model = Script::new(vec![first, done()]);
        let tools = SlowReads::default();
        let store = MemoryStore::default();
        let parent = CancellationToken::new();
        let result = engine_with_budget(
            &model,
            &tools,
            &store,
            BudgetData {
                tool_calls: 2,
                tool_timeout_ms: 10,
                ..Default::default()
            },
        )
        .run(RunInput::try_prompt(scope(), "go").unwrap(), parent.clone())
        .await
        .unwrap();
        assert_eq!(tools.dropped.into_inner().unwrap(), [true]);
        assert!(!parent.is_cancelled());
        let calls = tools.calls.into_inner().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, if write { "write" } else { "read" });
        assert_eq!(calls[1].0, "read");
        assert_eq!(calls[0].1.is_cancelled(), !write);
        assert_eq!(calls[1].1.is_cancelled(), write);
        assert_eq!(result.progress.retries, u32::from(!write));
        let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert_eq!(checkpoint.verifications.len(), usize::from(write));
    }
}

#[tokio::test(start_paused = true)]
async fn stalled_catalog_refresh_respects_cancellation_and_reserved_finalization_time() {
    struct Stalled {
        tools: Tools,
        after_read: bool,
        admitted: AtomicUsize,
        cancel: Option<CancellationToken>,
    }
    #[async_trait]
    impl Toolbox for Stalled {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            let first = self.admitted.fetch_add(1, Ordering::SeqCst) == 0;
            if first || (self.after_read && self.tools.calls.lock().unwrap().is_empty()) {
                return self.tools.catalog().await;
            }
            if let Some(token) = &self.cancel {
                token.cancel();
            }
            std::future::pending().await
        }
        async fn execute(&self, call: &ToolCall, token: CancellationToken) -> Result<ToolResult> {
            self.tools.execute(call, token).await
        }
    }
    for after_read in [false, true] {
        for cancelling in [false, true] {
            let cancel = CancellationToken::new();
            let tools = Stalled {
                tools: Tools::default(),
                after_read,
                admitted: AtomicUsize::new(0),
                cancel: cancelling.then(|| cancel.clone()),
            };
            let mut replies = vec![];
            if after_read {
                replies.push(call("once", "read", json!({})));
            }
            replies.push(done());
            let model = Script::new(replies);
            let start = tokio::time::Instant::now();
            let store = MemoryStore::default();
            let result = engine_with_budget(
                &model,
                &tools,
                &store,
                BudgetData {
                    wall_time_ms: 150,
                    finalization_ms: 100,
                    ..Default::default()
                },
            )
            .run(RunInput::try_prompt(scope(), "go").unwrap(), cancel)
            .await
            .unwrap();
            assert_eq!(result.progress.model_turns, u32::from(after_read));
            assert_eq!(
                tools.tools.calls.lock().unwrap().len(),
                usize::from(after_read)
            );
            if cancelling {
                assert_eq!(result.termination, Termination::Cancelled);
                assert!(start.elapsed() < std::time::Duration::from_millis(50));
                assert_eq!(model.responses.lock().unwrap().len(), 1);
            } else {
                assert_eq!(result.termination, Termination::BudgetExhausted);
                assert_eq!(result.budget_exhausted_by.as_deref(), Some("wall_time"));
                assert_eq!(result.output, "done");
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_catalog_refresh_after_a_write_preserves_verification() {
    struct CancelAfterWrite(PolicyTools, CancellationToken);
    #[async_trait]
    impl Toolbox for CancelAfterWrite {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            if self.0.inner.calls.lock().unwrap().len() == 1 && !self.1.is_cancelled() {
                self.1.cancel();
                tokio::task::yield_now().await;
            }
            self.0.catalog().await
        }

        async fn execute(&self, call: &ToolCall, token: CancellationToken) -> Result<ToolResult> {
            self.0.execute(call, token).await
        }
    }

    let cancel = CancellationToken::new();
    let tools = CancelAfterWrite(
        PolicyTools {
            inner: Tools::default(),
            local_write: false,
        },
        cancel.clone(),
    );
    let model = Script::new(vec![call("once", "write", json!({"value":7}))]);
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .run(RunInput::try_prompt(scope(), "go").unwrap(), cancel)
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::Cancelled);
    assert_eq!(*tools.0.inner.calls.lock().unwrap(), ["write", "read"]);
    assert!(
        store
            .load(&scope().key().unwrap())
            .await
            .unwrap()
            .unwrap()
            .verifications
            .is_empty()
    );
}

#[tokio::test]
async fn a_settled_conclusion_survives_the_toolbox_going_offline() {
    struct Disconnect {
        calls: AtomicUsize,
        conclude: bool,
    }
    #[async_trait]
    impl Toolbox for Disconnect {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            if self.calls.load(Ordering::SeqCst) > 0 {
                return Err(Error::Transient);
            }
            Ok(vec![ToolSpec::try_read(
                "submit",
                json!({"type":"object"}),
            )?])
        }

        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            ToolResult::text("received").try_with_conclusion(self.conclude)
        }
    }

    for conclude in [false, true] {
        let tools = Disconnect {
            calls: AtomicUsize::new(0),
            conclude,
        };
        let model = Script::new(vec![call("once", "submit", json!({}))]);
        let store = MemoryStore::default();
        let result = engine(&model, &tools, &store)
            .run(
                RunInput::try_prompt(scope(), "go").unwrap(),
                CancellationToken::new(),
            )
            .await;
        assert_eq!(tools.calls.load(Ordering::SeqCst), 1);
        if conclude {
            let result = result.unwrap();
            assert_eq!(result.termination, Termination::ToolConcluded);
            assert_eq!(result.progress.model_turns, 1);
            assert!(result.output.is_empty());
            let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
            assert!(!saved.tool_conclusion_pending && saved.pending.is_empty());
        } else {
            assert!(matches!(result, Err(Error::Transient)));
        }
    }
}

struct RetryModel {
    attempts: AtomicUsize,
}
#[async_trait]
impl Model for RetryModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        if request.tools.is_empty() {
            return ModelResponse::try_new(ModelResponseData {
                text: "partial answer".into(),
                ..Default::default()
            });
        }
        if self.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            Err(Error::Transient)
        } else {
            Ok(done())
        }
    }
}
#[tokio::test(start_paused = true)]
async fn model_retry_deadline_leaves_the_reserved_time_for_the_finalizer() {
    for work_ms in [50, 100, 150] {
        let model = RetryModel {
            attempts: AtomicUsize::new(0),
        };
        let result = engine_with_budget(
            &model,
            &Tools::default(),
            &MemoryStore::default(),
            BudgetData {
                wall_time_ms: work_ms + 100,
                finalization_ms: 100,
                ..Default::default()
            },
        )
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let retried = work_ms > 100;
        assert_eq!(model.attempts.into_inner(), 1 + usize::from(retried));
        assert_eq!(result.progress.retries, u32::from(retried));
        if retried {
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.output, "done");
        } else {
            assert_eq!(result.termination, Termination::BudgetExhausted);
            assert_eq!(result.budget_exhausted_by.as_deref(), Some("wall_time"));
            assert_eq!(result.output, "partial answer");
        }
    }
}
#[tokio::test]
async fn transient_model_failures_retry_within_budget_and_finalization_has_no_tools() {
    let model = RetryModel {
        attempts: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = MemoryStore::default();
    let r = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.termination, Termination::FinalResponse);
    assert_eq!(r.progress.retries, 1);
    struct Finalizer;
    #[async_trait]
    impl Model for Finalizer {
        async fn complete(&self, r: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            let mut reply = if r.tools.is_empty() {
                done()
            } else {
                call("read", "read", json!({}))
            }
            .into_data();
            reply.reasoning = Some(ModelReasoning::try_new(ModelReasoningData {
                text: if r.tools.is_empty() {
                    "final-thought"
                } else {
                    "tool-thought"
                }
                .into(),
            })?);
            if r.tools.is_empty() {
                reply.text = "終".repeat(16_001);
            }
            native_replay(&mut reply)?;
            ModelResponse::try_new(reply)
        }
    }
    let budget = BudgetData {
        model_turns: 1,
        ..Default::default()
    };
    let store = MemoryStore::default();
    let e = Engine::try_new(EngineOptions {
        model: &Finalizer,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(budget).unwrap(),
        system: "Help".into(),
    })
    .unwrap();
    let r = e
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.termination, Termination::BudgetExhausted);
    assert_eq!(r.budget_exhausted_by.as_deref(), Some("model_turns"));
    assert_eq!(r.output, "終".repeat(16_000));
    let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let thoughts: Vec<_> = checkpoint
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::Assistant {
                reasoning: Some(r), ..
            } => Some(r.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(thoughts, vec!["tool-thought", "final-thought"]);
    let MessageData::Assistant {
        text,
        reasoning,
        replay: Some(replay),
        calls,
    } = (checkpoint.messages.last().unwrap()).as_ref()
    else {
        panic!("native final response missing")
    };
    assert_eq!(text, &"終".repeat(16_001));
    replay
        .validate_projection(text, reasoning.as_ref(), calls)
        .unwrap();
    assert_eq!(*tools.calls.lock().unwrap(), vec!["read"]);
}
struct FlakyTools {
    reads: AtomicUsize,
    writes: AtomicUsize,
}
#[async_trait]
impl Toolbox for FlakyTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        PolicyTools {
            inner: Tools::default(),
            local_write: false,
        }
        .catalog()
        .await
    }
    async fn execute(&self, c: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        if c.name == "write" {
            self.writes.fetch_add(1, Ordering::SeqCst);
            return Err(Error::Transient);
        }
        if self.reads.fetch_add(1, Ordering::SeqCst) < 2 {
            return Err(Error::Transient);
        }
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":7})),
            ..ToolResult::text("ok").into_data()
        })
    }
}
#[tokio::test]
async fn only_reads_retry_and_a_transport_failed_mutation_still_requires_external_verification() {
    let model = Script::new(vec![
        call("1", "read", json!({})),
        call("2", "write", json!({"value":7})),
        done(),
    ]);
    let tools = FlakyTools {
        reads: AtomicUsize::new(0),
        writes: AtomicUsize::new(0),
    };
    let store = MemoryStore::default();
    let r = engine(&model, &tools, &store)
        .run(
            RunInput::try_prompt(scope(), "go").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(r.progress.retries, 2);
    assert_eq!(tools.reads.load(Ordering::SeqCst), 4);
    assert_eq!(tools.writes.load(Ordering::SeqCst), 1);
    assert_eq!(r.termination, Termination::FinalResponse);
}

#[tokio::test]
async fn failed_semantic_compaction_preserves_the_original_request() {
    struct CompactModel {
        turns: AtomicUsize,
    }
    #[async_trait]
    impl Model for CompactModel {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize") {
                return Err(Error::Adapter("offline".into()));
            }
            let n = self.turns.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                return Ok(call(&n.to_string(), "read", json!({})));
            }
            assert!(
                serde_json::to_string(&request.messages)
                    .unwrap()
                    .contains("ORIGINAL_REQUEST")
            );
            Ok(done())
        }
    }
    let model = CompactModel {
        turns: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = MemoryStore::default();
    let e = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(BudgetData {
            history_messages: 4,
            ..Default::default()
        })
        .unwrap(),
        system: "Help".into(),
    })
    .unwrap();
    let result = e
        .run(
            RunInput::try_prompt(scope(), "ORIGINAL_REQUEST").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.compactions, 1);
}

#[tokio::test]
async fn repeated_empty_summaries_keep_the_correction_after_reads() {
    #[derive(Default)]
    struct Review {
        turns: AtomicUsize,
        summaries: AtomicUsize,
    }
    #[async_trait]
    impl Model for Review {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize") {
                self.summaries.fetch_add(1, Ordering::SeqCst);
                return ModelResponse::try_new(ModelResponseData {
                    text: "   ".into(),
                    ..Default::default()
                });
            }
            let turn = self.turns.fetch_add(1, Ordering::SeqCst);
            if turn >= 2 {
                let MessageData::Context { text } = request.messages[0].as_ref() else {
                    panic!("expected compacted context");
                };
                assert!(text.contains("Compare delivery dates"));
                assert_eq!(text.matches("Exclude weekends").count(), 1);
            }
            match turn {
                0 | 4 => Ok(done()),
                1..=3 => Ok(call(&turn.to_string(), "read", json!({"item":turn}))),
                _ => panic!("unexpected retry"),
            }
        }
    }
    let model = Review::default();
    let tools = Tools::default();
    let store = MemoryStore::default();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(BudgetData {
            history_messages: 4,
            ..Default::default()
        })
        .unwrap(),
        system: "Help".into(),
    })
    .unwrap();
    for prompt in ["Compare delivery dates", "Exclude weekends"] {
        let result = engine
            .run(
                RunInput::try_prompt(scope(), prompt).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
    }
    assert_eq!(model.summaries.load(Ordering::SeqCst), 2);
    assert_eq!(*tools.calls.lock().unwrap(), ["read", "read", "read"]);
}

#[test]
fn rejected_state_transition_preserves_the_original_valid_instance() {
    let pending = PendingCall::try_new(PendingCallData {
        call: ToolCall::try_call("1", "read", json!({})).unwrap(),
        state: PendingState::Unstarted,
    })
    .unwrap();
    assert!(
        pending
            .try_with_state(PendingState::Approval {
                intent: "invalid".into()
            })
            .is_err()
    );
    assert!(matches!(pending.state, PendingState::Unstarted));
    pending.validate().unwrap();
}

#[tokio::test]
async fn skills_load_progressively_and_changed_active_packages_require_reactivation() {
    struct Skills {
        version: AtomicUsize,
    }
    impl Skills {
        fn info(&self) -> SkillInfo {
            SkillInfo::try_new(SkillInfoData {
                display_name: None,
                name: "research".into(),
                description: "Research resources".into(),
                digest: digest(self.version.load(Ordering::SeqCst).to_string()),
                model_invocable: true,
                user_invocable: true,
            })
            .unwrap()
        }
    }
    impl SkillSource for Skills {
        fn catalog(&self) -> Vec<SkillInfo> {
            vec![self.info()]
        }
        fn activate(&self, name: &str) -> Result<ActiveSkill> {
            assert_eq!(name, "research");
            ActiveSkill::try_new(ActiveSkillData {
                resource_directory: None,
                info: self.info(),
                instructions: "PRIVATE_SKILL_BODY".into(),
                allowed_tools: vec!["read".into()],
                references: vec!["references/guide.md".into()],
            })
        }
        fn reference(&self, skill: &str, path: &str) -> Result<String> {
            assert_eq!((skill, path), ("research", "references/guide.md"));
            Ok("REFERENCE_EVIDENCE".into())
        }
    }
    struct RecordingModel {
        script: Script,
        requests: Mutex<Vec<ModelRequest>>,
    }
    #[async_trait]
    impl Model for RecordingModel {
        async fn complete(
            &self,
            request: ModelRequest,
            cancel: CancellationToken,
        ) -> Result<ModelResponse> {
            self.requests.lock().unwrap().push(request.clone());
            self.script.complete(request, cancel).await
        }
    }
    let model = RecordingModel {
        script: Script::new(vec![
            call("activate", "activate_skill", json!({"name":"research"})),
            call(
                "reference",
                "load_skill_reference",
                json!({"skill":"research","path":"references/guide.md"}),
            ),
            done(),
            done(),
        ]),
        requests: Mutex::new(vec![]),
    };
    let skills = Skills {
        version: AtomicUsize::new(0),
    };
    let tools = Tools::default();
    let store = MemoryStore::default();
    let e = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: Some(&skills),
        events: &NoEvents,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap();
    let result = e
        .run(
            RunInput::try_prompt(scope(), "research").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    {
        let requests = model.requests.lock().unwrap();
        assert!(requests[0].messages.iter().any(|message| matches!(message.as_ref(), MessageData::SkillCatalog { catalog } if catalog.render().contains("Research resources"))));
        assert!(!requests[0].system.contains("PRIVATE_SKILL_BODY"));
        assert!(requests[1].system.contains("PRIVATE_SKILL_BODY"));
        assert!(
            serde_json::to_string(&requests[2].messages)
                .unwrap()
                .contains("REFERENCE_EVIDENCE")
        );
    }
    skills.version.store(1, Ordering::SeqCst);
    let mut resume = RunInput::try_prompt(scope(), "placeholder")
        .unwrap()
        .into_data();
    resume.prompt = None;
    assert!(matches!(
        e.run(
            RunInput::try_new(resume.clone()).unwrap(),
            CancellationToken::new()
        )
        .await,
        Err(Error::Invalid(_))
    ));
    resume.skills.push("research".into());
    assert_eq!(
        e.run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
            .await
            .unwrap()
            .termination,
        Termination::FinalResponse
    );
}

#[tokio::test]
async fn scoped_skill_declarations_check_availability_without_changing_host_policy() {
    struct ScopedSkill(&'static str);
    impl SkillSource for ScopedSkill {
        fn catalog(&self) -> Vec<SkillInfo> {
            vec![
                SkillInfo::try_new(SkillInfoData {
                    display_name: None,
                    name: "research".into(),
                    description: "Research".into(),
                    digest: digest(self.0),
                    model_invocable: true,
                    user_invocable: true,
                })
                .unwrap(),
            ]
        }
        fn activate(&self, _: &str) -> Result<ActiveSkill> {
            ActiveSkill::try_new(ActiveSkillData {
                info: self.catalog().remove(0),
                instructions: "Scoped instructions".into(),
                resource_directory: None,
                allowed_tools: vec![self.0.into()],
                references: vec![],
            })
        }
        fn reference(&self, _: &str, _: &str) -> Result<String> {
            Err(Error::Integrity)
        }
    }
    for declaration in ["write(value:*)", "read(/private/**)", "missing(command:*)"] {
        let skills = ScopedSkill(declaration);
        let model = Script::new(vec![call("write-1", "write", json!({"value":7}))]);
        let tools = Tools::default();
        let store = MemoryStore::default();
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: Some(&skills),
            events: &NoEvents,
            budget: Budget::default(),
            system: "Help".into(),
        })
        .unwrap();
        let mut input = RunInput::try_prompt(scope(), "work").unwrap().into_data();
        input.skills = vec!["research".into()];
        let result = engine
            .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
            .await;
        if declaration.starts_with("missing") {
            assert!(
                matches!(result, Err(Error::Invalid(ref message)) if message == "skill requires unavailable tool")
            );
        } else {
            // Declaring write does not preapprove it; declaring read does not hide write.
            assert_eq!(result.unwrap().termination, Termination::ApprovalPending);
            assert!(
                store
                    .load(&scope().key().unwrap())
                    .await
                    .unwrap()
                    .unwrap()
                    .active_skills
                    .contains_key("research")
            );
        }
        assert!(tools.calls.lock().unwrap().is_empty());
    }
}

struct PolicySkills {
    model: std::sync::atomic::AtomicBool,
    user: std::sync::atomic::AtomicBool,
    loads: AtomicUsize,
    refreshes: AtomicUsize,
    version: AtomicUsize,
}
impl PolicySkills {
    fn new(model: bool, user: bool) -> Self {
        Self {
            model: model.into(),
            user: user.into(),
            loads: 0.into(),
            refreshes: 0.into(),
            version: 0.into(),
        }
    }
    fn info(&self) -> SkillInfo {
        let model = self.model.load(Ordering::SeqCst);
        let user = self.user.load(Ordering::SeqCst);
        let version = self.version.load(Ordering::SeqCst);
        serde_json::from_value(json!({"name":"research","description":"Research metadata", "digest":digest(format!("{model}/{user}/{version}")),"model_invocable":model,"user_invocable":user})).unwrap()
    }
}
impl SkillSource for PolicySkills {
    fn refresh(&self) -> Result<()> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        vec![self.info()]
    }
    fn activate(&self, _: &str) -> Result<ActiveSkill> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        ActiveSkill::try_new(ActiveSkillData {
            resource_directory: None,
            info: self.info(),
            instructions: "PRIVATE_POLICY_BODY".into(),
            allowed_tools: vec![],
            references: vec![],
        })
    }
    fn reference(&self, _: &str, _: &str) -> Result<String> {
        unreachable!()
    }
}
struct PolicyModel {
    script: Script,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait]
impl Model for PolicyModel {
    async fn complete(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse> {
        self.requests.lock().unwrap().push(request.clone());
        self.script.complete(request, cancel).await
    }
}
#[tokio::test]
async fn skill_catalog_and_activation_enforce_origin_and_resume_keeps_it() {
    for model_permitted in [false, true] {
        for user_permitted in [false, true] {
            for origin in [SkillOrigin::Model, SkillOrigin::User] {
                let skills = PolicySkills::new(model_permitted, user_permitted);
                let permitted = match origin {
                    SkillOrigin::Model => model_permitted,
                    SkillOrigin::User => user_permitted,
                };
                let model = PolicyModel {
                    script: Script::new(if origin == SkillOrigin::Model {
                        vec![
                            call(
                                "activate-policy",
                                "activate_skill",
                                json!({"name":"research"}),
                            ),
                            done(),
                            done(),
                        ]
                    } else {
                        vec![done(), done()]
                    }),
                    requests: Mutex::new(vec![]),
                };
                let tools = Tools::default();
                let store = MemoryStore::default();
                let engine = Engine::try_new(EngineOptions {
                    model: &model,
                    tools: &tools,
                    store: &store,
                    skills: Some(&skills),
                    events: &NoEvents,
                    budget: Budget::default(),
                    system: "Help".into(),
                })
                .unwrap();
                let mut input = RunInput::try_prompt(scope(), "Research")
                    .unwrap()
                    .into_data();
                if origin == SkillOrigin::User {
                    input.skills.push("research".into());
                }
                let result = engine
                    .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
                    .await;
                if origin == SkillOrigin::User && !permitted {
                    assert!(result.is_err());
                    assert!(model.requests.lock().unwrap().is_empty());
                } else {
                    assert_eq!(result.unwrap().termination, Termination::FinalResponse);
                    let requests = model.requests.lock().unwrap();
                    if origin == SkillOrigin::Model {
                        assert_eq!(
                            requests[0].messages.iter().any(|message| matches!(message.as_ref(), MessageData::SkillCatalog { catalog } if catalog.render().contains("Research metadata"))),
                            model_permitted
                        );
                    }
                    assert_eq!(
                        requests
                            .last()
                            .unwrap()
                            .system
                            .contains("PRIVATE_POLICY_BODY"),
                        permitted
                    );
                }
                if !permitted {
                    assert_eq!(skills.loads.load(Ordering::SeqCst), 0);
                    continue;
                }
                let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                assert_eq!(saved.skill_origins.get("research"), Some(&origin));
                let resume = || {
                    let mut input = RunInput::try_prompt(scope(), "unused").unwrap().into_data();
                    input.prompt = None;
                    RunInput::try_new(input).unwrap()
                };
                // The other surface being disabled must not block the recorded origin.
                assert_eq!(
                    engine
                        .run(resume(), CancellationToken::new())
                        .await
                        .unwrap()
                        .termination,
                    Termination::FinalResponse
                );
                match origin {
                    SkillOrigin::Model => skills.model.store(false, Ordering::SeqCst),
                    SkillOrigin::User => skills.user.store(false, Ordering::SeqCst),
                }
                let before = skills.loads.load(Ordering::SeqCst);
                assert!(
                    engine
                        .run(resume(), CancellationToken::new())
                        .await
                        .is_err()
                );
                assert_eq!(skills.loads.load(Ordering::SeqCst), before);
            }
        }
    }
}
#[tokio::test]
async fn skill_policy_revoked_between_model_steps_stops_before_the_next_request() {
    for model_turns in [1, 16] {
        struct RevokingModel<'a> {
            skills: &'a PolicySkills,
            calls: AtomicUsize,
        }
        #[async_trait]
        impl Model for RevokingModel<'_> {
            async fn complete(
                &self,
                _: ModelRequest,
                _: CancellationToken,
            ) -> Result<ModelResponse> {
                assert_eq!(self.calls.fetch_add(1, Ordering::SeqCst), 0);
                self.skills.user.store(false, Ordering::SeqCst);
                Ok(call("read-before-policy-change", "read", json!({})))
            }
        }
        let skills = PolicySkills::new(false, true);
        let model = RevokingModel {
            skills: &skills,
            calls: 0.into(),
        };
        let tools = Tools::default();
        let store = MemoryStore::default();
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: Some(&skills),
            events: &NoEvents,
            budget: Budget::try_new(BudgetData {
                model_turns,
                ..Default::default()
            })
            .unwrap(),
            system: "Help".into(),
        })
        .unwrap();
        let mut input = RunInput::try_prompt(scope(), "Research")
            .unwrap()
            .into_data();
        input.skills.push("research".into());
        assert!(
            engine
                .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(model.calls.load(Ordering::SeqCst), 1);
        assert!(skills.refreshes.load(Ordering::SeqCst) >= 3);
    }
}

#[tokio::test]
async fn deactivation_allows_a_model_only_skill_to_be_selected_after_an_update() {
    let skills = PolicySkills::new(true, false);
    let model = PolicyModel {
        script: Script::new(vec![
            call("first-policy", "activate_skill", json!({"name":"research"})),
            done(),
            call(
                "updated-policy",
                "activate_skill",
                json!({"name":"research"}),
            ),
            done(),
        ]),
        requests: Mutex::new(vec![]),
    };
    let tools = Tools::default();
    let store = MemoryStore::default();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: Some(&skills),
        events: &NoEvents,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap();
    engine
        .run(
            RunInput::try_prompt(scope(), "Research").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let first = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    skills.version.store(1, Ordering::SeqCst);
    let mut input = RunInput::try_prompt(scope(), "Use the updated skill")
        .unwrap()
        .into_data();
    assert!(
        engine
            .run(
                RunInput::try_new(input.clone()).unwrap(),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    input.deactivate_skills.push("research".into());
    let mut contradictory = input.clone();
    contradictory.skills.push("research".into());
    assert!(RunInput::try_new(contradictory).is_err());
    engine
        .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    let final_state = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_ne!(
        first.active_skills["research"],
        final_state.active_skills["research"]
    );
    assert_eq!(final_state.skill_origins["research"], SkillOrigin::Model);
    let requests = model.requests.lock().unwrap();
    assert!(!requests[2].system.contains("PRIVATE_POLICY_BODY"));
    assert!(requests[3].system.contains("PRIVATE_POLICY_BODY"));
}

#[tokio::test]
async fn reference_dispatch_cannot_switch_to_a_package_updated_during_completion() {
    struct UpdatingModel<'a>(&'a PolicySkills);
    #[async_trait]
    impl Model for UpdatingModel<'_> {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            self.0.version.store(1, Ordering::SeqCst);
            Ok(call(
                "changed-reference",
                "load_skill_reference",
                json!({
                    "skill":"research", "path":"references/guide.md"
                }),
            ))
        }
    }
    let skills = PolicySkills::new(true, true);
    let model = UpdatingModel(&skills);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: Some(&skills),
        events: &NoEvents,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap();
    let mut input = RunInput::try_prompt(scope(), "Research")
        .unwrap()
        .into_data();
    input.skills.push("research".into());
    // PolicySkills::reference panics: a stale selection must be rejected before
    // even entering the body loader, including within the current model step.
    assert!(
        engine
            .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
            .await
            .is_err()
    );
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(
        serde_json::to_string(&saved)
            .unwrap()
            .contains("CONTROL_INPUT_INVALID")
    );
}

#[path = "engine/completion_gate.rs"]
mod completion_gate;

#[path = "engine/reminders.rs"]
mod reminders;

#[path = "engine/steering.rs"]
mod steering;

#[path = "engine/repetition.rs"]
mod repetition;

#[path = "engine/verification.rs"]
mod verification;
