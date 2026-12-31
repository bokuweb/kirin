use super::*;

use Rotation::*;

enum Rotation {
    DuringRead,
    DuringGeneration,
    DuringDispatchSave,
    UnavailableDuringDispatchSave,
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
                UnavailableDuringGeneration | UnavailableDuringDispatchSave | UnavailableAfter(_)
            )
        {
            return Err(Error::Adapter("scope unavailable".into()));
        }
        Ok(epoch as u64)
    }

    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        if matches!(
            self.rotation,
            DuringDispatchSave | UnavailableDuringDispatchSave
        ) {
            let mut catalog = Tools::default().catalog().await?;
            catalog.push(ToolSpec::try_read("submit", json!({"type":"object"}))?);
            return Ok(catalog);
        }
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

#[tokio::test(start_paused = true)]
async fn retry_scope_check_respects_unavailable_routes_cancellation_and_steering() {
    enum Stop {
        Unavailable,
        Cancel,
        Clarify,
    }
    struct Probe {
        stop: Stop,
        attempts: AtomicUsize,
        samples_after_failure: AtomicUsize,
        cancel: CancellationToken,
        inbox: Steering,
    }
    #[async_trait]
    impl Toolbox for Probe {
        fn cache_epoch(&self) -> Result<u64> {
            if self.attempts.load(Ordering::SeqCst) > 0
                && self.samples_after_failure.fetch_add(1, Ordering::SeqCst) == 0
            {
                match self.stop {
                    Stop::Unavailable => return Err(Error::Adapter("scope unavailable".into())),
                    Stop::Cancel => self.cancel.cancel(),
                    Stop::Clarify => self.inbox.try_submit("Use the updated record.")?,
                }
            }
            Ok(0)
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Records(vec![]).catalog().await
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Err(Error::Transient)
        }
    }
    let gate = CompletionGate::new(1, |_| ReadUnique::default()).with_cache_epoch_tracking();
    for stop in [Stop::Unavailable, Stop::Cancel, Stop::Clarify] {
        let tools = Probe {
            stop,
            attempts: AtomicUsize::new(0),
            samples_after_failure: AtomicUsize::new(0),
            cancel: CancellationToken::new(),
            inbox: Steering::new(scope()).with_batch_interruption(),
        };
        let store = MemoryStore::default();
        let model = Script::new(vec![call("first", "read", json!({})), done()]);
        let result = engine(&model, &tools, &store)
            .with_steering(&tools.inbox)
            .with_completion_gate(&gate)
            .run(input(), tools.cancel.clone())
            .await
            .unwrap();
        assert_eq!(tools.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(result.progress.tool_calls, 1);
        assert_eq!(result.progress.retries, 0);
        if matches!(tools.stop, Stop::Cancel) {
            assert_eq!(result.termination, Termination::Cancelled);
        } else {
            assert_eq!(result.termination, Termination::FinalResponse);
            let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
            assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
                MessageData::Tool { result, .. } if result.text_content() == "TOOL_TRANSPORT_ERROR"
            )));
            assert_eq!(
                saved.messages.iter().any(|m| matches!(m.as_ref(),
                    MessageData::User { text } if text == "Use the updated record."
                )),
                matches!(tools.stop, Stop::Clarify)
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_submission_retry_cannot_carry_admission_to_a_new_route() {
    struct Flaky {
        change_route: bool,
        submissions: Mutex<Vec<String>>,
    }
    #[async_trait]
    impl Toolbox for Flaky {
        fn cache_epoch(&self) -> Result<u64> {
            Ok(u64::from(
                self.change_route && !self.submissions.lock().unwrap().is_empty(),
            ))
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Records(vec![]).catalog().await
        }
        async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
            if call.name != "submit" {
                return Records(vec![]).execute(call, cancel).await;
            }
            let mut submissions = self.submissions.lock().unwrap();
            submissions.push(call.id.clone());
            if submissions.len() == 1 {
                return Err(Error::Transient);
            }
            ToolResult::text("submitted").try_with_conclusion(true)
        }
    }
    for (track, change_route) in [(true, true), (true, false), (false, true)] {
        let tools = Flaky {
            change_route,
            submissions: Mutex::default(),
        };
        let model = Script::new(vec![
            call("old", "read", json!({"id":"one"})),
            call("initial", "submit", json!({})),
            call("premature", "submit", json!({})),
            call("fresh", "read", json!({"id":"one"})),
            call("verified", "submit", json!({})),
        ]);
        let gate = if track {
            gate()
        } else {
            CompletionGate::new(1, |_| Review::default())
        };
        let store = MemoryStore::default();
        let result = engine(&model, &tools, &store)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::ToolConcluded);
        if track && change_route {
            assert_eq!(*tools.submissions.lock().unwrap(), ["initial", "verified"]);
            assert_eq!(result.progress.retries, 0);
            assert_eq!(result.progress.tool_calls, 4);
            assert_eq!(result.progress.cache_hits, 0);
            let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
            assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
                MessageData::Tool { call_id, result, .. }
                if call_id == "initial" && result.is_error && result.text_content() == "TOOL_TRANSPORT_ERROR"
            )));
        } else {
            assert_eq!(*tools.submissions.lock().unwrap(), ["initial", "initial"]);
            assert_eq!(result.progress.retries, 1);
            assert_eq!(result.progress.tool_calls, 3);
        }
    }
}

#[tokio::test]
async fn cache_review_cannot_forward_an_old_result_and_request_a_write_on_a_new_route() {
    use std::sync::Arc;

    #[derive(Clone, Copy)]
    enum Change {
        Stable,
        Rotated,
        Unavailable,
    }
    #[derive(Clone)]
    struct Source {
        epoch: Arc<AtomicUsize>,
        change: Change,
    }
    #[async_trait]
    impl Toolbox for Source {
        fn cache_epoch(&self) -> Result<u64> {
            let epoch = self.epoch.load(Ordering::SeqCst);
            if epoch > 0 && matches!(self.change, Change::Unavailable) {
                return Err(Error::Adapter("scope unavailable".into()));
            }
            Ok(epoch as u64)
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Tools::default().catalog().await
        }
        async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            assert_eq!(call.name, "read");
            Ok(ToolResult::text(format!("source {}", self.cache_epoch()?)))
        }
    }
    impl CompletionCheck for Source {
        fn requires_fresh_read(&self, call: &ToolCall) -> bool {
            assert_eq!(call.id, "repeat");
            if !matches!(self.change, Change::Stable) {
                self.epoch.store(1, Ordering::SeqCst);
            }
            false
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }

    for (track, change) in [
        (true, Change::Rotated),
        (true, Change::Unavailable),
        (true, Change::Stable),
        (false, Change::Rotated),
    ] {
        let source = Source {
            change,
            epoch: Arc::default(),
        };
        let review = source.clone();
        let mut gate = CompletionGate::new(0, move |_| review.clone());
        if track {
            gate = gate.with_cache_epoch_tracking();
        }
        let batch = ModelResponse::try_new(ModelResponseData {
            calls: vec![
                ToolCall::try_call("repeat", "read", json!({})).unwrap(),
                ToolCall::try_call("change", "write", json!({"value":7})).unwrap(),
            ],
            ..Default::default()
        })
        .unwrap();
        let model = Script::new(vec![
            call("old", "read", json!({})),
            batch,
            call("fresh", "read", json!({})),
            done(),
        ]);
        let store = MemoryStore::default();
        let result = engine(&model, &source, &store)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await;
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        if track && !matches!(change, Change::Stable) {
            assert!(cp.pending.is_empty() && cp.verifications.is_empty());
            for id in ["repeat", "change"] {
                assert!(cp.messages.iter().any(|m| matches!(m.as_ref(),
                    MessageData::Tool { call_id, result, .. } if call_id == id
                        && result.is_error && result.text_content().starts_with("TOOL_NOT_STARTED"))));
            }
            if matches!(change, Change::Unavailable) {
                assert!(
                    matches!(result, Err(Error::Adapter(reason)) if reason == "scope unavailable")
                );
                continue;
            }
            assert!(cp.messages.iter().any(|m| matches!(m.as_ref(),
                MessageData::Tool { call_id, result, .. }
                    if call_id == "fresh" && result.text_content() == "source 1")));
        }
        let result = result.unwrap();
        assert_eq!(result.progress.mutations, 0);
        assert_eq!(result.progress.tool_calls, 2);
        if track && matches!(change, Change::Rotated) {
            assert_eq!(result.progress.cache_hits, 0);
            assert_eq!(result.termination, Termination::FinalResponse);
        } else {
            assert_eq!(result.progress.cache_hits, 1);
            assert_eq!(result.termination, Termination::ApprovalPending);
        }
    }
}

#[tokio::test]
async fn a_scope_change_during_dispatch_save_stops_the_unstarted_batch() {
    struct Switch<'a>(&'a Routes);
    impl CheckpointObserver for Switch<'_> {
        fn observe(&self, cp: &Checkpoint) {
            if cp
                .pending
                .get("ready")
                .is_some_and(|p| matches!(p.state, PendingState::Started))
            {
                self.0.epoch.store(1, Ordering::SeqCst);
            }
        }
    }
    for rotation in [DuringDispatchSave, UnavailableDuringDispatchSave] {
        let batch = ModelResponse::try_new(ModelResponseData {
            calls: vec![
                ToolCall::try_call("ready", "submit", json!({})).unwrap(),
                ToolCall::try_call("later", "read", json!({"id":"two"})).unwrap(),
                ToolCall::try_call("change", "write", json!({"value":7})).unwrap(),
            ],
            ..Default::default()
        })
        .unwrap();
        let routes = Routes::new(
            vec![
                call("old", "read", json!({"id":"one"})),
                batch,
                call("fresh", "read", json!({"id":"one"})),
                done(),
            ],
            rotation,
        );
        let store = MemoryStore::default();
        let result = Engine::try_new_observed(
            EngineOptions {
                model: &routes,
                tools: &routes,
                store: &store,
                events: &NoEvents,
                skills: None,
                system: "Help".into(),
                budget: Budget::default(),
            },
            &Switch(&routes),
        )
        .unwrap()
        .with_completion_gate(&gate())
        .run(input(), CancellationToken::new())
        .await;
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(cp.pending.is_empty() && !cp.tool_conclusion_pending);
        assert!(cp.verifications.is_empty());
        let skipped = cp
            .messages
            .iter()
            .filter_map(|message| match message.as_ref() {
                MessageData::Tool {
                    call_id, result, ..
                } if result.is_error && result.text_content().starts_with("TOOL_NOT_STARTED") => {
                    Some(call_id.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(skipped, ["ready", "later", "change"]);
        if matches!(routes.rotation, UnavailableDuringDispatchSave) {
            assert!(matches!(result, Err(Error::Adapter(reason)) if reason == "scope unavailable"));
        } else {
            let result = result.unwrap();
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.progress.tool_calls, 2);
            assert_eq!(result.progress.mutations, 0);
            assert_eq!(result.progress.cache_hits, 0);
        }
    }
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
async fn exhausted_batch_after_submission_needs_neither_a_live_route_nor_another_answer() {
    for tracked in [false, true] {
        let mut steps = Vec::new();
        if tracked {
            steps.push(call("early", "submit", json!({})));
        }
        steps.push(
            ModelResponse::try_new(ModelResponseData {
                calls: vec![
                    ToolCall::try_call("fresh", "read", json!({"id":"one"})).unwrap(),
                    ToolCall::try_call("ready", "submit", json!({})).unwrap(),
                    ToolCall::try_call("later", "read", json!({"id":"two"})).unwrap(),
                ],
                ..Default::default()
            })
            .unwrap(),
        );
        steps.push(answer("unexpected partial after submission"));
        let routes = Routes::new(steps, UnavailableAfter("submit"));
        let store = MemoryStore::default();
        let gate = gate();
        let engine = engine_with_budget(
            &routes,
            &routes,
            &store,
            BudgetData {
                tool_calls: 2,
                ..Default::default()
            },
        );
        let engine = if tracked {
            engine.with_completion_gate(&gate)
        } else {
            engine
        };
        let result = engine.run(input(), CancellationToken::new()).await.unwrap();
        // The later call was not performed. Preserve the budget stop and
        // the successful submission without asking for a second answer.
        assert_eq!(result.termination, Termination::BudgetExhausted);
        assert_eq!(result.budget_exhausted_by.as_deref(), Some("tool_calls"));
        assert_eq!(result.progress.tool_calls, 2);
        assert_eq!(routes.script.responses.lock().unwrap().len(), 1);
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(!saved.tool_conclusion_pending && saved.pending.is_empty());
        assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
            MessageData::Tool { call_id, result, .. } if call_id == "ready" && result.concludes_turn)));
        assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
            MessageData::Tool { call_id, result, .. } if call_id == "later"
                && result.text_content().starts_with("TOOL_NOT_STARTED"))));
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
