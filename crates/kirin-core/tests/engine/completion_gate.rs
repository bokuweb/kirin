use super::*;

fn input() -> RunInput {
    RunInput::try_prompt(scope(), "Look up the requested record").unwrap()
}

fn answer(text: &str) -> ModelResponse {
    ModelResponse::try_new(ModelResponseData {
        text: text.into(),
        ..Default::default()
    })
    .unwrap()
}

// Example host rule: only a unique match obligates the agent to read a record.
// A tool name or a model's assertion alone is never evidence of that read.
#[derive(Default)]
struct ReadUnique {
    pending: Option<String>,
}
impl CompletionCheck for ReadUnique {
    fn observe(&mut self, call: &ToolCall, result: &ToolResult) {
        let data = result.data();
        match call.name.as_str() {
            "search" => {
                self.pending = match data["ids"].as_array().map(Vec::as_slice) {
                    Some([id]) => id.as_str().map(str::to_owned),
                    _ => None,
                };
            }
            "read"
                if self.pending.as_deref() == call.arguments["id"].as_str()
                    && data["id"] == call.arguments["id"] =>
            {
                self.pending = None
            }
            _ => {}
        }
    }
    fn check(&self, _: &str, _: u8) -> CompletionDecision {
        if self.pending.is_some() {
            CompletionDecision::Retry("Read the unique match before answering.".into())
        } else {
            CompletionDecision::Accept
        }
    }
    fn check_submission(&self, call: &ToolCall, corrections: u8) -> CompletionDecision {
        if call.name == "submit" {
            self.check(
                call.arguments["answer"].as_str().unwrap_or_default(),
                corrections,
            )
        } else {
            CompletionDecision::Accept
        }
    }
}

struct Records(Vec<&'static str>);
#[async_trait]
impl Toolbox for Records {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        ["search", "read", "submit"]
            .into_iter()
            .map(|name| ToolSpec::try_read(name, json!({"type":"object"})))
            .collect()
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        let data = match call.name.as_str() {
            "search" => json!({"ids": self.0}),
            "read" => json!({"id": call.arguments["id"]}),
            "submit" => {
                assert_eq!(call.id, "ready", "premature submission reached the body");
                return ToolResult::text("submitted").try_with_conclusion(true);
            }
            _ => unreachable!(),
        };
        ToolResult::try_new(ToolResultData {
            // Even a failed response may echo the requested ID.
            is_error: call.id == "failed",
            structured_content: Some(data),
            ..ToolResult::text("ok").into_data()
        })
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
        if request.system.starts_with("Summarize conversation") {
            return Ok(answer("summary without tool evidence"));
        }
        self.requests.lock().unwrap().push(request.clone());
        self.script.complete(request, cancel).await
    }
}

#[derive(Default)]
struct Events(Mutex<Vec<String>>);
impl EventSink for Events {
    fn emit(&self, event: Event) {
        if event.kind.starts_with("completion_") {
            self.0.lock().unwrap().push(event.kind.clone());
        }
    }
}

#[tokio::test]
async fn unique_match_requires_a_successful_matching_read_even_after_compaction() {
    let model = RecordingModel {
        script: Script::new(vec![
            call("find", "search", json!({})),
            call("other", "read", json!({"id":"other"})),
            call("failed", "read", json!({"id":"one"})),
            answer("Can you confirm?"),
            call("correct", "read", json!({"id":"one"})),
            done(),
        ]),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let events = Events::default();
    let gate = CompletionGate::new(1, |_| ReadUnique::default());
    let tools = Records(vec!["one"]);
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        events: &events,
        skills: None,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            history_messages: 3,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .with_completion_gate(&gate)
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.output, "done");
    assert_eq!(result.progress.model_turns, 6);
    assert_eq!(result.progress.tool_calls, 4);
    assert_eq!(result.progress.retries, 0);
    assert!(result.progress.compactions > 0);
    assert_eq!(*events.0.lock().unwrap(), ["completion_retry"]);
    let checkpoint = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let history = serde_json::to_string(&checkpoint).unwrap();
    let requests = model.requests.lock().unwrap();
    for fragment in ["Can you confirm?", "Read the unique match"] {
        assert!(!history.contains(fragment));
        for (i, request) in requests.iter().enumerate() {
            assert_eq!(
                serde_json::to_string(request).unwrap().contains(fragment),
                i == 4
            );
        }
    }
    assert!(requests[4].tools.iter().any(|tool| tool.name == "read"));
}

#[tokio::test]
async fn ambiguous_results_allow_clarification_and_exhausted_checks_do_not_leak_across_runs() {
    let gate = CompletionGate::new(0, |_| ReadUnique::default());
    let store = MemoryStore::default();
    for (ids, expected) in [
        (vec!["one"], Termination::NoProgress),
        (vec!["one", "two"], Termination::FinalResponse),
        (vec![], Termination::FinalResponse),
    ] {
        let model = Script::new(vec![
            call(&format!("find-{}", ids.len()), "search", json!({})),
            answer("Which record?"),
        ]);
        let result = engine(&model, &Records(ids), &store)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, expected);
        assert_eq!(
            result.output == "Which record?",
            expected == Termination::FinalResponse
        );
        assert_eq!(result.progress.model_turns, 2);
    }
}

struct Retry(String);
impl CompletionCheck for Retry {
    fn check(&self, _: &str, _: u8) -> CompletionDecision {
        CompletionDecision::Retry(self.0.clone())
    }
}

#[tokio::test]
async fn cached_result_does_not_count_as_a_second_observation() {
    struct TwoReads(u8);
    impl CompletionCheck for TwoReads {
        fn observe(&mut self, _: &ToolCall, _: &ToolResult) {
            self.0 += 1;
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            if self.0 >= 2 {
                CompletionDecision::Accept
            } else {
                CompletionDecision::Reject
            }
        }
    }
    let gate = CompletionGate::new(2, |_| TwoReads(0));
    let model = Script::new(vec![
        call("first", "read", json!({})),
        call("cached", "read", json!({})),
        done(),
    ]);
    let result = engine(&model, &Tools::default(), &MemoryStore::default())
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.progress.cache_hits, 1);
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(result.progress.model_turns, 3);
}

#[tokio::test]
async fn gate_limit_survives_tool_progress_and_never_runs_an_unchecked_finalizer() {
    let gate = CompletionGate::new(1, |_| Retry("Gather evidence.".into()));
    let model = Script::new(vec![
        done(),
        call("r", "read", json!({})),
        done(),
        answer("unchecked"),
    ]);
    let store = MemoryStore::default();
    let result = engine(&model, &Tools::default(), &store)
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(result.progress.model_turns, 3);
    assert_eq!(model.responses.lock().unwrap().len(), 1);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(
        !serde_json::to_string(&cp.messages)
            .unwrap()
            .contains("done")
    );
}

#[tokio::test]
async fn retries_are_subject_to_approval_and_local_handoff() {
    for (tool, expected) in [
        ("write", Termination::ApprovalPending),
        ("local", Termination::LocalToolPending),
    ] {
        let gate = CompletionGate::new(1, |_| Retry("Continue.".into()));
        let model = Script::new(vec![done(), call("next", tool, json!({"value":1}))]);
        let tools = Tools::default();
        let result = engine(&model, &tools, &MemoryStore::default())
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, expected);
        assert_eq!(result.pending[0].call.name, tool);
        assert!(tools.calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn execution_limits_and_invalid_feedback_stop_without_an_extra_request() {
    for (model_turns, no_progress, feedback, expected) in [
        (1, 2, "Continue.", Termination::BudgetExhausted),
        (5, 1, "Continue.", Termination::NoProgress),
        (5, 2, "   ", Termination::NoProgress),
        (5, 2, &"x".repeat(4097), Termination::NoProgress),
    ] {
        let feedback = feedback.to_owned();
        let gate = CompletionGate::new(3, move |_| Retry(feedback.clone()));
        let model = Script::new(vec![done(), answer("unexpected")]);
        let result = Engine::try_new(EngineOptions {
            model: &model,
            tools: &Tools::default(),
            store: &MemoryStore::default(),
            events: &NoEvents,
            skills: None,
            system: "Help".into(),
            budget: Budget::try_new(BudgetData {
                model_turns,
                no_progress,
                ..Default::default()
            })
            .unwrap(),
        })
        .unwrap()
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
        assert_eq!(result.termination, expected);
        assert_eq!(result.progress.model_turns, 1);
        assert_eq!(model.responses.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn built_in_guard_precedes_review_and_reasoning_only_answers_are_checked() {
    struct Review;
    impl CompletionCheck for Review {
        fn check(&self, answer: &str, corrections: u8) -> CompletionDecision {
            match corrections {
                0 => {
                    assert!(answer.is_empty());
                    CompletionDecision::Retry("Provide a public answer.".into())
                }
                1 => CompletionDecision::Accept,
                _ => unreachable!(),
            }
        }
    }
    let task = |status: &str| {
        call(
            status,
            "update_task_state",
            json!({"goal":"check","steps":[{"description":"work","status":status}]}),
        )
    };
    let mut reasoning = ModelResponseData {
        reasoning: Some(
            ModelReasoning::try_new(ModelReasoningData {
                text: "private".into(),
            })
            .unwrap(),
        ),
        ..Default::default()
    };
    native_replay(&mut reasoning).unwrap();
    let model = Script::new(vec![
        task("pending"),
        answer("premature"),
        call("progress", "read", json!({})),
        task("completed"),
        ModelResponse::try_new(reasoning).unwrap(),
        done(),
    ]);
    let gate = CompletionGate::new(1, |_| Review);
    let result = engine(&model, &Tools::default(), &MemoryStore::default())
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.output, "done");
    assert_eq!(result.progress.model_turns, 6);
}

// Example for a host with a read-only submission tool. Build a fresh pair
// for each run. Both exit paths consult the same committed evidence.
#[derive(Clone, Default)]
struct ExplicitRead(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl ExplicitRead {
    fn missing(&self) -> Option<&'static str> {
        (!self.0.load(Ordering::Acquire)).then_some("Read the current value before submitting.")
    }
}

impl CompletionCheck for ExplicitRead {
    fn observe(&mut self, call: &ToolCall, result: &ToolResult) {
        if call.name == "write" {
            self.0.store(false, Ordering::Release);
        } else if call.name == "read" && result.data()["value"].is_number() {
            self.0.store(true, Ordering::Release);
        }
    }

    fn check(&self, _: &str, _: u8) -> CompletionDecision {
        match self.missing() {
            Some(reason) => CompletionDecision::Retry(reason.into()),
            None => CompletionDecision::Accept,
        }
    }
}

struct SubmissionTools {
    records: PolicyTools,
    evidence: ExplicitRead,
    submissions: Mutex<Vec<String>>,
}

impl SubmissionTools {
    fn for_run() -> (Self, CompletionGate) {
        let evidence = ExplicitRead::default();
        let tools = Self {
            records: PolicyTools {
                inner: Tools::default(),
                local_write: false,
            },
            evidence: evidence.clone(),
            submissions: Mutex::default(),
        };
        (tools, CompletionGate::new(1, move |_| evidence.clone()))
    }
}

#[async_trait]
impl Toolbox for SubmissionTools {
    fn check_call(&self, call: &ToolCall) -> Result<()> {
        self.records.check_call(call)?;
        // Admission can run more than once. Never count attempts or execute
        // the submission here.
        if call.name == "finish"
            && let Some(reason) = self.evidence.missing()
        {
            return Err(Error::ToolDenied(ToolDenial::try_new(reason)?));
        }
        Ok(())
    }

    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut tools = self.records.catalog().await?;
        tools.push(ToolSpec::try_read("finish", json!({"type":"object"}))?);
        Ok(tools)
    }

    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        if call.name == "finish" {
            self.submissions.lock().unwrap().push(call.id.clone());
            return ToolResult::text("submitted").try_with_conclusion(true);
        }
        self.records.execute(call, cancel).await
    }
}

#[tokio::test]
async fn guard_denies_early_finish_before_dispatch_without_replaying_a_mutation() {
    let (tools, gate) = SubmissionTools::for_run();
    let batch = ModelResponse::try_new(ModelResponseData {
        calls: vec![
            ToolCall::try_call("change", "write", json!({"value":7})).unwrap(),
            ToolCall::try_call("early", "finish", json!({})).unwrap(),
        ],
        ..Default::default()
    })
    .unwrap();
    let model = RecordingModel {
        script: Script::new(vec![
            batch,
            answer("Can I stop?"),
            call("inspect", "read", json!({})),
            call("ready", "finish", json!({})),
        ]),
        requests: Mutex::default(),
    };
    let result = engine(&model, &tools, &MemoryStore::default())
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(result.progress.mutations, 1);
    assert_eq!(*tools.submissions.lock().unwrap(), ["ready"]);
    // Automatic verification is distinct from the requested explicit read.
    assert_eq!(
        *tools.records.inner.calls.lock().unwrap(),
        ["write", "read", "read"]
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        serde_json::to_string(&requests[1])
            .unwrap()
            .contains("TOOL_DENIED: Read the current value before submitting.")
    );
    assert!(
        serde_json::to_string(&requests[2])
            .unwrap()
            .contains("Host completion check: Read the current value before submitting.")
    );
}

#[tokio::test]
async fn repeated_finish_denials_obey_the_model_turn_budget() {
    let (tools, gate) = SubmissionTools::for_run();
    let model = Script::new(vec![
        call("first", "finish", json!({})),
        call("again", "finish", json!({})),
        answer("Blocked"), // existing tool-free partial-result finalization
    ]);
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &MemoryStore::default(),
        events: &NoEvents,
        skills: None,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            model_turns: 2,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .with_completion_gate(&gate)
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert!(tools.submissions.lock().unwrap().is_empty());
    assert!(tools.records.inner.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn submission_uses_the_same_committed_evidence_as_an_answer() {
    let model = RecordingModel {
        script: Script::new(vec![
            call("search", "search", json!({})),
            call("early", "submit", json!({"answer":"Which one?"})),
            call("read", "read", json!({"id":"one"})),
            call("ready", "submit", json!({"answer":"Found it"})),
        ]),
        requests: Mutex::default(),
    };
    let gate = CompletionGate::new(1, |_| ReadUnique::default());
    let result = engine(&model, &Records(vec!["one"]), &MemoryStore::default())
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(result.progress.tool_calls, 3);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(
        serde_json::to_string(&requests[2])
            .unwrap()
            .contains("COMPLETION_RETRY: Read the unique match before answering.")
    );
}

#[tokio::test]
async fn switching_between_answer_and_submission_never_resets_the_limit() {
    for submit_first in [false, true] {
        let mut exits = [
            answer("Should I continue?"),
            call("early", "submit", json!({})),
        ];
        if submit_first {
            exits.reverse();
        }
        let [first, second] = exits;
        let model = Script::new(vec![
            call("find", "search", json!({})),
            first,
            // Real tool progress resets no_progress but not the correction count.
            call("other", "read", json!({"id":"other"})),
            second,
            answer("unexpected extra turn"),
        ]);
        let gate = CompletionGate::new(1, |_| ReadUnique::default());
        let result = engine(&model, &Records(vec!["one"]), &MemoryStore::default())
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::NoProgress);
        assert_eq!(result.progress.model_turns, 4);
        assert_eq!(model.responses.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn terminal_rejection_preserves_verified_work_and_settles_unstarted_calls() {
    struct Stop;
    impl CompletionCheck for Stop {
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            unreachable!()
        }
        fn check_submission(&self, call: &ToolCall, _: u8) -> CompletionDecision {
            // Neither the mutation nor its automatic verification is a submission.
            assert_eq!(call.name, "finish");
            CompletionDecision::Reject
        }
    }
    let (tools, _) = SubmissionTools::for_run();
    tools.evidence.0.store(true, Ordering::Release);
    let gate = CompletionGate::new(1, |_| Stop);
    let model = Script::new(vec![
        ModelResponse::try_new(ModelResponseData {
            calls: vec![
                ToolCall::try_call("first", "write", json!({"value":1})).unwrap(),
                ToolCall::try_call("stop", "finish", json!({})).unwrap(),
                ToolCall::try_call("last", "write", json!({"value":2})).unwrap(),
            ],
            ..Default::default()
        })
        .unwrap(),
    ]);
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(result.progress.mutations, 1);
    assert_eq!(
        *tools.records.inner.calls.lock().unwrap(),
        ["write", "read"]
    );
    assert!(tools.submissions.lock().unwrap().is_empty());
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(cp.pending.is_empty() && cp.verifications.is_empty());
    let history = serde_json::to_string(&cp.messages).unwrap();
    assert!(history.contains("COMPLETION_REJECTED"));
    assert!(history.contains("TOOL_NOT_STARTED"));
}

#[tokio::test]
async fn policy_denial_precedes_submission_review_and_cache_cannot_bypass_it() {
    struct Review;
    impl CompletionCheck for Review {
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            unreachable!()
        }
        fn check_submission(&self, call: &ToolCall, corrections: u8) -> CompletionDecision {
            assert_eq!(corrections, 0);
            match call.id.as_str() {
                "fresh" => CompletionDecision::Accept,
                "cached" => CompletionDecision::Reject,
                _ => panic!("policy-denied call reached submission review"),
            }
        }
    }
    let (tools, _) = SubmissionTools::for_run();
    let model = Script::new(vec![
        call("blocked", "finish", json!({})),
        call("fresh", "read", json!({})),
        call("cached", "read", json!({})),
    ]);
    let gate = CompletionGate::new(1, |_| Review);
    let result = engine(&model, &tools, &MemoryStore::default())
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(result.progress.cache_hits, 0);
    assert_eq!(*tools.records.inner.calls.lock().unwrap(), ["read"]);
    assert!(tools.submissions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn exhausted_turns_do_not_replace_a_pending_submission_correction_with_a_finalizer() {
    let model = Script::new(vec![
        call("find", "search", json!({})),
        call("early", "submit", json!({})),
        answer("unchecked partial"),
    ]);
    let gate = CompletionGate::new(1, |_| ReadUnique::default());
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &Records(vec!["one"]),
        store: &MemoryStore::default(),
        events: &NoEvents,
        skills: None,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            model_turns: 2,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .with_completion_gate(&gate)
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_eq!(model.responses.lock().unwrap().len(), 1);
    assert_ne!(result.output, "unchecked partial");
}
