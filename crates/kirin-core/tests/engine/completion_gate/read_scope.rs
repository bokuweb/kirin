use super::*;

use Rotation::*;

enum Rotation {
    DuringRead,
    DuringGeneration,
    UnavailableDuringGeneration,
    UnavailableAfter(&'static str),
}

// The route changes but the catalog and record ID stay identical.
struct Routes {
    script: Script,
    epoch: AtomicUsize,
    samples: AtomicUsize,
    rotation: Rotation,
}

impl Routes {
    fn new(steps: Vec<ModelResponse>, rotation: Rotation) -> Self {
        Self {
            script: Script::new(steps),
            epoch: AtomicUsize::new(0),
            samples: AtomicUsize::new(0),
            rotation,
        }
    }
}

#[async_trait]
impl Model for Routes {
    async fn complete(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse> {
        if matches!(
            self.rotation,
            DuringGeneration | UnavailableDuringGeneration
        ) && request
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::Tool { .. }))
        {
            self.epoch.store(1, Ordering::SeqCst);
        }
        self.script.complete(request, cancel).await
    }
}

#[async_trait]
impl Toolbox for Routes {
    fn cache_epoch(&self) -> Result<u64> {
        self.samples.fetch_add(1, Ordering::SeqCst);
        let epoch = self.epoch.load(Ordering::SeqCst);
        if epoch > 0
            && matches!(
                self.rotation,
                UnavailableDuringGeneration | UnavailableAfter(_)
            )
        {
            return Err(Error::Adapter("scope unavailable".into()));
        }
        Ok(epoch as u64)
    }

    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Records(vec![]).catalog().await
    }

    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        if (matches!(self.rotation, DuringRead) && call.name == "read")
            || matches!(self.rotation, UnavailableAfter(name) if call.name == name)
        {
            self.epoch.store(1, Ordering::SeqCst);
        }
        Records(vec![]).execute(call, cancel).await
    }
}

#[derive(Default)]
struct Review {
    seen: bool,
    invalidated: bool,
}

const HINT: &str = "Refresh the record without repeating prior actions.";

impl CompletionCheck for Review {
    fn has_correction_progress(&self) -> bool {
        self.seen
    }

    fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
        assert_eq!(
            context.is_uncached_read_candidate("read", &json!({"id":"one"})),
            !self.seen
        );
        (self.invalidated
            && !self.seen
            && context.correction == Some(CorrectionStatus::AwaitingProgress)
            && context.remaining_corrections == 0)
            .then(|| HINT.into())
    }

    fn observe(&mut self, call: &ToolCall, result: &ToolResult) {
        if call.name == "read" && result.data()["id"] == "one" {
            self.seen = true;
        }
    }

    fn invalidate_read_scope(&mut self) {
        assert!(self.seen && !self.invalidated);
        self.seen = false;
        self.invalidated = true;
    }

    fn check(&self, _: &str, _: u8) -> CompletionDecision {
        if self.seen {
            CompletionDecision::Accept
        } else {
            CompletionDecision::Retry("Read the record from the current source.".into())
        }
    }

    fn check_submission(&self, call: &ToolCall, corrections: u8) -> CompletionDecision {
        if call.name == "submit" {
            self.check("", corrections)
        } else {
            CompletionDecision::Accept
        }
    }

    fn allow_partial_response(&self) -> bool {
        self.seen
    }

    fn accept_partial_response(&self, _: PartialResponse<'_>) -> bool {
        self.seen
    }
}

fn gate() -> CompletionGate {
    CompletionGate::new(1, |_| Review::default()).with_cache_epoch_tracking()
}

#[tokio::test]
async fn changing_routes_during_generation_requires_a_fresh_read_before_an_answer() {
    let routes = Routes::new(
        vec![
            call("old", "read", json!({"id":"one"})),
            answer("stale"),
            call("fresh", "read", json!({"id":"one"})),
            done(),
        ],
        DuringGeneration,
    );
    let result = engine(&routes, &routes, &MemoryStore::default())
        .with_completion_gate(&gate())
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.output, "done");
    assert_eq!(result.progress.tool_calls, 2);
    assert_eq!(result.progress.cache_hits, 0);
}

#[tokio::test]
async fn corrected_submission_needs_the_route_until_acceptance_only() {
    for disconnect_after in ["read", "submit"] {
        let batch = ModelResponse::try_new(ModelResponseData {
            calls: vec![
                ToolCall::try_call("fresh", "read", json!({"id":"one"})).unwrap(),
                ToolCall::try_call("ready", "submit", json!({})).unwrap(),
            ],
            ..Default::default()
        })
        .unwrap();
        let routes = Routes::new(
            vec![call("early", "submit", json!({})), batch],
            UnavailableAfter(disconnect_after),
        );
        let store = MemoryStore::default();
        let result = engine(&routes, &routes, &store)
            .with_completion_gate(&gate())
            .run(input(), CancellationToken::new())
            .await;
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        let submissions = saved.messages.iter().filter(|message| {
            matches!(message.as_ref(), MessageData::Tool { result, .. } if result.concludes_turn)
        }).count();
        if disconnect_after == "read" {
            assert!(matches!(result, Err(Error::Adapter(_))));
            assert_eq!(submissions, 0);
        } else {
            let result = result.unwrap();
            assert_eq!(result.termination, Termination::ToolConcluded);
            assert_eq!(result.progress.tool_calls, 2);
            assert_eq!(submissions, 1);
            assert!(!saved.tool_conclusion_pending && saved.pending.is_empty());
        }
    }
}

#[tokio::test]
async fn a_read_that_straddles_a_route_change_cannot_authorize_a_same_batch_submission() {
    let batch = ModelResponse::try_new(ModelResponseData {
        calls: vec![
            ToolCall::try_call("old", "read", json!({"id":"one"})).unwrap(),
            ToolCall::try_call("early", "submit", json!({})).unwrap(),
        ],
        ..Default::default()
    })
    .unwrap();
    let routes = Routes::new(
        vec![
            batch,
            call("fresh", "read", json!({"id":"one"})),
            call("ready", "submit", json!({})),
        ],
        DuringRead,
    );
    let result = engine(&routes, &routes, &MemoryStore::default())
        .with_completion_gate(&gate())
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(result.progress.tool_calls, 3);
    assert_eq!(result.progress.mutations, 0);
}

#[tokio::test]
async fn route_changes_guard_partial_generation_and_checkpointed_output() {
    for (rotation, model_turns, expected) in [
        (DuringRead, 1, Termination::BudgetExhausted),
        (DuringGeneration, 1, Termination::BudgetExhausted),
        (DuringGeneration, 2, Termination::ModelOutputLimit),
    ] {
        let finish = if model_turns == 1 {
            ModelFinish::Complete
        } else {
            ModelFinish::MaxTokens
        };
        let routes = Routes::new(
            vec![
                call("old", "read", json!({"id":"one"})),
                partial_with_replay("stale", finish),
            ],
            rotation,
        );
        let store = MemoryStore::default();
        let result = Engine::try_new(EngineOptions {
            model: &routes,
            tools: &routes,
            store: &store,
            events: &NoEvents,
            skills: None,
            system: "Help".into(),
            budget: Budget::try_new(BudgetData {
                model_turns,
                ..Default::default()
            })
            .unwrap(),
        })
        .unwrap()
        .with_completion_gate(&gate())
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
        assert_eq!(result.termination, expected);
        assert_eq!(
            routes.script.responses.lock().unwrap().len(),
            usize::from(matches!(routes.rotation, DuringRead))
        );
        assert!(!result.output.contains("stale"));
        assert_saved_partial(&store, &result.output, false).await;
    }
}

#[tokio::test]
async fn existing_gates_do_not_sample_the_epoch_outside_tool_dispatch() {
    let routes = Routes::new(
        vec![call("old", "read", json!({"id":"one"})), done()],
        DuringGeneration,
    );
    let gate = CompletionGate::new(1, |_| Review::default());
    let result = engine(&routes, &routes, &MemoryStore::default())
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.output, "done");
    assert_eq!(routes.samples.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_stale_read_does_not_clear_the_last_pending_correction() {
    let routes = Routes::new(vec![], DuringRead);
    let model = RecordingModel {
        script: Script::new(vec![
            answer("early"),
            call("old", "read", json!({"id":"one"})),
            call("fresh", "read", json!({"id":"one"})),
            done(),
        ]),
        requests: Mutex::default(),
    };
    let result = engine(&model, &routes, &MemoryStore::default())
        .with_completion_gate(&gate())
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(model.guidance_turns(HINT), [3]);
    assert_eq!(result.output, "done");
    assert_eq!(result.progress.tool_calls, 2);
}

#[tokio::test]
async fn discarding_a_truncated_answer_does_not_require_a_live_scope() {
    let routes = Routes::new(
        vec![
            call("old", "read", json!({"id":"one"})),
            partial_with_replay("stale", ModelFinish::MaxTokens),
        ],
        UnavailableDuringGeneration,
    );
    let store = MemoryStore::default();
    let result = engine(&routes, &routes, &store)
        .with_completion_gate(&gate().without_partial_responses())
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ModelOutputLimit);
    assert_eq!(
        result.output,
        "Model output limit reached. Resume from the saved checkpoint."
    );
    assert_saved_partial(&store, &result.output, false).await;
}

#[tokio::test]
async fn an_unavailable_epoch_cannot_approve_an_answer() {
    let routes = Routes::new(
        vec![call("old", "read", json!({"id":"one"})), answer("stale")],
        UnavailableDuringGeneration,
    );
    let result = engine(&routes, &routes, &MemoryStore::default())
        .with_completion_gate(&gate())
        .run(input(), CancellationToken::new())
        .await;
    assert!(matches!(result, Err(Error::Adapter(reason)) if reason == "scope unavailable"));
}
