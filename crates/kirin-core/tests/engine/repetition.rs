use super::*;

fn input() -> RunInput {
    RunInput::try_prompt(scope(), "Check the report").unwrap()
}
fn looping() -> String {
    "Still checking the same record. 確認中。".repeat(90)
}

struct Replies {
    script: Script,
    requests: Mutex<Vec<ModelRequest>>,
}
impl Replies {
    fn new(replies: Vec<ModelResponse>) -> Self {
        Self {
            script: Script::new(replies),
            requests: Mutex::default(),
        }
    }
}
#[async_trait]
impl Model for Replies {
    async fn complete(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse> {
        self.requests.lock().unwrap().push(req.clone());
        self.script.complete(req, cancel).await
    }
}

#[tokio::test]
async fn repetition_never_admits_the_draft_or_its_calls_and_keeps_host_corrections() {
    struct Review;
    impl CompletionCheck for Review {
        fn check(&self, answer: &str, corrections: u8) -> CompletionDecision {
            assert_eq!(answer, "done");
            match corrections {
                0 => CompletionDecision::Retry("Include the period.".into()),
                1 => CompletionDecision::Accept,
                _ => panic!("extra correction"),
            }
        }
    }
    let gate = CompletionGate::new(1, |_| Review);
    let mut draft = call("discard", "write", json!({"value": 5})).into_data();
    draft.text = looping();
    native_replay(&mut draft).unwrap();
    let model = Replies::new(vec![done(), ModelResponse::try_new(draft).unwrap(), done()]);
    let store = MemoryStore::default();
    let tools = Tools::default();
    // One rejected answer and one discarded proposal both spend no-progress budget.
    let result = guarded(&model, &tools, &store, &Events::default(), 3)
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 3);
    assert_eq!(result.progress.retries, 0);
    assert!(tools.calls.lock().unwrap().is_empty());
    let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(checkpoint.pending.is_empty());
    let history = serde_json::to_string(&checkpoint.messages).unwrap();
    let requests = model.requests.lock().unwrap();
    let retry = serde_json::to_string(&requests[2].messages).unwrap();
    for text in [&history, &retry] {
        assert!(!text.contains("Still checking"));
        assert!(!text.contains("PRIVATE_OPAQUE_DATA"));
    }
    assert!(retry.contains("Include the period."));
    assert!(retry.contains("Repetition detected"));
    assert!(!history.contains("Repetition detected"));
}

#[derive(Default)]
struct Events(Mutex<Vec<String>>);
impl EventSink for Events {
    fn emit(&self, event: Event) {
        self.0.lock().unwrap().push(event.kind.clone());
    }
}

fn guarded<'a>(
    model: &'a dyn Model,
    tools: &'a Tools,
    store: &'a MemoryStore,
    events: &'a Events,
    turns: u32,
) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model,
        tools,
        store,
        skills: None,
        events,
        budget: Budget::try_new(BudgetData {
            model_turns: turns,
            no_progress: 3,
            ..Default::default()
        })
        .unwrap(),
        system: "Be useful".into(),
    })
    .unwrap()
    .with_repetition_guard()
}

#[tokio::test(start_paused = true)]
async fn a_live_loop_cancels_only_its_attempt_and_preserves_usage() {
    struct Stalled {
        reasoning: bool,
        child: Mutex<Option<CancellationToken>>,
    }
    #[async_trait]
    impl Model for Stalled {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            unreachable!()
        }
        async fn complete_streaming(
            &self,
            req: ModelRequest,
            cancel: CancellationToken,
            observer: &dyn ModelObserver,
        ) -> Result<ModelResponse> {
            if self.child.lock().unwrap().is_some() {
                assert!(!cancel.is_cancelled());
                assert!(!req.tools.is_empty());
                assert!(req.messages.iter().any(|m| matches!(m.as_ref(), MessageData::User { text } if text.contains("Repetition detected"))));
                return Ok(done());
            }
            *self.child.lock().unwrap() = Some(cancel);
            observer.emit(ModelDelta::try_usage(ModelUsage::try_new(
                ModelUsageData {
                    input_tokens: 23,
                    output_tokens: 901,
                    ..Default::default()
                },
            )?)?);
            for _ in 0..90 {
                let text = "Still checking the same record. 確認中。".into();
                observer.emit(ModelDelta::try_new(if self.reasoning {
                    ModelDeltaData::Reasoning { text }
                } else {
                    ModelDeltaData::Text { text }
                })?);
            }
            std::future::pending().await
        }
    }
    for reasoning in [false, true] {
        let model = Stalled {
            reasoning,
            child: Mutex::default(),
        };
        let store = MemoryStore::default();
        let events = Events::default();
        let cancel = CancellationToken::new();
        let start = tokio::time::Instant::now();
        let result = guarded(&model, &Tools::default(), &store, &events, 2)
            .run(input(), cancel.clone())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.progress.model_turns, 2);
        assert_eq!(start.elapsed(), std::time::Duration::ZERO);
        assert!(!cancel.is_cancelled());
        assert!(model.child.lock().unwrap().as_ref().unwrap().is_cancelled());
        let stored = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(stored.run_journal.as_ref().unwrap().events.iter().any(|event| matches!(&**event,
            RunLifecycleData::StepEnd { step: 1, usage: Some(usage), .. } if usage.input_tokens == 23 && usage.output_tokens == 901
        )));
        let events = events.0.lock().unwrap();
        assert!(
            events
                .windows(2)
                .any(|pair| pair == ["model_attempt_cancelled", "model_repetition_detected"])
        );
    }
}

#[tokio::test]
async fn only_explicit_truncation_with_recovery_restricts_the_next_batch_after_a_loop() {
    for (finish, recover, restricted) in [
        (ModelFinish::MaxTokens, true, true),
        (ModelFinish::MaxTokens, false, false),
        (ModelFinish::Complete, true, false),
    ] {
        check_batch_after_loop(finish, recover, restricted).await;
    }
}

async fn check_batch_after_loop(finish: ModelFinish, recover: bool, restricted: bool) {
    let draft = ModelResponse::try_new(ModelResponseData {
        text: looping(),
        finish,
        ..Default::default()
    })
    .unwrap();
    let model = Replies::new(vec![draft, call("w", "write", json!({"value": 9})), done()]);
    let store = MemoryStore::default();
    let events = Events::default();
    let tools = Tools::default();
    let mut engine = guarded(&model, &tools, &store, &events, 3);
    if recover {
        engine = engine.with_output_limit_recovery();
    }
    let result = engine.run(input(), CancellationToken::new()).await.unwrap();
    assert!(tools.calls.lock().unwrap().is_empty());
    assert_eq!(result.progress.model_turns, 2);
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let requests = model.requests.lock().unwrap();
    let messages = serde_json::to_string(&requests[1].messages).unwrap();
    assert!(messages.contains("Repetition detected"));
    assert!(!messages.contains("Still checking"));
    if !restricted {
        assert!(requests[1].tools.iter().any(|tool| tool.name == "write"));
        assert_eq!(result.termination, Termination::ApprovalPending);
        assert!(saved.pending.contains_key("w"));
        return;
    }
    assert_eq!(result.termination, Termination::NoProgress);
    assert!(
        requests[1]
            .tools
            .iter()
            .all(|tool| tool.policy.read_only() && !tool.local)
    );
    assert!(messages.contains("Only reads and harness controls remain available"));
    assert!(saved.pending.is_empty());
    assert!(saved.verifications.is_empty());
    assert!(
        !serde_json::to_string(&saved.messages)
            .unwrap()
            .contains("write")
    );
}

#[tokio::test]
async fn truncated_loops_cannot_contaminate_a_partial_answer_or_bypass_turn_limits() {
    for reasoning in [false, true] {
        let mut draft = ModelResponseData {
            finish: ModelFinish::MaxTokens,
            ..Default::default()
        };
        if reasoning {
            draft.reasoning =
                Some(ModelReasoning::try_new(ModelReasoningData { text: looping() }).unwrap());
            draft.text = "unfinished".into();
        } else {
            draft.text = looping();
        }
        let draft = ModelResponse::try_new(draft).unwrap();
        let model = Replies::new(vec![draft.clone(), draft]);
        let store = MemoryStore::default();
        let events = Events::default();
        let result = guarded(&model, &Tools::default(), &store, &events, 1)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::BudgetExhausted);
        assert_eq!(result.budget_exhausted_by.as_deref(), Some("model_turns"));
        assert_eq!(result.progress.model_turns, 1);
        assert!(!result.output.contains("Still checking"));
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(
            !serde_json::to_string(&saved.messages)
                .unwrap()
                .contains("Still checking")
        );
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].tools.is_empty());
        assert_eq!(
            events
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|n| *n == "model_repetition_detected")
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn recovery_does_not_replay_a_verified_mutation_or_dispatch_a_looping_batch() {
    let mut repeated = write_batch().into_data();
    repeated.text = looping();
    let model = Script::new(vec![
        call("persisted", "write", json!({"value": 7})),
        ModelResponse::try_new(repeated).unwrap(),
        done(),
    ]);
    let tools = BatchTools {
        tools: Tools::default(),
        approve_second: false,
        reject_readback: false,
    };
    let result = engine(&model, &tools, &MemoryStore::default())
        .with_repetition_guard()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 3);
    assert!(result.verifications.is_empty());
    assert_eq!(*tools.tools.calls.lock().unwrap(), ["write", "read"]);
    assert_eq!(tools.tools.value.load(Ordering::SeqCst), 7);
}

#[tokio::test]
async fn previews_are_separate_and_cannot_override_an_already_settled_response() {
    struct Preview;
    #[async_trait]
    impl Model for Preview {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            unreachable!()
        }
        async fn complete_streaming(
            &self,
            _: ModelRequest,
            _: CancellationToken,
            observer: &dyn ModelObserver,
        ) -> Result<ModelResponse> {
            observer.emit(ModelDelta::try_new(ModelDeltaData::Text {
                text: "a".repeat(1300),
            })?);
            observer.emit(ModelDelta::try_new(ModelDeltaData::Reasoning {
                text: "a".repeat(1300),
            })?);
            observer.emit(ModelDelta::try_new(ModelDeltaData::ToolCall {
                index: 0,
                id: Some("preview".into()),
                name: Some("read".into()),
                arguments: looping(),
            })?);
            tokio::task::yield_now().await;
            observer.emit(ModelDelta::try_new(ModelDeltaData::Text {
                text: looping(),
            })?);
            Ok(done())
        }
    }
    let result = engine(&Preview, &Tools::default(), &MemoryStore::default())
        .with_repetition_guard()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 1);
    assert_eq!(result.output, "done");
}
