use super::*;

const UPDATE: &str = "Only report the total. /example";

fn input() -> RunInput {
    RunInput::try_prompt(scope(), "Summarize the records").unwrap()
}

struct Inject<'a> {
    steering: &'a Steering,
    on: &'static str,
    events: Mutex<Vec<String>>,
}
impl EventSink for Inject<'_> {
    fn emit(&self, event: Event) {
        let mut events = self.events.lock().unwrap();
        let target = if self.on == "finalizer" {
            event.kind == "model_attempt_completed" && event.model_turns == 2
        } else {
            event.kind == self.on && !events.contains(&event.kind)
        };
        if target {
            self.steering.try_submit(UPDATE).unwrap();
        }
        events.push(event.kind.clone());
    }
}

struct Recording {
    script: Script,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait]
impl Model for Recording {
    async fn complete(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse> {
        self.requests.lock().unwrap().push(request.clone());
        self.script.complete(request, cancel).await
    }
}

fn observations(messages: &[Message]) -> usize {
    messages
        .iter()
        .filter(|m| matches!(m.as_ref(), MessageData::User { text } if text == UPDATE))
        .count()
}

fn configured<'a>(
    model: &'a dyn Model,
    tools: &'a dyn Toolbox,
    store: &'a dyn CheckpointStore,
    inject: &'a Inject<'a>,
    turns: u32,
) -> Engine<'a> {
    configured_with_budget(
        model,
        tools,
        store,
        inject,
        BudgetData {
            model_turns: turns,
            ..Default::default()
        },
    )
}

fn configured_with_budget<'a>(
    model: &'a dyn Model,
    tools: &'a dyn Toolbox,
    store: &'a dyn CheckpointStore,
    inject: &'a Inject<'a>,
    budget: BudgetData,
) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model,
        tools,
        store,
        skills: None,
        events: inject,
        budget: Budget::try_new(budget).unwrap(),
        system: "Be useful".into(),
    })
    .unwrap()
    .with_steering(inject.steering)
}

#[tokio::test]
async fn steering_starts_a_new_read_cycle_even_when_the_cache_survives() {
    let steering = Steering::new(scope());
    let inject = Inject {
        steering: &steering,
        on: "tool_completed",
        events: Mutex::default(),
    };
    let model = Recording {
        script: Script::new(vec![
            call("before", "read", json!({})),
            call("first", "read", json!({})),
            call("second", "read", json!({})),
            call("third", "read", json!({})),
            done(),
        ]),
        requests: Mutex::default(),
    };
    let result = configured(
        &model,
        &Tools::default(),
        &MemoryStore::default(),
        &inject,
        5,
    )
    .with_loop_reminders()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.cache_hits, 3);
    let requests = model.requests.lock().unwrap();
    assert_eq!(observations(&requests[1].messages), 1);
    for (index, request) in requests.iter().enumerate() {
        let hinted = request.messages.iter().any(|m| {
            matches!(m.as_ref(),
            MessageData::User { text } if text.starts_with("Repeated reads"))
        });
        assert_eq!(hinted, index == 4);
    }
}

#[tokio::test]
async fn new_input_supersedes_drafts_and_uncommitted_calls() {
    for stale in [
        call("a", "write", json!({"value": 12})),
        call("b", "read", json!({})),
        ModelResponse::try_new(ModelResponseData {
            text: "obsolete".into(),
            ..Default::default()
        })
        .unwrap(),
        ModelResponse::try_new(ModelResponseData {
            text: "obsolete".into(),
            finish: ModelFinish::MaxTokens,
            ..Default::default()
        })
        .unwrap(),
    ] {
        let steering = Steering::new(scope());
        let inject = Inject {
            steering: &steering,
            on: "model_attempt_completed",
            events: Mutex::default(),
        };
        let model = Recording {
            script: Script::new(vec![stale, done()]),
            requests: Mutex::default(),
        };
        let store = MemoryStore::default();
        let tools = Tools::default();
        let result = configured(&model, &tools, &store, &inject, 2)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.output, "done");
        assert_eq!(result.progress.model_turns, 2);
        assert!(result.pending.is_empty());
        assert!(tools.calls.lock().unwrap().is_empty());
        assert!(steering.pending().is_none());
        assert!(
            inject
                .events
                .lock()
                .unwrap()
                .iter()
                .any(|e| e == "model_response_superseded")
        );
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert_eq!(saved.messages.len(), 3);
        assert_eq!(observations(&saved.messages), 1);
        let requests = model.requests.lock().unwrap();
        assert_eq!(observations(&requests[0].messages), 0);
        assert_eq!(observations(&requests[1].messages), 1);
    }
}

#[tokio::test]
async fn a_followup_reaches_the_summarizer_even_when_the_opening_request_is_oversized() {
    let (rows, context) =
        compact_after_updates(&[UPDATE], "Report only the total after reading both pages.").await;
    assert_eq!(observations(&rows), 1);
    assert!(context.contains("Report only the total"));
}

#[tokio::test]
async fn compaction_keeps_adjacent_clarifications_when_the_summarizer_fails() {
    let region = "対象は国内のみ";
    let padded = format!("{}Hidden", "　".repeat(300));
    for summary in [" ", padded.as_str()] {
        let (rows, context) = compact_after_updates(&[region, UPDATE], summary).await;
        assert!(rows.windows(2).any(
            |pair| matches!(pair[0].as_ref(), MessageData::User { text } if text == region)
                && matches!(pair[1].as_ref(), MessageData::User { text } if text == UPDATE)
        ));
        assert!(context.contains("Summarize records"));
        assert!(context.find(region).unwrap() < context.find(UPDATE).unwrap());
    }
}

#[tokio::test]
async fn a_long_opening_keeps_its_final_constraint_without_a_followup() {
    let (rows, context) = compact_after_updates(&[], " ").await;
    assert!(
        matches!(rows[0].as_ref(), MessageData::Context { text } if text.starts_with("Opening context (excerpt): "))
    );
    assert!(context.contains("Summarize records") && context.ends_with("in this region"));
}

async fn compact_after_updates(updates: &[&str], summary: &str) -> (Vec<Message>, String) {
    struct Clarify<'a>(&'a Steering, &'a [&'a str], AtomicUsize);
    impl EventSink for Clarify<'_> {
        fn emit(&self, event: Event) {
            if event.kind == "tool_completed" && self.2.fetch_add(1, Ordering::SeqCst) == 0 {
                for text in self.1 {
                    self.0.try_submit(text).unwrap();
                }
            }
        }
    }
    let steering = Steering::try_with_capacity(scope(), updates.len().max(1)).unwrap();
    let inject = Clarify(&steering, updates, AtomicUsize::new(0));
    let model = Recording {
        script: Script::new(vec![
            call("first", "read", json!({"page": 1})),
            call("second", "read", json!({"page": 2})),
            ModelResponse::try_new(ModelResponseData {
                text: summary.into(),
                ..Default::default()
            })
            .unwrap(),
            done(),
        ]),
        requests: Mutex::default(),
    };
    let tools = Tools::default();
    let store = MemoryStore::default();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &inject,
        budget: Budget::try_new(BudgetData {
            history_messages: 4,
            summary_chars: 300,
            tool_result_chars: 384,
            ..Default::default()
        })
        .unwrap(),
        system: "Be useful".into(),
    })
    .unwrap()
    .with_steering(&steering);
    let prompt = format!("Summarize records {} in this region", "文😀".repeat(2000));
    let result = engine
        .run(
            RunInput::try_prompt(scope(), prompt).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.compactions, 1);
    assert_eq!(*tools.calls.lock().unwrap(), ["read", "read"]);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        observations(&requests[1].messages),
        usize::from(updates.contains(&UPDATE))
    );
    assert!(requests[2].tools.is_empty());
    let MessageData::User { text } = requests[2].messages[0].as_ref() else {
        panic!()
    };
    assert!(text.chars().count() <= 384);
    assert!(text.contains("Summarize records") && text.contains("in this region"));
    let rows: Vec<Message> = serde_json::from_str(text).unwrap();
    let MessageData::Context { text } = requests[3].messages[0].as_ref() else {
        panic!()
    };
    (rows, text.clone())
}

#[tokio::test]
async fn no_budget_left_preserves_update_without_generating_a_stale_partial() {
    let steering = Steering::new(scope());
    let inject = Inject {
        steering: &steering,
        on: "model_attempt_completed",
        events: Mutex::default(),
    };
    let model = Script::new(vec![done(), done()]);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let result = configured(&model, &tools, &store, &inject, 1)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_eq!(result.budget_exhausted_by.as_deref(), Some("model_turns"));
    assert_ne!(result.output, "done");
    assert_eq!(steering.pending().as_deref(), Some(UPDATE));
    assert_eq!(model.responses.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn steering_is_scoped_and_never_overwrites_an_undelivered_update() {
    let steering = Steering::new(scope());
    assert!(steering.try_submit(" ").is_err());
    assert!(steering.try_submit("a".repeat(1_000_001)).is_err());
    steering.try_submit(UPDATE).unwrap();
    assert!(steering.try_submit("replace").is_err());
    let mut other = scope().into_data();
    other.principal = "other".into();
    let request = RunInput::try_prompt(Scope::try_new(other).unwrap(), "go").unwrap();
    let model = Script::new(vec![done()]);
    let store = MemoryStore::default();
    let tools = Tools::default();
    let engine = engine(&model, &tools, &store).with_steering(&steering);
    assert!(matches!(
        engine.run(request, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(steering.pending().as_deref(), Some(UPDATE));
    let result = engine.run(input(), CancellationToken::new()).await.unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert!(steering.pending().is_none());
    assert_eq!(result.progress.model_turns, 1);
}

#[test]
fn steering_bounds_the_whole_queue_in_utf8_bytes() {
    assert!(Steering::try_with_capacity(scope(), 0).is_err());
    assert!(Steering::try_with_capacity(scope(), 10_001).is_err());
    let inbox = Steering::try_with_capacity(scope(), 3).unwrap();
    inbox.try_submit("a".repeat(999_997)).unwrap();
    assert!(inbox.try_submit("日本").is_err());
    inbox.try_submit("日").unwrap();
    assert!(inbox.try_submit("a").is_err());
    assert_eq!(inbox.pending_messages().len(), 2);
}

#[tokio::test]
async fn a_batch_reaches_the_gate_and_model_in_order_in_one_turn() {
    #[derive(Default)]
    struct Check(Vec<String>);
    impl CompletionCheck for Check {
        fn observe_steering(&mut self, text: &str) {
            self.0.push(text.to_owned());
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            assert_eq!(self.0, [UPDATE, "Use euros"]);
            CompletionDecision::Accept
        }
    }
    let gate = CompletionGate::new(1, |_| Check::default());
    let steering = Steering::try_with_capacity(scope(), 2).unwrap();
    steering.try_submit(UPDATE).unwrap();
    steering.try_submit("Use euros").unwrap();
    assert!(steering.try_submit("replace").is_err());
    assert_eq!(steering.pending().as_deref(), Some(UPDATE));
    let inject = Inject {
        steering: &steering,
        on: "",
        events: Mutex::default(),
    };
    let model = Recording {
        script: Script::new(vec![done()]),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let tools = Tools::default();
    let result = configured(&model, &tools, &store, &inject, 1)
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    let events = inject.events.lock().unwrap();
    assert_eq!(
        events.iter().filter(|e| *e == "steering_applied").count(),
        1
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let users: Vec<_> = requests[0]
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::User { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(users.starts_with(&["Summarize the records", UPDATE, "Use euros"]));
    assert!(steering.pending_messages().is_empty());
    steering.try_submit("a".repeat(1_000_000)).unwrap();
}

#[tokio::test]
async fn a_followup_at_delivery_does_not_spend_the_last_turn_on_an_unsent_request() {
    let steering = Steering::new(scope());
    steering.try_submit("Use euros").unwrap();
    let inject = Inject {
        steering: &steering,
        on: "steering_applied",
        events: Mutex::default(),
    };
    let store = MemoryStore::default();
    let tools = Tools::default();
    let model = Recording {
        script: Script::new(vec![done()]),
        requests: Mutex::default(),
    };
    let result = configured(&model, &tools, &store, &inject, 1)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 1);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(observations(&requests[0].messages), 1);
    assert!(
        requests[0]
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::User { text } if text == "Use euros"))
    );
    assert!(steering.pending().is_none());
}

#[tokio::test]
async fn steering_before_dispatch_rebuilds_guidance_without_spending_the_last_turn() {
    struct Check(bool);
    impl CompletionCheck for Check {
        fn observe_steering(&mut self, text: &str) {
            self.0 = text == UPDATE;
        }
        fn guidance(&self, _: &[ToolSpec]) -> Option<String> {
            Some(if self.0 { "Report total" } else { "List items" }.into())
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            assert!(self.0);
            CompletionDecision::Accept
        }
    }
    let steering = Steering::new(scope());
    steering.try_submit("Use euros").unwrap();
    let inject = Inject {
        steering: &steering,
        on: "model_started",
        events: Mutex::default(),
    };
    let gate = CompletionGate::new(0, |_| Check(false));
    let model = Recording {
        script: Script::new(vec![done()]),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let tools = Tools::default();
    let result = configured(&model, &tools, &store, &inject, 1)
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 1);
    assert!(steering.pending().is_none());
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(observations(&saved.messages), 1);
    let journal = saved.run_journal.as_ref().unwrap();
    assert_eq!(
        journal
            .events
            .iter()
            .filter(|e| matches!(***e, RunLifecycleData::StepStart { .. }))
            .count(),
        1
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let users: Vec<_> = requests[0]
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::User { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(users.starts_with(&[
        "Summarize the records",
        "Use euros",
        UPDATE,
        "Host guidance: Report total"
    ]));
    assert!(!users.contains(&"Host guidance: List items"));
    let events = inject.events.lock().unwrap();
    for kind in ["model_started", "model_attempt_started"] {
        assert_eq!(events.iter().filter(|e| *e == kind).count(), 1);
    }
}

#[tokio::test]
async fn continuous_submissions_cannot_force_unbounded_saves_or_stale_calls() {
    struct Refill<'a>(&'a Steering, AtomicUsize);
    impl EventSink for Refill<'_> {
        fn emit(&self, event: Event) {
            if event.kind == "steering_applied" {
                assert!(self.1.fetch_add(1, Ordering::SeqCst) < 2);
                self.0.try_submit(UPDATE).unwrap();
            }
        }
    }
    let steering = Steering::new(scope());
    steering.try_submit(UPDATE).unwrap();
    let refill = Refill(&steering, AtomicUsize::new(0));
    let store = MemoryStore::default();
    let result = Engine::try_new(EngineOptions {
        model: &Script::new(vec![]),
        tools: &Tools::default(),
        store: &store,
        skills: None,
        events: &refill,
        budget: Budget::try_new(BudgetData {
            model_turns: 1,
            ..Default::default()
        })
        .unwrap(),
        system: "Be useful".into(),
    })
    .unwrap()
    .with_steering(&steering)
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_eq!(steering.pending().as_deref(), Some(UPDATE));
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(observations(&saved.messages), 2);
}

#[tokio::test]
async fn another_store_cannot_consume_an_active_runs_inbox() {
    struct Waiting(tokio::sync::Notify);
    #[async_trait]
    impl Model for Waiting {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    let inbox = Steering::new(scope());
    let tools = Tools::default();
    let waiting = Waiting(Default::default());
    let first_store = MemoryStore::default();
    let first = engine(&waiting, &tools, &first_store).with_steering(&inbox);
    let script = Script::new(vec![done()]);
    let second_store = MemoryStore::default();
    let second = engine(&script, &tools, &second_store).with_steering(&inbox);
    let cancel = CancellationToken::new();
    let (outcome, ()) = tokio::join!(first.run(input(), cancel.clone()), async {
        waiting.0.notified().await;
        assert!(matches!(
            second.run(input(), CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
        cancel.cancel();
    });
    assert_eq!(outcome.unwrap().termination, Termination::Cancelled);
    assert!(
        second_store
            .load(&scope().key().unwrap())
            .await
            .unwrap()
            .is_none()
    );
    inbox.try_submit(UPDATE).unwrap();
    second.run(input(), CancellationToken::new()).await.unwrap();
    assert!(inbox.pending().is_none());
}

#[tokio::test]
async fn a_submission_during_commit_remains_queued_after_acknowledgement() {
    struct Submit<'a>(&'a Steering, CancellationToken);
    impl CheckpointObserver for Submit<'_> {
        fn observe(&self, cp: &Checkpoint) {
            if observations(&cp.messages) == 1 && !self.1.is_cancelled() {
                self.0.try_submit("late").unwrap();
                self.1.cancel();
            }
        }
    }
    let steering = Steering::try_with_capacity(scope(), 2).unwrap();
    steering.try_submit(UPDATE).unwrap();
    let cancel = CancellationToken::new();
    let observer = Submit(&steering, cancel.clone());
    let store = MemoryStore::default();
    let result = Engine::try_new_observed(
        EngineOptions {
            model: &Script::new(vec![]),
            tools: &Tools::default(),
            store: &store,
            skills: None,
            events: &NoEvents,
            budget: Budget::default(),
            system: "Be useful".into(),
        },
        &observer,
    )
    .unwrap()
    .with_steering(&steering)
    .run(input(), cancel)
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::Cancelled);
    assert_eq!(result.progress.model_turns, 0);
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(observations(&saved.messages), 1);
    assert!(
        !saved
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::User { text } if text == "late"))
    );
    assert_eq!(steering.pending().as_deref(), Some("late"));
    assert_eq!(steering.pending_messages().len(), 1);
    assert!(steering.try_submit("a".repeat(999_997)).is_err());
    steering.try_submit("a".repeat(999_996)).unwrap();
}

#[tokio::test]
async fn cancellation_during_dispatch_save_prevents_the_write_and_keeps_input_queued() {
    dispatch_save_update("write", true, true).await;
}

#[tokio::test]
async fn interruptible_dispatch_save_skips_the_batch_without_spending_read_limits() {
    for first in ["write", "read"] {
        dispatch_save_update(first, true, false).await;
    }
}

#[tokio::test]
async fn default_dispatch_save_still_finishes_the_batch_before_applying_input() {
    dispatch_save_update("write", false, false).await;
}

async fn dispatch_save_update(first: &str, interrupt: bool, cancel: bool) {
    struct Submit<'a>(&'a Steering, Option<CancellationToken>);
    impl CheckpointObserver for Submit<'_> {
        fn observe(&self, cp: &Checkpoint) {
            if cp
                .pending
                .get("z")
                .is_some_and(|p| matches!(p.state, PendingState::Started))
            {
                self.0.try_submit(UPDATE).unwrap();
                if let Some(token) = &self.1 {
                    token.cancel();
                }
            }
        }
    }
    let mut inbox = Steering::new(scope());
    if interrupt {
        inbox = inbox.with_batch_interruption();
    }
    let token = CancellationToken::new();
    let observer = Submit(&inbox, cancel.then(|| token.clone()));
    let args = if first == "write" {
        json!({"value": 7})
    } else {
        json!({})
    };
    let mut batch = call("z", first, args).into_data();
    batch
        .calls
        .push(ToolCall::try_call("a", "poll", json!({})).unwrap());
    let mut replies = vec![ModelResponse::try_new(batch).unwrap()];
    if interrupt {
        replies.push(call("fresh", "read", json!({})));
    }
    replies.push(done());
    let model = Recording {
        script: Script::new(replies),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let events = Inject {
        steering: &inbox,
        on: "unused",
        events: Mutex::default(),
    };
    let tools = PolicyTools {
        inner: Tools::default(),
        local_write: false,
    };
    let result = Engine::try_new_observed(
        EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: None,
            events: &events,
            budget: Budget::try_new(BudgetData {
                same_call: 1,
                read_calls_per_tool: 1,
                ..Default::default()
            })
            .unwrap(),
            system: "Be useful".into(),
        },
        &observer,
    )
    .unwrap()
    .with_steering(&inbox)
    .run(input(), token)
    .await
    .unwrap();
    let calls = tools.inner.calls.into_inner().unwrap();
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(cp.pending.is_empty() && cp.verifications.is_empty());
    let events = events.events.into_inner().unwrap();
    let count = |kind| events.iter().filter(|e| *e == kind).count();
    assert_eq!(
        count("tool_batch_superseded"),
        usize::from(interrupt && !cancel)
    );
    if cancel {
        assert!(calls.is_empty());
        assert_eq!(result.termination, Termination::Cancelled);
        assert_eq!(inbox.pending().as_deref(), Some(UPDATE));
        assert_eq!(observations(&cp.messages), 0);
    } else {
        assert_eq!(result.termination, Termination::FinalResponse);
        assert!(inbox.pending().is_none());
        let requests = model.requests.lock().unwrap();
        assert_eq!(observations(&requests[1].messages), 1);
        if interrupt {
            assert_eq!(calls, ["read"]);
        } else {
            assert_eq!(calls, ["write", "read", "poll"]);
            assert_eq!(result.progress.mutations, 1);
            return;
        }
    }
    assert_eq!(result.progress.mutations, 0);
    assert_eq!(result.progress.tool_calls, u32::from(!cancel));
    assert_eq!(count("tool_started"), usize::from(!cancel));
    let skipped: Vec<_> = cp
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::Tool {
                call_id, result, ..
            } if result.text_content().starts_with("TOOL_NOT_STARTED") => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(skipped, ["z", "a"]);
}

#[tokio::test]
async fn steering_can_skip_the_rest_of_a_batch_after_verifying_the_started_write() {
    for interrupt in [false, true] {
        let steering = Steering::new(scope());
        let steering = if interrupt {
            steering.with_batch_interruption()
        } else {
            steering
        };
        let inject = Inject {
            steering: &steering,
            on: "tool_started",
            events: Mutex::default(),
        };
        let mut batch = write_batch().into_data();
        batch
            .calls
            .push(ToolCall::try_call("local", "local", json!({})).unwrap());
        let model = Recording {
            script: Script::new(vec![ModelResponse::try_new(batch).unwrap(), done()]),
            requests: Mutex::default(),
        };
        let tools = BatchTools {
            tools: Tools::default(),
            approve_second: true,
            reject_readback: false,
        };
        let store = MemoryStore::default();
        let result = configured(&model, &tools, &store, &inject, 2)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(*tools.tools.calls.lock().unwrap(), ["write", "read"]);
        assert!(result.verifications.is_empty());
        assert_eq!(result.progress.tool_calls, 2);
        assert_eq!(result.progress.mutations, 1);
        if !interrupt {
            assert_eq!(result.termination, Termination::ApprovalPending);
            assert_eq!(steering.pending().as_deref(), Some(UPDATE));
            continue;
        }
        assert_eq!(result.termination, Termination::FinalResponse);
        assert!(result.pending.is_empty());
        assert!(steering.pending().is_none());
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        validate_messages(&saved.messages, false).unwrap();
        assert_eq!(observations(&saved.messages), 1);
        let requests = model.requests.lock().unwrap();
        let history = &requests[1].messages;
        validate_messages(history, false).unwrap();
        assert_eq!(observations(history), 1);
        let skipped: Vec<_> = history
            .iter()
            .take_while(|m| !matches!(m.as_ref(), MessageData::User { text } if text == UPDATE))
            .filter_map(|message| match message.as_ref() {
                MessageData::Tool {
                    call_id, result, ..
                } if result.is_error => {
                    assert!(result.text_content().starts_with("TOOL_NOT_STARTED"));
                    Some(call_id.as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(skipped, ["second", "local"]);
        assert_eq!(
            inject
                .events
                .lock()
                .unwrap()
                .iter()
                .filter(|e| *e == "tool_batch_superseded")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn concluding_tools_can_be_superseded_in_preflight_but_not_after_dispatch() {
    use std::sync::Arc;
    struct Review {
        inbox: Arc<Steering>,
        update: bool,
    }
    impl CompletionCheck for Review {
        fn check_submission(&self, _: &ToolCall, _: u8) -> CompletionDecision {
            assert!(self.inbox.pending().is_none());
            if self.update {
                self.inbox.try_submit(UPDATE).unwrap();
            }
            CompletionDecision::Accept
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }
    struct Submit<'a> {
        preflight: Option<&'a Steering>,
        calls: AtomicUsize,
    }
    #[async_trait]
    impl Toolbox for Submit<'_> {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![ToolSpec::try_read(
                "finish",
                json!({"type":"object"}),
            )?])
        }
        async fn check_definition(&self, _: &ToolSpec) -> Result<()> {
            if let Some(inbox) = self.preflight {
                inbox.try_submit(UPDATE)?;
            }
            Ok(())
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            ToolResult::text("submitted").try_with_conclusion(true)
        }
    }
    for at in ["definition", "review", "dispatch"] {
        let steering = Arc::new(Steering::new(scope()).with_batch_interruption());
        let inbox = steering.clone();
        let gate = CompletionGate::new(0, move |_| Review {
            inbox: inbox.clone(),
            update: at == "review",
        });
        let inject = Inject {
            steering: &steering,
            on: "tool_started",
            events: Mutex::default(),
        };
        let tools = Submit {
            preflight: (at == "definition").then_some(&steering),
            calls: AtomicUsize::new(0),
        };
        let model = Script::new(vec![call("f", "finish", json!({})), done()]);
        let store = MemoryStore::default();
        let result = configured(&model, &tools, &store, &inject, 2)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        if at != "dispatch" {
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.progress.tool_calls, 0);
            assert_eq!(tools.calls.load(Ordering::SeqCst), 0);
            assert!(steering.pending().is_none());
        } else {
            assert_eq!(result.termination, Termination::ToolConcluded);
            assert_eq!(tools.calls.load(Ordering::SeqCst), 1);
            assert_eq!(steering.pending().as_deref(), Some(UPDATE));
        }
    }
}

#[tokio::test]
async fn approved_work_settles_once_before_steering_and_the_next_request() {
    let model = Recording {
        script: Script::new(vec![call("w", "write", json!({"value": 7})), done()]),
        requests: Mutex::default(),
    };
    let tools = Tools::default();
    let store = MemoryStore::default();
    let steering = Steering::new(scope()).with_batch_interruption();
    let engine = engine(&model, &tools, &store).with_steering(&steering);
    let pending = engine.run(input(), CancellationToken::new()).await.unwrap();
    let PendingState::Approval { intent } = &pending.pending[0].state else {
        panic!()
    };
    let mut resume = input().into_data();
    resume.prompt = None;
    steering.try_submit(UPDATE).unwrap();
    let waiting = engine
        .run(
            RunInput::try_new(resume.clone()).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(waiting.termination, Termination::ApprovalPending);
    assert_eq!(steering.pending().as_deref(), Some(UPDATE));
    assert!(tools.calls.lock().unwrap().is_empty());
    resume.approved.insert(intent.clone());
    let result = engine
        .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert!(result.verifications.is_empty());
    assert_eq!(*tools.calls.lock().unwrap(), ["write", "read"]);
    let requests = model.requests.lock().unwrap();
    assert!(
        matches!(requests[1].messages[2].as_ref(), MessageData::Tool { call_id, .. } if call_id == "w")
    );
    assert_eq!(observations(&requests[1].messages[3..]), 1);
    assert!(steering.pending().is_none());
}

#[tokio::test]
async fn clarification_updates_the_host_without_resetting_correction_limits() {
    struct Check(bool);
    impl CompletionCheck for Check {
        fn observe_steering(&mut self, text: &str) {
            assert_eq!(text, UPDATE);
            self.0 = true;
        }
        fn check(&self, _: &str, corrections: u8) -> CompletionDecision {
            assert_eq!(self.0, corrections == 1);
            CompletionDecision::Retry("Still missing evidence".into())
        }
    }
    let steering = Steering::new(scope());
    let inject = Inject {
        steering: &steering,
        on: "completion_retry",
        events: Mutex::default(),
    };
    let gate = CompletionGate::new(1, |_| Check(false));
    let model = Recording {
        script: Script::new(vec![done(), done(), done()]),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let tools = Tools::default();
    let result = configured(&model, &tools, &store, &inject, 3)
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(result.progress.model_turns, 2);
    let requests = model.requests.lock().unwrap();
    assert_eq!(observations(&requests[1].messages), 1);
    assert!(requests[1].messages.iter().any(|m| matches!(m.as_ref(), MessageData::User { text } if text.contains("Still missing evidence"))));
    assert!(
        !requests[1]
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::Assistant { text, .. } if text == "done"))
    );
}

#[tokio::test]
async fn an_update_during_finalization_keeps_the_fallback_and_waits_for_delivery() {
    let steering = Steering::new(scope());
    let inject = Inject {
        steering: &steering,
        on: "finalizer",
        events: Mutex::default(),
    };
    let model = Script::new(vec![
        ModelResponse::try_new(ModelResponseData::default()).unwrap(),
        done(),
    ]);
    let store = MemoryStore::default();
    let tools = Tools::default();
    let result = configured(&model, &tools, &store, &inject, 1)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_ne!(result.output, "done");
    assert_eq!(steering.pending().as_deref(), Some(UPDATE));
}

#[tokio::test]
async fn cancellation_at_attempt_completion_keeps_the_update_and_discards_calls() {
    struct Stop<'a>(&'a Steering, CancellationToken);
    impl EventSink for Stop<'_> {
        fn emit(&self, event: Event) {
            if event.kind == "model_attempt_completed" {
                self.0.try_submit(UPDATE).unwrap();
                self.1.cancel();
            }
        }
    }
    let steering = Steering::new(scope());
    let cancel = CancellationToken::new();
    let events = Stop(&steering, cancel.clone());
    let model = Script::new(vec![call("w", "write", json!({"value":7}))]);
    let store = MemoryStore::default();
    let tools = Tools::default();
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &events,
        budget: Budget::default(),
        system: "Be useful".into(),
    })
    .unwrap()
    .with_steering(&steering)
    .run(input(), cancel)
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::Cancelled);
    assert!(result.pending.is_empty());
    assert!(tools.calls.lock().unwrap().is_empty());
    assert_eq!(steering.pending().as_deref(), Some(UPDATE));
}

#[tokio::test(start_paused = true)]
async fn optional_batch_interruption_stops_waiting_to_retry_an_obsolete_read() {
    #[derive(Default)]
    struct Busy(tokio::sync::Notify, AtomicUsize);
    #[async_trait]
    impl Toolbox for Busy {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            if self.1.fetch_add(1, Ordering::SeqCst) == 0 {
                self.0.notify_one();
                return Err(Error::Transient);
            }
            Ok(ToolResult::text("ok"))
        }
    }

    for interrupt in [false, true] {
        let steering = Steering::new(scope());
        let steering = if interrupt {
            steering.with_batch_interruption()
        } else {
            steering
        };
        let tools = Busy::default();
        let model = Recording {
            script: Script::new(vec![call("r", "read", json!({})), done()]),
            requests: Mutex::default(),
        };
        let store = MemoryStore::default();
        let engine = engine(&model, &tools, &store).with_steering(&steering);
        let start = tokio::time::Instant::now();
        let (result, ()) = tokio::join!(engine.run(input(), CancellationToken::new()), async {
            tools.0.notified().await;
            steering.try_submit(UPDATE).unwrap();
        });
        let result = result.unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(start.elapsed().is_zero(), interrupt);
        assert_eq!(result.progress.retries, u32::from(!interrupt));
        assert_eq!(result.progress.tool_calls, 1 + u32::from(!interrupt));
        assert_eq!(tools.1.load(Ordering::SeqCst), 1 + usize::from(!interrupt));
        let requests = model.requests.lock().unwrap();
        let history = &requests[1].messages;
        assert_eq!(observations(history), 1);
        assert!(history.iter().any(|m| matches!(m.as_ref(), MessageData::Tool { call_id, result, .. } if call_id == "r" && result.is_error == interrupt)));
    }
}

#[tokio::test(start_paused = true)]
async fn a_clarification_during_retry_backoff_prevents_a_stale_retry() {
    #[derive(Default)]
    struct Busy(tokio::sync::Notify, AtomicUsize);
    #[async_trait]
    impl Model for Busy {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if self.1.fetch_add(1, Ordering::SeqCst) == 0 {
                self.0.notify_one();
                return Err(Error::Transient);
            }
            assert_eq!(observations(&request.messages), 1);
            Ok(done())
        }
    }
    let model = Busy::default();
    let steering = Steering::new(scope());
    let tools = Tools::default();
    let store = MemoryStore::default();
    let engine = engine(&model, &tools, &store).with_steering(&steering);
    let start = tokio::time::Instant::now();
    let (result, ()) = tokio::join!(engine.run(input(), CancellationToken::new()), async {
        model.0.notified().await;
        steering.try_submit(UPDATE).unwrap();
    });
    let result = result.unwrap();
    assert_eq!(start.elapsed(), std::time::Duration::ZERO);
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 2);
    assert_eq!(result.progress.retries, 0);
}

#[tokio::test(start_paused = true)]
async fn steering_interrupts_a_stalled_attempt_and_preserves_reported_usage() {
    struct Stalled {
        finalizer: bool,
        started: tokio::sync::Notify,
        child: Mutex<Option<CancellationToken>>,
    }
    #[async_trait]
    impl Model for Stalled {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            unreachable!()
        }

        async fn complete_streaming(
            &self,
            request: ModelRequest,
            cancel: CancellationToken,
            observer: &dyn ModelObserver,
        ) -> Result<ModelResponse> {
            if self.finalizer && !request.tools.is_empty() {
                return ModelResponse::try_new(ModelResponseData::default());
            }
            if observations(&request.messages) == 1 {
                assert!(!cancel.is_cancelled());
                return Ok(done());
            }
            observer.emit(ModelDelta::try_usage(ModelUsage::try_new(
                ModelUsageData {
                    input_tokens: 17,
                    output_tokens: 3,
                    ..Default::default()
                },
            )?)?);
            *self.child.lock().unwrap() = Some(cancel);
            self.started.notify_one();
            std::future::pending().await
        }
    }

    for finalizer in [false, true] {
        let model = Stalled {
            finalizer,
            started: Default::default(),
            child: Mutex::default(),
        };
        let steering = Steering::new(scope());
        let inject = Inject {
            steering: &steering,
            on: "",
            events: Mutex::default(),
        };
        let tools = Tools::default();
        let store = MemoryStore::default();
        let engine = configured(
            &model,
            &tools,
            &store,
            &inject,
            if finalizer { 1 } else { 2 },
        );
        let cancel = CancellationToken::new();
        let start = tokio::time::Instant::now();
        let (outcome, ()) = tokio::join!(engine.run(input(), cancel.clone()), async {
            model.started.notified().await;
            steering.try_submit(UPDATE).unwrap();
        });
        let result = outcome.unwrap();
        assert_eq!(start.elapsed(), std::time::Duration::ZERO);
        assert!(!cancel.is_cancelled());
        assert!(model.child.lock().unwrap().as_ref().unwrap().is_cancelled());
        assert_eq!(result.progress.retries, 0);
        if finalizer {
            assert_eq!(result.termination, Termination::BudgetExhausted);
            assert_eq!(steering.pending().as_deref(), Some(UPDATE));
        } else {
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.progress.model_turns, 2);
            assert_eq!(result.output, "done");
            assert!(steering.pending().is_none());
        }
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        let journal = saved.run_journal.as_ref().unwrap();
        let step = if finalizer { 2 } else { 1 };
        assert!(
            journal
                .events
                .iter()
                .any(|e| matches!(&**e, RunLifecycleData::StepEnd {
            step: n, usage: Some(usage), ..
        } if *n == step && usage.input_tokens == 17 && usage.output_tokens == 3))
        );
        let events = inject.events.lock().unwrap();
        for name in ["model_attempt_cancelled", "model_response_superseded"] {
            assert_eq!(events.iter().filter(|e| **e == name).count(), 1);
        }
    }
}

#[tokio::test]
async fn clarification_after_truncation_does_not_restore_writes_or_rearm_recovery() {
    for on in ["model_attempt_completed", "model_output_retry"] {
        clarify_truncated_response(on).await;
    }
}

async fn clarify_truncated_response(on: &'static str) {
    let steering = Steering::new(scope());
    let inject = Inject {
        steering: &steering,
        on,
        events: Mutex::default(),
    };
    let cut = |text: &str| {
        ModelResponse::try_new(ModelResponseData {
            text: text.into(),
            finish: ModelFinish::MaxTokens,
            ..Default::default()
        })
        .unwrap()
    };
    let model = Recording {
        script: Script::new(vec![
            cut("stale"),
            call("r", "read", json!({})),
            cut("updated"),
            done(),
        ]),
        requests: Mutex::default(),
    };
    let result = configured(
        &model,
        &Tools::default(),
        &MemoryStore::default(),
        &inject,
        4,
    )
    .with_output_limit_recovery()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::ModelOutputLimit);
    assert_eq!(result.output, "updated");
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for request in &requests[1..] {
        assert_eq!(observations(&request.messages), 1);
        assert!(request.tools.iter().all(|tool| tool.policy.read_only()));
        let messages = serde_json::to_string(&request.messages).unwrap();
        assert!(!messages.contains("earlier draft"));
        assert!(messages.contains("Only reads and harness controls remain available"));
    }
}

#[tokio::test]
async fn scope_invalidation_can_supersede_an_unreviewed_candidate() {
    use std::sync::Arc;

    struct Routes {
        model: Script,
        epoch: AtomicUsize,
    }
    #[async_trait]
    impl Model for Routes {
        async fn complete(
            &self,
            request: ModelRequest,
            cancel: CancellationToken,
        ) -> Result<ModelResponse> {
            let response = self.model.complete(request, cancel).await?;
            if !response.text.is_empty() || !response.calls.is_empty() {
                self.epoch.store(1, Ordering::SeqCst);
            }
            Ok(response)
        }
    }
    #[async_trait]
    impl Toolbox for Routes {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![ToolSpec::try_read(
                "finish",
                json!({"type":"object"}),
            )?])
        }
        fn cache_epoch(&self) -> Result<u64> {
            Ok(self.epoch.load(Ordering::SeqCst) as u64)
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            panic!("obsolete submission dispatched")
        }
    }
    #[derive(Clone)]
    struct Review {
        inbox: Arc<Steering>,
        obsolete: Arc<AtomicUsize>,
        cancel: Option<CancellationToken>,
    }
    impl CompletionCheck for Review {
        fn invalidate_read_scope(&mut self) {
            self.inbox.try_submit(UPDATE).unwrap();
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
        }
        fn check(&self, answer: &str, corrections: u8) -> CompletionDecision {
            assert_eq!(corrections, 0);
            if answer == "done" {
                return CompletionDecision::Accept;
            }
            self.obsolete.fetch_add(1, Ordering::SeqCst);
            CompletionDecision::Reject
        }
        fn check_submission(&self, _: &ToolCall, corrections: u8) -> CompletionDecision {
            self.check("obsolete", corrections)
        }
        fn accept_partial_response(&self, _: PartialResponse<'_>) -> bool {
            self.obsolete.fetch_add(1, Ordering::SeqCst);
            false
        }
    }

    for phase in [
        "submission",
        "answer",
        "truncated",
        "finalizer",
        "default_batch",
        "cancel_submission",
        "cancel_answer",
        "cancel_truncated",
    ] {
        let mut steering = Steering::new(scope());
        if phase != "default_batch" {
            steering = steering.with_batch_interruption();
        }
        let inbox = Arc::new(steering);
        let obsolete = Arc::new(AtomicUsize::new(0));
        let cancel = CancellationToken::new();
        let review = Review {
            inbox: inbox.clone(),
            obsolete: obsolete.clone(),
            cancel: phase.starts_with("cancel_").then(|| cancel.clone()),
        };
        let gate = CompletionGate::new(0, move |_| review.clone()).with_cache_epoch_tracking();
        let candidate = match phase {
            "submission" | "default_batch" | "cancel_submission" => call("f", "finish", json!({})),
            _ => ModelResponse::try_new(ModelResponseData {
                text: "obsolete".into(),
                finish: if phase.ends_with("truncated") {
                    ModelFinish::MaxTokens
                } else {
                    ModelFinish::Complete
                },
                ..Default::default()
            })
            .unwrap(),
        };
        let script = if phase == "finalizer" {
            vec![
                ModelResponse::try_new(ModelResponseData::default()).unwrap(),
                candidate,
            ]
        } else {
            vec![candidate, done()]
        };
        let routes = Routes {
            model: Script::new(script),
            epoch: AtomicUsize::new(0),
        };
        let inject = Inject {
            steering: &inbox,
            on: "unused",
            events: Mutex::default(),
        };
        let turns = if phase == "finalizer" { 1 } else { 2 };
        let store = MemoryStore::default();
        let result = configured(&routes, &routes, &store, &inject, turns)
            .with_completion_gate(&gate)
            .run(input(), cancel)
            .await
            .unwrap();
        assert_eq!(
            obsolete.load(Ordering::SeqCst),
            usize::from(phase == "default_batch"),
            "{phase}"
        );
        assert_eq!(result.progress.tool_calls, 0);
        let expected = match phase {
            "default_batch" => Termination::NoProgress,
            _ if phase.starts_with("cancel_") => Termination::Cancelled,
            "finalizer" => Termination::BudgetExhausted,
            _ => Termination::FinalResponse,
        };
        assert_eq!(result.termination, expected, "{phase}");
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(saved.pending.is_empty());
        let events = inject.events.lock().unwrap();
        let event = match phase {
            "submission" => Some("tool_batch_superseded"),
            "default_batch" => Some("completion_rejected"),
            _ if expected == Termination::Cancelled => None,
            _ => Some("model_response_superseded"),
        };
        if let Some(event) = event {
            assert_eq!(
                events.iter().filter(|kind| *kind == event).count(),
                1,
                "{phase}"
            );
        }
        if expected == Termination::FinalResponse {
            assert_eq!(result.output, "done");
            assert_eq!(observations(&saved.messages), 1);
            assert!(inbox.pending().is_none());
        } else {
            assert_eq!(inbox.pending().as_deref(), Some(UPDATE));
        }
    }
}

#[tokio::test]
async fn steering_or_cancellation_during_host_review_prevents_publication() {
    use std::sync::Arc;
    struct Review {
        inbox: Arc<Steering>,
        cancel: Option<CancellationToken>,
    }
    impl Review {
        fn intervene(&self) {
            self.inbox.try_submit(UPDATE).unwrap();
            if let Some(token) = &self.cancel {
                token.cancel();
            }
        }
    }
    impl CompletionCheck for Review {
        fn check(&self, answer: &str, _: u8) -> CompletionDecision {
            if answer == "obsolete" {
                self.intervene();
            }
            CompletionDecision::Accept
        }
        fn accept_partial_response(&self, partial: PartialResponse<'_>) -> bool {
            assert_eq!(partial.output, "obsolete");
            self.intervene();
            true
        }
    }
    for stop in [false, true] {
        for phase in ["answer", "truncated", "truncated_no_retry", "finalizer"] {
            let steering = Arc::new(Steering::new(scope()));
            let inbox = steering.clone();
            let cancel = CancellationToken::new();
            let signal = stop.then(|| cancel.clone());
            let gate = CompletionGate::new(0, move |_| Review {
                inbox: inbox.clone(),
                cancel: signal.clone(),
            });
            let inject = Inject {
                steering: &steering,
                on: "unused",
                events: Mutex::default(),
            };
            let mut draft = ModelResponseData {
                text: "obsolete".into(),
                ..Default::default()
            };
            if phase.starts_with("truncated") {
                draft.finish = ModelFinish::MaxTokens;
            }
            native_replay(&mut draft).unwrap();
            let mut script = vec![ModelResponse::try_new(draft).unwrap(), done()];
            let turns = if phase == "finalizer" {
                script.insert(
                    0,
                    ModelResponse::try_new(ModelResponseData::default()).unwrap(),
                );
                1
            } else {
                2
            };
            let model = Recording {
                script: Script::new(script),
                requests: Mutex::default(),
            };
            let store = MemoryStore::default();
            let tools = Tools::default();
            let engine = if phase == "truncated_no_retry" {
                // The partial reviewer can supersede a draft even when
                // there is no room for an automatic recovery.
                configured_with_budget(
                    &model,
                    &tools,
                    &store,
                    &inject,
                    BudgetData {
                        model_turns: turns,
                        no_progress: 1,
                        ..Default::default()
                    },
                )
                .with_output_limit_recovery()
            } else {
                configured(&model, &tools, &store, &inject, turns)
            };
            let result = engine
                .with_completion_gate(&gate)
                .run(input(), cancel)
                .await
                .unwrap();
            assert_ne!(result.output, "obsolete", "{phase}");
            let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
            let history = serde_json::to_string(&saved.messages).unwrap();
            assert!(!history.contains("obsolete") && !history.contains("PRIVATE_"));
            if phase == "finalizer" || stop {
                assert_eq!(
                    result.termination,
                    if phase == "finalizer" {
                        Termination::BudgetExhausted
                    } else {
                        Termination::Cancelled
                    }
                );
                assert_eq!(steering.pending().as_deref(), Some(UPDATE));
            } else {
                assert_eq!(result.output, "done");
                assert_eq!(observations(&saved.messages), 1);
                if phase == "truncated_no_retry" {
                    let requests = model.requests.lock().unwrap();
                    assert!(
                        requests[1]
                            .tools
                            .iter()
                            .all(|tool| tool.policy.read_only() && !tool.local)
                    );
                }
                assert!(
                    inject
                        .events
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|event| event == "model_response_superseded")
                );
            }
        }
    }
}

#[tokio::test]
async fn a_fully_superseded_batch_leaves_feedback_for_the_clarification() {
    use std::sync::Arc;
    struct Review {
        inbox: Arc<Steering>,
        interrupt_at: &'static str,
        retain: bool,
        expected: CorrectionStatus,
        updated: bool,
    }
    const FEEDBACK: &str = "Verify the source before answering";
    impl CompletionCheck for Review {
        fn check(&self, _: &str, corrections: u8) -> CompletionDecision {
            if corrections == 0 {
                return CompletionDecision::Retry(FEEDBACK.into());
            }
            assert!(self.updated);
            CompletionDecision::Accept
        }
        fn check_submission(&self, call: &ToolCall, corrections: u8) -> CompletionDecision {
            if call.id == "early" {
                assert_eq!(corrections, 0);
                return CompletionDecision::Retry(FEEDBACK.into());
            }
            assert_eq!(corrections, 1);
            if call.id == self.interrupt_at {
                self.inbox.try_submit(UPDATE).unwrap();
            }
            CompletionDecision::Accept
        }
        fn observe_steering(&mut self, _: &str) {
            self.updated = true;
        }
        fn retain_feedback_after_steering(&self, _: CorrectionStatus) -> bool {
            assert!(self.updated);
            assert_eq!(self.interrupt_at, "first");
            self.retain
        }
        fn has_correction_progress(&self) -> bool {
            false
        }
        fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
            if self.updated {
                assert_eq!(context.remaining_corrections, 0);
                assert_eq!(context.correction, Some(self.expected));
            }
            None
        }
    }
    for (submission, compact) in [(false, false), (true, false), (true, true)] {
        for (interrupt_at, retain) in [("first", true), ("first", false), ("second", true)] {
            let expected = match (interrupt_at, retain, submission) {
                ("first", true, true) => CorrectionStatus::Submission,
                ("first", true, false) => CorrectionStatus::Answer,
                _ => CorrectionStatus::AwaitingProgress,
            };
            let inbox = Arc::new(Steering::new(scope()).with_batch_interruption());
            let trigger = inbox.clone();
            let gate = CompletionGate::new(1, move |_| Review {
                inbox: trigger.clone(),
                interrupt_at,
                retain,
                expected,
                updated: false,
            });
            let first = if submission {
                call("early", "read", json!({}))
            } else {
                ModelResponse::try_new(ModelResponseData {
                    text: "outdated draft".into(),
                    ..Default::default()
                })
                .unwrap()
            };
            let mut batch = call("first", "read", json!({})).into_data();
            batch
                .calls
                .push(ToolCall::try_call("second", "read", json!({"id":2})).unwrap());
            let mut replies = vec![first, ModelResponse::try_new(batch).unwrap()];
            if compact {
                replies.push(done()); // Summary omits the previous submission error.
            }
            replies.push(done());
            let model = Recording {
                script: Script::new(replies),
                requests: Mutex::default(),
            };
            let tools = Tools::default();
            let budget = BudgetData {
                history_messages: if compact { 3 } else { 24 },
                ..Default::default()
            };
            let result = engine_with_budget(&model, &tools, &MemoryStore::default(), budget)
                .with_steering(&inbox)
                .with_completion_gate(&gate)
                .run(input(), CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.progress.compactions, u32::from(compact));
            assert_eq!(result.progress.model_turns, 3);
            assert_eq!(
                tools.calls.lock().unwrap().len(),
                usize::from(interrupt_at == "second")
            );
            let requests = model.requests.lock().unwrap();
            let messages = &requests.last().unwrap().messages;
            assert_eq!(observations(messages), 1);
            assert!(!messages.iter().any(|m| matches!(m.as_ref(), MessageData::Assistant { text, .. } if text == "outdated draft")));
            assert_eq!(
                messages.iter().any(
                    |m| matches!(m.as_ref(), MessageData::User { text } if text.contains(FEEDBACK))
                ),
                expected == CorrectionStatus::Answer
                    || (compact && expected == CorrectionStatus::Submission)
            );
        }
    }
}

#[tokio::test]
async fn steering_during_review_spends_only_corrections_for_current_work() {
    use std::sync::Arc;
    struct Review {
        inbox: Arc<Steering>,
        updated: bool,
    }
    impl CompletionCheck for Review {
        fn observe_steering(&mut self, _: &str) {
            self.updated = true;
        }
        fn check_submission(&self, _: &ToolCall, corrections: u8) -> CompletionDecision {
            self.check("", corrections)
        }
        fn check(&self, _: &str, corrections: u8) -> CompletionDecision {
            if !self.updated {
                self.inbox.try_submit(UPDATE).unwrap();
                CompletionDecision::Retry("Include every record".into())
            } else if corrections == 0 {
                CompletionDecision::Retry("Round the total".into())
            } else {
                CompletionDecision::Accept
            }
        }
    }
    for submission in [false, true] {
        let steering = Arc::new(Steering::new(scope()).with_batch_interruption());
        let inbox = steering.clone();
        let gate = CompletionGate::new(1, move |_| Review {
            inbox: inbox.clone(),
            updated: false,
        });
        let inject = Inject {
            steering: &steering,
            on: "unused",
            events: Mutex::default(),
        };
        let candidate = if submission {
            call("f", "read", json!({}))
        } else {
            done()
        };
        let model = Recording {
            script: Script::new(vec![candidate, done(), done()]),
            requests: Mutex::default(),
        };
        let tools = Tools::default();
        let result = configured_with_budget(
            &model,
            &tools,
            &MemoryStore::default(),
            &inject,
            BudgetData {
                model_turns: 3,
                no_progress: 2,
                ..Default::default()
            },
        )
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.progress.model_turns, 3);
        assert!(tools.calls.lock().unwrap().is_empty());
        let requests = model.requests.lock().unwrap();
        assert_eq!(observations(&requests[1].messages), 1);
        let has_instruction = |request: &ModelRequest, instruction: &str| {
            request.messages.iter().any(
                |m| matches!(m.as_ref(), MessageData::User { text } if text.contains(instruction)),
            )
        };
        assert!(!has_instruction(&requests[1], "Include every record"));
        assert!(has_instruction(&requests[2], "Round the total"));
        let events = inject.events.lock().unwrap();
        let expected = if submission {
            "tool_batch_superseded"
        } else {
            "model_response_superseded"
        };
        assert!(events.iter().any(|e| e == expected));
        assert_eq!(
            events.iter().filter(|e| *e == "completion_retry").count(),
            1
        );
    }
}

#[tokio::test]
async fn steering_during_review_cannot_override_a_rejection() {
    use std::sync::Arc;
    struct Review(Arc<Steering>, Option<&'static str>);
    impl CompletionCheck for Review {
        fn check_submission(&self, _: &ToolCall, corrections: u8) -> CompletionDecision {
            self.check("", corrections)
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            self.0.try_submit(UPDATE).unwrap();
            match self.1 {
                None => CompletionDecision::Reject,
                Some(text) => CompletionDecision::Retry(text.into()),
            }
        }
    }
    for (limit, feedback) in [(1, None), (1, Some(" ")), (0, Some("Cite the source"))] {
        for candidate in [done(), call("f", "read", json!({}))] {
            let steering = Arc::new(Steering::new(scope()).with_batch_interruption());
            let inbox = steering.clone();
            let gate = CompletionGate::new(limit, move |_| Review(inbox.clone(), feedback));
            let tools = Tools::default();
            let model = Script::new(vec![candidate]);
            let result = engine(&model, &tools, &MemoryStore::default())
                .with_steering(&steering)
                .with_completion_gate(&gate)
                .run(input(), CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(result.termination, Termination::NoProgress);
            assert_eq!(result.progress.model_turns, 1);
            assert!(steering.pending().is_some());
            assert!(tools.calls.lock().unwrap().is_empty());
        }
    }
}

#[tokio::test]
async fn a_superseded_acceptance_keeps_the_correction_without_its_stale_draft() {
    use std::sync::Arc;
    struct Review(Arc<Steering>, bool);
    impl CompletionCheck for Review {
        fn observe_steering(&mut self, _: &str) {
            self.1 = true;
        }
        fn check(&self, _: &str, corrections: u8) -> CompletionDecision {
            if corrections == 0 {
                return CompletionDecision::Retry("Cite the source".into());
            }
            if !self.1 {
                self.0.try_submit(UPDATE).unwrap();
            }
            CompletionDecision::Accept
        }
    }
    let steering = Arc::new(Steering::new(scope()));
    let inbox = steering.clone();
    let gate = CompletionGate::new(1, move |_| Review(inbox.clone(), false));
    let model = Recording {
        script: Script::new(vec![done(), done(), done()]),
        requests: Mutex::default(),
    };
    let result = engine(&model, &Tools::default(), &MemoryStore::default())
        .with_steering(&steering)
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 3);
    let requests = model.requests.lock().unwrap();
    let messages = &requests[2].messages;
    assert_eq!(observations(messages), 1);
    assert!(
        messages.iter().any(
            |m| matches!(m.as_ref(),MessageData::User{text} if text.contains("Cite the source"))
        )
    );
    assert!(
        !messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::Assistant { .. }))
    );
}

struct CancelPreflight(CancellationToken);
#[async_trait]
impl Toolbox for CancelPreflight {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Tools::default().catalog().await
    }
    fn check_call(&self, call: &ToolCall) -> Result<()> {
        if call.name == "update_task_state" {
            self.0.cancel();
        }
        Ok(())
    }
    fn cache_epoch(&self) -> Result<u64> {
        self.0.cancel();
        Ok(0)
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("cancelled before dispatch")
    }
}

#[tokio::test]
async fn cancellation_during_admission_prevents_approval_and_local_handoff() {
    for (name, args) in [("write", json!({"value":7})), ("local", json!({}))] {
        cancelled_preflight(name, args).await;
    }
}

#[tokio::test]
async fn cancellation_during_admission_prevents_task_changes() {
    cancelled_preflight(
        "update_task_state",
        json!({"goal":"check","steps":[{"description":"work","status":"pending"}]}),
    )
    .await;
}

async fn cancelled_preflight(name: &str, args: serde_json::Value) {
    let model = Script::new(vec![call("a", name, args)]);
    let tools = CancelPreflight(CancellationToken::new());
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .run(input(), tools.0.clone())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::Cancelled, "{name}");
    assert_eq!(result.progress.tool_calls, 0, "{name}");
    assert_eq!(result.progress.mutations, 0);
    assert!(result.pending.is_empty());
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(saved.task.is_none() && saved.pending.is_empty() && saved.verifications.is_empty());
    assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
        MessageData::Tool { call_id, result, .. } if call_id == "a"
            && result.is_error && result.text_content().starts_with("TOOL_NOT_STARTED"))));
}

#[tokio::test(start_paused = true)]
async fn saved_steering_can_expire_cached_reads_without_resetting_limits() {
    use std::sync::Arc;

    #[derive(Default)]
    struct Records(AtomicUsize);
    #[async_trait]
    impl Toolbox for Records {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
        }
        async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(ToolResult::text("old")),
                1 => Err(Error::Transient),
                2 if call.id == "second" => Ok(ToolResult::text("new")),
                _ => panic!("unexpected read: {}", call.id),
            }
        }
    }

    struct Review(Arc<Mutex<Vec<bool>>>);
    impl CompletionCheck for Review {
        fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
            self.0
                .lock()
                .unwrap()
                .push(context.is_uncached_read_candidate("read", &json!({})));
            None
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }

    for expire in [false, true] {
        let steering = Steering::new(scope());
        let steering = if expire {
            steering.with_read_cache_invalidation()
        } else {
            steering
        };
        let inject = Inject {
            steering: &steering,
            on: "tool_completed",
            events: Mutex::default(),
        };
        let candidates = Arc::new(Mutex::new(Vec::new()));
        let log = candidates.clone();
        let gate = CompletionGate::new(0, move |_| Review(log.clone()));
        let tools = Records::default();
        let store = MemoryStore::default();
        let model = Script::new(vec![
            call("first", "read", json!({})),
            call("second", "read", json!({})),
            call("third", "read", json!({})),
            call("fourth", "read", json!({})),
            call("blocked", "read", json!({})),
            done(),
        ]);
        let result = configured(&model, &tools, &store, &inject, 6)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(
            *candidates.lock().unwrap(),
            [true, expire, false, false, false, false]
        );
        assert_eq!(result.progress.cache_hits, if expire { 2 } else { 3 });
        assert_eq!(result.progress.retries, u32::from(expire));
        assert_eq!(tools.0.load(Ordering::SeqCst), if expire { 3 } else { 1 });
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert_eq!(observations(&saved.messages), 1);
        let expected = if expire { "new" } else { "old" };
        assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
            MessageData::Tool { call_id, result, .. } if call_id == "third"
                && result.text_content() == expected)));
        assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
            MessageData::Tool { call_id, result, .. } if call_id == "blocked"
                && result.text_content().starts_with("SAME_CALL_LIMIT"))));
    }
}

#[tokio::test]
async fn steering_during_cache_review_can_skip_the_unstarted_read() {
    use std::sync::Arc;
    struct Review(Arc<Steering>);
    impl CompletionCheck for Review {
        fn requires_fresh_read(&self, call: &ToolCall) -> bool {
            assert_eq!(call.id, "repeat");
            self.0.try_submit(UPDATE).unwrap();
            false
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }

    for interrupt in [false, true] {
        let inbox = Steering::new(scope());
        let inbox = Arc::new(if interrupt {
            inbox.with_batch_interruption()
        } else {
            inbox
        });
        let trigger = inbox.clone();
        let gate = CompletionGate::new(0, move |_| Review(trigger.clone()));
        let model = Script::new(vec![
            call("first", "read", json!({})),
            call("repeat", "read", json!({})),
            done(),
        ]);
        let tools = Tools::default();
        let store = MemoryStore::default();
        let result = engine(&model, &tools, &store)
            .with_steering(&inbox)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(*tools.calls.lock().unwrap(), ["read"]);
        assert_eq!(result.progress.cache_hits, if interrupt { 0 } else { 1 });
        assert_eq!(result.progress.tool_calls, if interrupt { 1 } else { 2 });
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert_eq!(observations(&saved.messages), 1);
        assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
            MessageData::Tool { call_id, result, .. } if call_id == "repeat"
                && result.is_error == interrupt
                && result.text_content().starts_with("TOOL_NOT_STARTED") == interrupt)));
    }
}

struct SlowDefinition(tokio::sync::Notify, std::time::Duration);
#[async_trait]
impl Toolbox for SlowDefinition {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Tools::default().catalog().await
    }
    async fn check_definition(&self, _: &ToolSpec) -> Result<()> {
        self.0.notify_one();
        tokio::time::sleep(self.1).await;
        Ok(())
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("no approval")
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_definition_check_can_be_interrupted_before_requesting_approval() {
    use tokio::time::{Duration, Instant};
    for (interrupt, cancel_run) in [(false, false), (true, false), (true, true), (false, true)] {
        let inbox = Steering::new(scope());
        let inbox = if interrupt {
            inbox.with_batch_interruption()
        } else {
            inbox
        };
        let cancel = CancellationToken::new();
        let tools = SlowDefinition(tokio::sync::Notify::new(), Duration::from_secs(20));
        let model = Recording {
            script: Script::new(vec![call("w", "write", json!({"value":7})), done()]),
            requests: Mutex::default(),
        };
        let store = MemoryStore::default();
        let engine = engine(&model, &tools, &store).with_steering(&inbox);
        let start = Instant::now();
        let (result, ()) = tokio::join!(engine.run(input(), cancel.clone()), async {
            tools.0.notified().await;
            inbox.try_submit(UPDATE).unwrap();
            if cancel_run {
                cancel.cancel();
            }
        });
        let result = result.unwrap();
        assert_eq!(result.progress.tool_calls, 0);
        assert!(result.verifications.is_empty());
        assert_eq!(start.elapsed().is_zero(), interrupt || cancel_run);
        if cancel_run {
            assert_eq!(result.termination, Termination::Cancelled);
            assert!(result.pending.is_empty());
            assert_eq!(inbox.pending().as_deref(), Some(UPDATE));
        } else if interrupt {
            assert_eq!(result.termination, Termination::FinalResponse);
            assert!(inbox.pending().is_none());
            let requests = model.requests.lock().unwrap();
            let history = &requests[1].messages;
            assert_eq!(observations(history), 1);
            assert!(history.iter().any(|m| matches!(m.as_ref(), MessageData::Tool { call_id, result, .. }
                if call_id == "w" && result.is_error && result.text_content().starts_with("TOOL_NOT_STARTED"))));
        } else {
            assert_eq!(result.termination, Termination::ApprovalPending);
            assert_eq!(inbox.pending().as_deref(), Some(UPDATE));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn preflight_deadline_stops_before_approval_and_settles_the_checkpoint() {
    let model = Script::new(vec![call("w", "write", json!({"value":7})), done()]);
    let tools = SlowDefinition(
        tokio::sync::Notify::new(),
        std::time::Duration::from_secs(1000),
    );
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_eq!(result.budget_exhausted_by.as_deref(), Some("wall_time"));
    assert_eq!(result.progress.tool_calls, 0);
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(saved.pending.is_empty());
    assert!(saved.verifications.is_empty());
}
