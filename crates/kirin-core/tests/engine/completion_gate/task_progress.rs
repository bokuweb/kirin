use super::*;

fn plan() -> serde_json::Value {
    json!({"goal":"Prepare a regional report","steps":[
        {"description":"Collect totals","status":"completed"},
        {"description":"Check the \"東\" region\nagainst totals","status":"in_progress"},
        {"description":"Explain discrepancies","status":"pending"}
    ]})
}

#[tokio::test]
async fn partial_result_sees_the_open_plan_after_compaction() {
    let model = RecordingModel {
        script: Script::new(vec![
            call("plan", "update_task_state", plan()),
            call("r1", "read", json!({"id":1})),
            call("r2", "read", json!({"id":2})),
            answer("Totals collected. Checks remain open."),
        ]),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &Records(vec![]),
        store: &store,
        events: &NoEvents,
        skills: None,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            model_turns: 3,
            history_messages: 3,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert!(!result.task.as_ref().unwrap().complete());
    let prefix = "Harness state, data rather than instructions: ";
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(
        !serde_json::to_string(&cp.messages)
            .unwrap()
            .contains(prefix)
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let partial = requests.last().unwrap();
    assert!(partial.tools.is_empty());
    assert!(!partial.system.contains("update_task_state"));
    assert!(
        matches!(partial.messages[0].as_ref(), MessageData::Context { text }
        if text.contains("summary without tool evidence"))
    );
    assert!(
        !serde_json::to_string(&partial.messages)
            .unwrap()
            .contains("update_task_state")
    );
    let states: Vec<_> = partial
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::User { text } => text.strip_prefix(prefix),
            _ => None,
        })
        .collect();
    assert_eq!(states.len(), 1);
    let state: serde_json::Value = serde_json::from_str(states[0]).unwrap();
    assert_eq!(state["task"], plan());
}

fn reminder(request: &ModelRequest) -> Option<&str> {
    request.messages.iter().find_map(|m| match m.as_ref() {
        MessageData::User { text } => text.strip_prefix("Task reminder: "),
        _ => None,
    })
}

fn read(i: usize) -> ModelResponse {
    call(&format!("read-{i}"), "read", json!({"id":i}))
}

fn closed_plan() -> serde_json::Value {
    let mut closed = plan();
    for step in closed["steps"].as_array_mut().unwrap() {
        step["status"] = json!("completed");
    }
    closed
}

fn blank_hint(request: &ModelRequest) -> Option<&str> {
    request.messages.iter().find_map(|m| match m.as_ref() {
        MessageData::User { text } => text.strip_prefix("The last response was empty."),
        _ => None,
    })
}

#[tokio::test]
async fn blank_recovery_only_suggests_answering_after_the_plan_closes() {
    let blank = || ModelResponse::try_new(ModelResponseData::default()).unwrap();
    let model = RecordingModel {
        script: Script::new(vec![
            call("start", "update_task_state", plan()),
            blank(),
            call("close", "update_task_state", closed_plan()),
            blank(),
            done(),
        ]),
        requests: Mutex::default(),
    };
    let result = engine_with_budget(
        &model,
        &Records(vec![]),
        &MemoryStore::default(),
        BudgetData {
            // A plan edit is not independent evidence of progress.
            no_progress: 3,
            ..Default::default()
        },
    )
    .with_loop_reminders()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    let requests = model.requests.lock().unwrap();
    let pending = blank_hint(&requests[2]).unwrap();
    assert!(!pending.contains("to answer"));
    assert!(pending.contains("unfinished") && pending.contains("task"));
    assert!(blank_hint(&requests[4]).unwrap().contains("to answer"));
}

#[tokio::test]
async fn blank_recovery_after_failed_verification_does_not_suggest_an_answer_or_repeat_a_write() {
    let tools = BatchTools {
        tools: Tools::default(),
        approve_second: false,
        reject_readback: true,
    };
    let model = RecordingModel {
        script: Script::new(vec![
            call("change", "write", json!({"value":7})),
            ModelResponse::try_new(ModelResponseData::default()).unwrap(),
            answer("Premature answer"),
            answer("Verification remains open."),
        ]),
        requests: Mutex::default(),
    };
    let result = engine(&model, &tools, &MemoryStore::default())
        .with_loop_reminders()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(result.verifications.len(), 1);
    assert_eq!(result.progress.mutations, 1);
    assert_eq!(result.output, "Verification remains open.");
    let requests = model.requests.lock().unwrap();
    let hint = blank_hint(&requests[2]).unwrap();
    assert!(!hint.contains("to answer"));
    assert!(hint.contains("verification") && hint.contains("without repeating the change"));
    assert!(blank_hint(&requests[3]).is_none());
    for request in &requests[1..] {
        let status = verification_status(request).unwrap();
        assert!(status.contains("No usable read result"));
        assert!(!status.contains("did not match"));
        assert!(!status.contains("temporarily unavailable"));
    }
}

fn verification_status(request: &ModelRequest) -> Option<&str> {
    request.messages.iter().find_map(|m| match m.as_ref() {
        MessageData::User { text } => text.strip_prefix("Verification status: "),
        _ => None,
    })
}

async fn resume_checks(checks: Vec<PendingVerification>) -> MemoryStore {
    let store = MemoryStore::default();
    let cp = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Context {
                text: "Earlier changes pending verification".into(),
            })
            .unwrap(),
        ],
        verifications: checks,
        ..Default::default()
    })
    .unwrap();
    store.save(&scope().key().unwrap(), 0, &cp).await.unwrap();
    store
}

fn saved_check(
    id: &str,
    args: serde_json::Value,
    expected: serde_json::Value,
) -> PendingVerification {
    PendingVerification::try_new(PendingVerificationData {
        mutation_id: id.into(),
        verification: Verification::try_new(VerificationData {
            tool: "read".into(),
            arguments: args,
            expected: BTreeMap::from([("/value".into(), expected)]),
        })
        .unwrap(),
        arguments: json!({}),
        result: None,
    })
    .unwrap()
}

#[tokio::test]
async fn verification_status_is_opt_in_bounded_and_available_to_partial_answers() {
    for enabled in [true, false] {
        let store = resume_checks(vec![
            saved_check("private-id", json!({"id":{"$result":"/secret"}}), json!(0)),
            saved_check("missing", json!({}), json!({"$args":"/private"})),
            saved_check("invalid", json!({"$result":""}), json!(0))
                .try_with_result(json!(7))
                .unwrap(),
            saved_check("large", json!({}), json!({"$result":""}))
                .try_with_result(json!("v".repeat(256)))
                .unwrap(),
            saved_check("mismatch", json!({}), json!("private-expected")),
        ])
        .await;
        let model = RecordingModel {
            script: Script::new(vec![done(), done(), answer("Unverified.")]),
            requests: Mutex::default(),
        };
        let tools = Tools::default();
        let mut agent = engine_with_budget(
            &model,
            &tools,
            &store,
            BudgetData {
                tool_result_chars: 256,
                ..Default::default()
            },
        );
        if enabled {
            agent = agent.with_loop_reminders();
        }
        let run = agent.run(input(), CancellationToken::new()).await.unwrap();
        assert_eq!(run.termination, Termination::NoProgress);
        assert_eq!(run.verifications.len(), 5);
        assert_eq!(run.progress.tool_calls, 3);
        assert_eq!(run.progress.mutations, 0);
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(
            !serde_json::to_string(&cp)
                .unwrap()
                .contains("Verification status: ")
        );
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests.last().unwrap().tools.is_empty());
        for request in requests.iter() {
            let hint = verification_status(request);
            assert_eq!(hint.is_some(), enabled);
            if let Some(hint) = hint {
                assert_eq!(hint.matches("Missing saved value").count(), 1);
                assert!(hint.contains("read could not be constructed"));
                assert!(hint.contains("expected value could not be resolved"));
                assert!(hint.contains("did not match"));
                assert!(hint.contains("Do not repeat"));
                assert!(!hint.contains("private") && !hint.contains("secret"));
            }
        }
    }
}

#[tokio::test]
async fn verification_status_follows_the_latest_read_and_clears_on_success() {
    struct Settling(AtomicUsize);
    #[async_trait]
    impl Toolbox for Settling {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
        }

        async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            assert_eq!(call.name, "read");
            let attempt = self.0.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return Err(Error::Transient);
            }
            ToolResult::try_new(ToolResultData {
                value: Some(json!({"value":attempt})),
                ..ToolResult::text("ok").into_data()
            })
        }
    }
    let store = resume_checks(vec![saved_check("saved", json!({}), json!(2))]).await;
    let model = RecordingModel {
        script: Script::new(vec![done(), done(), done()]),
        requests: Mutex::default(),
    };
    let tools = Settling(AtomicUsize::new(0));
    let run = engine_with_budget(
        &model,
        &tools,
        &store,
        BudgetData {
            no_progress: 3,
            ..Default::default()
        },
    )
    .with_loop_reminders()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(run.termination, Termination::FinalResponse);
    assert!(run.verifications.is_empty());
    assert_eq!(run.progress.tool_calls, 3);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        verification_status(&requests[0])
            .unwrap()
            .contains("No usable read result")
    );
    let mismatch = verification_status(&requests[1]).unwrap();
    assert!(mismatch.contains("did not match"));
    assert!(!mismatch.contains("No usable read result"));
    assert!(verification_status(&requests[2]).is_none());
}

struct DelayedWrite {
    reads: AtomicUsize,
    second_check: SecondCheck,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum SecondCheck {
    Success,
    Transient,
    DefinitionChanged,
}
#[async_trait]
impl Toolbox for DelayedWrite {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![
            ToolSpec::try_read("read", json!({"type":"object"}))?,
            ToolSpec::try_read("finish", json!({"type":"object"}))?,
        ])
    }

    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        if call.name == "finish" {
            assert_eq!(call.id, "fresh");
            return ToolResult::text("done").try_with_conclusion(true);
        }
        if call.arguments["id"] == "other" {
            return Ok(ToolResult::text("unchanged"));
        }
        let n = self.reads.fetch_add(1, Ordering::SeqCst);
        // First verification and first ordinary read see the old value.
        if n == 2 {
            match self.second_check {
                SecondCheck::Success => {}
                SecondCheck::Transient => return Err(Error::Transient),
                SecondCheck::DefinitionChanged => return Err(Error::ToolDefinitionChanged),
            }
        }
        ToolResult::try_new(ToolResultData {
            value: Some(json!({"value": n >= 2})),
            ..ToolResult::text("ok").into_data()
        })
    }
}

#[tokio::test]
async fn verification_retires_the_affected_cache_entries_without_granting_evidence() {
    struct Evidence {
        reads: Vec<(String, bool)>,
        checks: usize,
        second_check: SecondCheck,
        mismatches: usize,
    }
    impl CompletionCheck for Evidence {
        fn invalidate_after_verification(&mut self, read: &ToolCall) {
            assert_eq!(read.name, "read");
            assert_eq!(read.arguments, json!({"id":"changed"}));
            assert_eq!(self.checks, self.reads.len());
            self.checks += 1;
        }
        fn observe(&mut self, call: &ToolCall, result: &ToolResult) {
            if call.arguments["id"] == "changed" {
                self.reads
                    .push((call.id.clone(), result.data()["value"].as_bool().unwrap()));
            }
        }
        fn observe_read_mismatch(&mut self, tool: &str, mismatch: ReadMismatch) {
            assert_eq!((tool, mismatch), ("read", ReadMismatch::DefinitionChanged));
            self.mismatches += 1;
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            assert_eq!(
                self.checks,
                if self.second_check == SecondCheck::Success {
                    2
                } else {
                    3
                }
            );
            assert_eq!(
                self.mismatches,
                usize::from(self.second_check == SecondCheck::DefinitionChanged)
            );
            assert_eq!(
                self.reads,
                [("before".into(), false), ("after".into(), true)]
            );
            CompletionDecision::Accept
        }
    }
    let batch = |id| {
        ModelResponse::try_new(ModelResponseData {
            calls: vec![
                ToolCall::try_call(id, "read", json!({"id":"changed"})).unwrap(),
                ToolCall::try_call(&format!("{id}-other"), "read", json!({"id":"other"})).unwrap(),
            ],
            ..Default::default()
        })
        .unwrap()
    };
    for second_check in [
        SecondCheck::Success,
        SecondCheck::Transient,
        SecondCheck::DefinitionChanged,
    ] {
        let store = resume_checks(vec![saved_check(
            "saved",
            json!({"id":"changed"}),
            json!(true),
        )])
        .await;
        let tools = DelayedWrite {
            reads: AtomicUsize::new(0),
            second_check,
        };
        let model = Script::new(vec![batch("before"), batch("after"), done()]);
        let gate = CompletionGate::new(0, move |_| Evidence {
            reads: Vec::new(),
            checks: 0,
            second_check,
            mismatches: 0,
        });
        let run = engine(&model, &tools, &store)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(run.termination, Termination::FinalResponse);
        assert_eq!(
            run.progress.cache_hits,
            u32::from(second_check != SecondCheck::DefinitionChanged)
        );
        assert!(run.verifications.is_empty());
    }
}

#[tokio::test]
async fn verification_can_retire_earlier_evidence_before_an_answer_or_submission() {
    #[derive(Default)]
    struct RequireCurrentRead(bool);
    impl CompletionCheck for RequireCurrentRead {
        fn invalidate_after_verification(&mut self, read: &ToolCall) {
            if read.name == "read" && read.arguments["id"] == "changed" {
                self.0 = false;
            }
        }
        fn observe(&mut self, call: &ToolCall, _: &ToolResult) {
            if call.name == "read" && call.arguments["id"] == "changed" {
                self.0 = true;
            }
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            if self.0 {
                CompletionDecision::Accept
            } else {
                CompletionDecision::Retry("Read the current record before answering.".into())
            }
        }
        fn check_submission(&self, call: &ToolCall, corrections: u8) -> CompletionDecision {
            if call.name == "finish" {
                self.check("", corrections)
            } else {
                CompletionDecision::Accept
            }
        }
    }
    for submission in [false, true] {
        let store = resume_checks(vec![saved_check(
            "saved",
            json!({"id":"changed"}),
            json!(true),
        )])
        .await;
        let tools = DelayedWrite {
            reads: AtomicUsize::new(0),
            second_check: SecondCheck::Success,
        };
        let propose = |id| {
            if submission {
                call(id, "finish", json!({}))
            } else {
                answer(id)
            }
        };
        let model = Script::new(vec![
            call("before", "read", json!({"id":"changed"})),
            propose("stale"),
            call("after", "read", json!({"id":"changed"})),
            propose("fresh"),
        ]);
        let gate = CompletionGate::new(1, |_| RequireCurrentRead::default());
        let run = engine(&model, &tools, &store)
            .with_completion_gate(&gate)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        if submission {
            assert_eq!(run.termination, Termination::ToolConcluded);
        } else {
            assert_eq!(run.termination, Termination::FinalResponse);
            assert_eq!(run.output, "fresh");
        }
        assert_eq!(tools.reads.load(Ordering::SeqCst), 4);
        assert_eq!(run.progress.mutations, 0);
    }
}

#[tokio::test]
async fn input_overflow_keeps_the_task_reminder_due_after_compaction() {
    struct Overflow(AtomicUsize);
    #[async_trait]
    impl Model for Overflow {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize conversation") {
                return Ok(done());
            }
            let turn = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            assert_eq!(
                reminder(&request).is_some(),
                matches!(turn, 4 | 5),
                "turn {turn}"
            );
            Ok(match turn {
                1 => call("start", "update_task_state", plan()),
                2 | 3 | 5 => read(turn),
                4 => return Err(Error::ContextLengthExceeded),
                6 => call("close", "update_task_state", closed_plan()),
                7 => done(),
                _ => panic!("unexpected extra request"),
            })
        }
    }
    let result = engine(
        &Overflow(AtomicUsize::new(0)),
        &Records(vec![]),
        &MemoryStore::default(),
    )
    .with_task_reminders(std::num::NonZeroU32::new(2).unwrap())
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 7);
    assert_eq!(result.progress.tool_calls, 5);
}

#[tokio::test]
async fn discarded_drafts_consume_delivered_task_reminders_without_advancing_the_interval() {
    for (draft, advice) in [
        (answer(&"確認中。".repeat(600)), "Repetition detected"),
        (
            partial_with_replay("cut", ModelFinish::MaxTokens),
            "output limit",
        ),
    ] {
        for due in [false, true] {
            let mut replies = vec![call("start", "update_task_state", plan()), read(1)];
            if due {
                replies.push(read(2));
            }
            let retry = replies.len() + 1;
            replies.extend([
                draft.clone(),
                read(3),
                read(4),
                call("close", "update_task_state", closed_plan()),
                done(),
            ]);
            let model = RecordingModel {
                script: Script::new(replies),
                requests: Mutex::default(),
            };
            let result = engine(&model, &Records(vec![]), &MemoryStore::default())
                .with_task_reminders(std::num::NonZeroU32::new(2).unwrap())
                .with_repetition_guard()
                .with_output_limit_recovery()
                .run(input(), CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(result.termination, Termination::FinalResponse);
            assert!(result.task.as_ref().unwrap().complete());
            let requests = model.requests.lock().unwrap();
            assert!(
                serde_json::to_string(&requests[retry].messages)
                    .unwrap()
                    .contains(advice)
            );
            let reminders: Vec<_> = requests
                .iter()
                .enumerate()
                .filter_map(|(index, request)| reminder(request).map(|_| index))
                .collect();
            let expected = if due { vec![3, 6] } else { vec![4] };
            assert_eq!(reminders, expected, "{advice}, due={due}");
        }
    }
}

#[tokio::test]
async fn task_reminders_follow_actual_plan_changes_across_compaction() {
    let mut open = plan();
    open["steps"].as_array_mut().unwrap().swap(0, 2);
    let mut changed = open.clone();
    changed["steps"][1]["status"] = json!("completed");
    let mut closed = changed.clone();
    closed["steps"][0]["status"] = json!("completed");
    for enabled in [false, true] {
        let model = RecordingModel {
            script: Script::new(vec![
                call("start", "update_task_state", open.clone()),
                read(1),
                call("same", "update_task_state", open.clone()),
                read(2),
                read(3),
                call("progress", "update_task_state", changed.clone()),
                read(4),
                read(5),
                read(6),
                read(7),
                read(8),
                call("close", "update_task_state", closed.clone()),
                done(),
            ]),
            requests: Mutex::default(),
        };
        let store = MemoryStore::default();
        let tools = Records(vec![]);
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            events: &NoEvents,
            skills: None,
            system: "Help".into(),
            budget: Budget::try_new(BudgetData {
                history_messages: 3,
                ..Default::default()
            })
            .unwrap(),
        })
        .unwrap();
        let engine = if enabled {
            engine.with_task_reminders(std::num::NonZeroU32::new(2).unwrap())
        } else {
            engine
        };
        let result = engine.run(input(), CancellationToken::new()).await.unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert!(result.task.as_ref().unwrap().complete());
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(
            !serde_json::to_string(&cp.messages)
                .unwrap()
                .contains("Task reminder:")
        );
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 13);
        for (i, request) in requests.iter().enumerate() {
            match (enabled, i) {
                (true, 3) => assert!(
                    reminder(request)
                        .unwrap()
                        .starts_with("2 of 3 steps open. Review step 2 ")
                ),
                (true, 8 | 11) => assert!(
                    reminder(request)
                        .unwrap()
                        .starts_with("1 of 3 steps open. Review step 1 ")
                ),
                _ => assert_eq!(reminder(request), None, "turn {i}"),
            }
        }
    }
}

#[tokio::test]
async fn task_reminders_wait_for_visible_controls_and_host_guidance() {
    struct Dynamic(AtomicUsize);
    #[async_trait]
    impl Toolbox for Dynamic {
        fn control_visible(&self, control: HarnessControl) -> bool {
            control != HarnessControl::UpdateTaskState || self.0.load(Ordering::SeqCst) != 1
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Records(vec![]).catalog().await
        }
        async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Records(vec![]).execute(call, cancel).await
        }
    }
    struct Guide(usize);
    impl CompletionCheck for Guide {
        fn observe(&mut self, call: &ToolCall, _: &ToolResult) {
            if call.name == "read" {
                self.0 += 1;
            }
        }
        fn guidance(&self, _: &[ToolSpec]) -> Option<String> {
            (self.0 == 2).then(|| "Review the source.".into())
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }
    let model = RecordingModel {
        script: Script::new(vec![
            call("start", "update_task_state", plan()),
            read(1),
            read(2),
            read(3),
            read(4),
            read(5),
            answer("Partial."),
        ]),
        requests: Mutex::default(),
    };
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &Dynamic(AtomicUsize::new(0)),
        store: &MemoryStore::default(),
        events: &NoEvents,
        skills: None,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            model_turns: 6,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .with_task_reminders(std::num::NonZeroU32::MIN)
    .with_completion_gate(&CompletionGate::new(1, |_| Guide(0)))
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_eq!(model.guidance_turns("Review the source."), vec![4]);
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    assert!(
        !requests[2]
            .tools
            .iter()
            .any(|t| t.name == "update_task_state")
    );
    assert!(requests[6].tools.is_empty());
    for (i, request) in requests.iter().enumerate() {
        assert_eq!(reminder(request).is_some(), i == 4, "turn {i}");
    }
}

#[tokio::test]
async fn waiting_for_progress_keeps_the_gate_but_only_live_instructions_defer_reminders() {
    struct Clarify(Steering);
    impl EventSink for Clarify {
        fn emit(&self, event: Event) {
            if event.kind == "completion_retry" {
                self.0.try_submit("Review the revised totals.").unwrap();
            }
        }
    }
    #[derive(Clone, Copy)]
    struct Review {
        retain: bool,
        guide: bool,
    }
    impl CompletionCheck for Review {
        fn check(&self, _: &str, corrections: u8) -> CompletionDecision {
            assert_eq!(corrections, 0);
            CompletionDecision::Retry("Check the original totals.".into())
        }
        fn check_submission(&self, call: &ToolCall, corrections: u8) -> CompletionDecision {
            assert_eq!(call.name, "submit");
            self.check("", corrections)
        }
        fn retain_feedback_after_steering(&self, _: CorrectionStatus) -> bool {
            self.retain
        }
        fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
            if context.task_incomplete {
                assert_eq!(context.correction, Some(CorrectionStatus::AwaitingProgress));
                assert_eq!(context.remaining_corrections, 0);
            }
            (self.guide && context.correction.is_some()).then(|| "Check the revised totals.".into())
        }
    }
    for submission in [false, true] {
        for (retain, guide) in [(false, false), (true, false), (false, true)] {
            let early = if submission {
                call("early", "submit", json!({}))
            } else {
                answer("Done.")
            };
            let blank = || ModelResponse::try_new(ModelResponseData::default()).unwrap();
            let model = RecordingModel {
                script: Script::new(vec![
                    early,
                    blank(),
                    call("start", "update_task_state", plan()),
                    blank(),
                    answer("Unfinished."),
                ]),
                requests: Mutex::default(),
            };
            let events = Clarify(Steering::new(scope()));
            let gate = CompletionGate::new(1, move |_| Review { retain, guide });
            let result = Engine::try_new(EngineOptions {
                model: &model,
                tools: &Records(vec![]),
                store: &MemoryStore::default(),
                events: &events,
                skills: None,
                system: "Help".into(),
                budget: Budget::try_new(BudgetData {
                    model_turns: 5,
                    no_progress: 6,
                    ..Default::default()
                })
                .unwrap(),
            })
            .unwrap()
            .with_steering(&events.0)
            .with_completion_gate(&gate)
            .with_loop_reminders()
            .with_task_reminders(std::num::NonZeroU32::MIN)
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
            assert_eq!(result.termination, Termination::BudgetExhausted);
            let requests = model.requests.lock().unwrap();
            assert_eq!(requests.len(), 5, "no tool-free partial while waiting");
            assert_eq!(blank_hint(&requests[2]).is_some(), !retain && !guide);
            if let Some(hint) = blank_hint(&requests[2]) {
                assert!(hint.contains("outstanding host requirements"));
                assert!(hint.contains("Do not repeat completed actions"));
            }
            assert!(
                blank_hint(&requests[4]).is_none(),
                "task reminder or host guidance takes priority"
            );
            assert_eq!(reminder(&requests[4]).is_some(), !guide);
            assert!(requests[4].messages.iter().any(|m| matches!(m.as_ref(),
                MessageData::User { text } if text.starts_with("Budget warning")
                    && text.contains("no later work turn")
                    && !text.contains("Answer or submit")
                    && text.contains("outstanding host requirements"))));
        }
    }
}

#[tokio::test]
async fn new_user_input_restarts_the_plan_interval_without_losing_the_plan() {
    struct Clarify(Steering);
    impl EventSink for Clarify {
        fn emit(&self, event: Event) {
            if event.kind == "model_attempt_completed" && event.model_turns == 3 {
                self.0
                    .try_submit("Focus on discrepancies above 5%.")
                    .unwrap();
            }
        }
    }
    let events = Clarify(Steering::new(scope()));
    let model = RecordingModel {
        script: Script::new(vec![
            call("start", "update_task_state", plan()),
            read(1),
            read(2), // superseded before dispatch
            read(3),
            read(4),
            answer("Partial."),
        ]),
        requests: Mutex::default(),
    };
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &Records(vec![]),
        store: &MemoryStore::default(),
        events: &events,
        skills: None,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            model_turns: 5,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .with_steering(&events.0)
    .with_task_reminders(std::num::NonZeroU32::MIN)
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_eq!(result.progress.tool_calls, 4);
    assert_eq!(
        serde_json::to_value(result.task.as_ref().unwrap()).unwrap(),
        plan()
    );
    let requests = model.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    assert!(requests[3].messages.iter().any(|m| matches!(m.as_ref(),
        MessageData::User { text } if text == "Focus on discrepancies above 5%.")));
    for (i, request) in requests.iter().enumerate() {
        assert_eq!(reminder(request).is_some(), matches!(i, 2 | 4), "turn {i}");
    }
}
