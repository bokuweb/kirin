use super::*;

fn cut(text: &str) -> ModelResponse {
    partial_with_replay(text, ModelFinish::MaxTokens)
}

#[tokio::test]
async fn without_partial_responses_discards_truncation_before_and_during_correction() {
    for attempt in [
        None,
        Some(answer("premature")),
        Some(call("early", "submit", json!({"answer":"premature"}))),
    ] {
        for disable in [false, true] {
            let mut script = vec![call("find", "search", json!({}))];
            script.extend(attempt.clone());
            script.extend([cut("Unverified"), done()]);
            let model = Script::new(script);
            let store = MemoryStore::default();
            let mut gate = CompletionGate::new(1, |_| ReadUnique::default());
            if disable {
                gate = gate.without_partial_responses();
            }
            let result = engine(&model, &Records(vec!["one"]), &store)
                .with_completion_gate(&gate)
                .run(input(), CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(result.termination, Termination::ModelOutputLimit);
            assert_eq!(model.responses.lock().unwrap().len(), 1);
            assert_eq!(
                result.output,
                if disable {
                    "Model output limit reached. Resume from the saved checkpoint."
                } else {
                    "Unverified"
                }
            );
            assert_saved_partial(&store, &result.output, !disable).await;
        }
    }
}

#[tokio::test]
async fn without_partial_responses_skips_extra_generation_and_policy_hooks() {
    struct Review;
    impl CompletionCheck for Review {
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            panic!("no complete answer")
        }
        fn allow_partial_response(&self) -> bool {
            panic!("generation disabled")
        }
        fn accept_partial_response(&self, _: PartialResponse<'_>) -> bool {
            panic!("review disabled")
        }
    }
    let gate = CompletionGate::new(1, |_| Review).without_partial_responses();
    for (mut script, stop) in [
        (
            vec![call("find", "search", json!({}))],
            Termination::BudgetExhausted,
        ),
        (vec![answer(" "), answer(" ")], Termination::NoProgress),
        (vec![cut("Unverified")], Termination::ModelOutputLimit),
    ] {
        let turns = if stop == Termination::BudgetExhausted {
            1
        } else {
            4
        };
        script.push(done());
        let model = Script::new(script);
        let store = MemoryStore::default();
        let result = engine_with_budget(
            &model,
            &Records(vec!["one"]),
            &store,
            BudgetData {
                model_turns: turns,
                ..Default::default()
            },
        )
        .with_completion_gate(&gate)
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
        assert_eq!(result.termination, stop);
        assert_eq!(model.responses.lock().unwrap().len(), 1);
        assert_saved_partial(&store, &result.output, false).await;
    }
}

#[tokio::test]
async fn blank_output_limit_reports_the_stop_without_rewriting_native_history() {
    let fallback = "Model output limit reached. Resume from the saved checkpoint.";
    for (text, expected) in [
        ("", fallback),
        (" \t\n　", fallback),
        (" 途中\n", " 途中\n"),
    ] {
        for retry in [false, true] {
            let partial = cut(text);
            let mut script = vec![partial.clone(), done()];
            if retry {
                script.insert(0, cut("Discard this draft"));
            }
            let model = Script::new(script);
            let store = MemoryStore::default();
            let tools = Tools::default();
            let mut run = engine(&model, &tools, &store);
            if retry {
                run = run.with_output_limit_recovery();
            }
            let result = run.run(input(), CancellationToken::new()).await.unwrap();
            assert_eq!(result.termination, Termination::ModelOutputLimit);
            assert_eq!(result.output, expected);
            assert_eq!(result.progress.tool_calls, 0);
            assert_eq!(model.responses.lock().unwrap().len(), 1);
            let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
            assert_eq!(saved.messages.len(), 2);
            let MessageData::Assistant {
                text: body,
                reasoning,
                replay,
                ..
            } = saved.messages[1].as_ref()
            else {
                panic!("missing original response")
            };
            assert_eq!(body, text);
            assert_eq!(reasoning, &partial.reasoning);
            assert_eq!(replay, &partial.replay);
        }
    }
}

#[tokio::test]
async fn recover_from_committed_evidence_without_replaying_a_write_or_the_draft() {
    for disable_partials in [false, true] {
        assert_recovery_after_write(disable_partials).await;
    }
}

async fn assert_recovery_after_write(disable_partials: bool) {
    let model = RecordingModel {
        script: Script::new(vec![
            call("w", "write", json!({"value": 7})),
            cut("abandoned draft"),
            call("r", "read", json!({})),
            call("ready", "finish", json!({})),
        ]),
        requests: Mutex::default(),
    };
    let (tools, mut gate) = SubmissionTools::for_run();
    if disable_partials {
        gate = gate.without_partial_responses();
    }
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .with_completion_gate(&gate)
        .with_output_limit_recovery()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(result.progress.model_turns, 4);
    assert_eq!(*tools.submissions.lock().unwrap(), ["ready"]);
    assert_eq!(
        *tools.records.inner.calls.lock().unwrap(),
        ["write", "read", "read"]
    );
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let requests = model.requests.lock().unwrap();
    assert!(requests[1].tools.iter().any(|t| t.name == "write"));
    for (index, request) in requests[2..].iter().enumerate() {
        assert!(
            request
                .tools
                .iter()
                .all(|t| t.policy.read_only() && !t.local)
        );
        let messages = serde_json::to_string(&request.messages).unwrap();
        assert_eq!(messages.contains("output limit"), index == 0);
        assert!(messages.contains("Only reads and harness controls remain available"));
        assert!(messages.contains("write"));
        assert!(!messages.contains("abandoned draft"));
        assert!(!messages.contains("PRIVATE_"));
        assert!(!messages.contains("private"));
    }
    let history = serde_json::to_string(&saved.messages).unwrap();
    assert!(!history.contains("output limit"));
    assert!(!history.contains("Only reads and harness controls remain available"));
    assert!(!history.contains("abandoned draft"));
    assert!(!history.contains("PRIVATE_"));
}

#[tokio::test]
async fn recovery_advice_survives_rejected_input_then_yields_to_the_next_failure() {
    #[derive(Default)]
    struct Overflow(Mutex<Vec<ModelRequest>>);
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
            let mut requests = self.0.lock().unwrap();
            requests.push(request);
            Ok(match requests.len() {
                n @ 1..=3 => call(&format!("r{n}"), "read", json!({"page": n})),
                4 => reasoning_only(),
                5 => return Err(Error::ContextLengthExceeded),
                6 => ModelResponse::try_new(ModelResponseData::default())?,
                7 => call("hidden", "write", json!({"value": 7})),
                _ => panic!("unexpected extra request"),
            })
        }
    }
    let model = Overflow::default();
    let tools = Tools::default();
    let result = engine_with_budget(
        &model,
        &tools,
        &MemoryStore::default(),
        BudgetData {
            no_progress: 4,
            ..Default::default()
        },
    )
    .with_empty_answer_recovery()
    .with_loop_reminders()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert_eq!(*tools.calls.lock().unwrap(), ["read", "read", "read"]);
    let requests = model.0.into_inner().unwrap();
    assert_eq!(requests.len(), 7);
    for (i, request) in requests[4..].iter().enumerate() {
        let messages = serde_json::to_string(&request.messages).unwrap();
        assert_eq!(messages.contains("no public answer"), i < 2);
        assert_eq!(messages.contains("The last response was empty."), i == 2);
        assert!(messages.contains("Only reads and harness controls remain available"));
        assert!(
            request
                .tools
                .iter()
                .all(|t| t.policy.read_only() && !t.local)
        );
    }
}

#[tokio::test]
async fn reject_the_whole_recovery_batch_before_saving_or_executing_a_hidden_write() {
    let batch = ModelResponse::try_new(ModelResponseData {
        calls: vec![
            ToolCall::try_call("r", "read", json!({})).unwrap(),
            ToolCall::try_call("w", "write", json!({"value":7})).unwrap(),
        ],
        ..Default::default()
    })
    .unwrap();
    let tools = BatchTools {
        tools: Tools::default(),
        approve_second: false,
        reject_readback: false,
    };
    let model = Script::new(vec![cut("draft"), batch]);
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .with_output_limit_recovery()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::NoProgress);
    assert!(tools.tools.calls.lock().unwrap().is_empty());
    let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(saved.pending.is_empty());
    assert!(
        !saved.messages.iter().any(
            |m| matches!(m.as_ref(), MessageData::Assistant { calls, .. } if !calls.is_empty())
        )
    );
}

#[tokio::test]
async fn retry_only_once_and_keep_pending_corrections_for_partial_review() {
    struct Review;
    impl CompletionCheck for Review {
        fn check(&self, _: &str, count: u8) -> CompletionDecision {
            assert_eq!(count, 0);
            CompletionDecision::Retry("Check the record first.".into())
        }
        fn accept_partial_response(&self, partial: PartialResponse<'_>) -> bool {
            assert_eq!(partial.correction, Some(CorrectionStatus::Answer));
            assert_eq!(partial.message_text, "second");
            false
        }
    }
    let model = RecordingModel {
        script: Script::new(vec![answer("early"), cut("first"), cut("second"), done()]),
        requests: Mutex::default(),
    };
    let store = MemoryStore::default();
    let tools = Tools::default();
    let gate = CompletionGate::new(1, |_| Review);
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(BudgetData {
            no_progress: 4,
            ..Default::default()
        })
        .unwrap(),
        system: "Help".into(),
    })
    .unwrap()
    .with_completion_gate(&gate)
    .with_output_limit_recovery()
    .run(input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::ModelOutputLimit);
    assert_eq!(result.progress.model_turns, 3);
    assert_eq!(
        result.output,
        "Model output limit reached. Resume from the saved checkpoint."
    );
    assert_saved_partial(&store, &result.output, false).await;
    assert!(
        serde_json::to_string(&model.requests.lock().unwrap()[2].messages)
            .unwrap()
            .contains("Check the record first.")
    );
}

#[tokio::test]
async fn preserve_only_the_available_partial_when_no_retry_fits() {
    for (model_turns, no_progress, response, expected) in [
        (1, 2, cut("available"), Termination::ModelOutputLimit),
        (2, 1, cut("available"), Termination::ModelOutputLimit),
        (1, 2, reasoning_only(), Termination::BudgetExhausted),
        (2, 1, reasoning_only(), Termination::NoProgress),
    ] {
        let model = Script::new(vec![response, done()]);
        let store = MemoryStore::default();
        let tools = Tools::default();
        let result = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: None,
            events: &NoEvents,
            budget: Budget::try_new(BudgetData {
                model_turns,
                no_progress,
                ..Default::default()
            })
            .unwrap(),
            system: "Help".into(),
        })
        .unwrap()
        .with_output_limit_recovery()
        .with_empty_answer_recovery()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
        assert_eq!(result.termination, expected);
        assert_eq!(result.progress.model_turns, 1);
        let partial = expected == Termination::ModelOutputLimit;
        if partial {
            assert_eq!(result.output, "available");
        } else {
            assert_ne!(result.output, "done");
            assert!(!result.output.contains("private"));
        }
        assert_saved_partial(&store, &result.output, partial).await;
    }
}

fn reasoning_only() -> ModelResponse {
    partial_with_replay("  ", ModelFinish::Complete)
}

#[tokio::test]
async fn missing_answer_can_recover_through_the_checked_submission_tool() {
    let model = RecordingModel {
        script: Script::new(vec![
            call("w", "write", json!({"value":7})),
            call("r", "read", json!({})),
            reasoning_only(),
            call("ready", "finish", json!({})),
        ]),
        requests: Mutex::default(),
    };
    let (tools, gate) = SubmissionTools::for_run();
    let store = MemoryStore::default();
    let result = engine(&model, &tools, &store)
        .with_completion_gate(&gate)
        .with_empty_answer_recovery()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert_eq!(result.progress.model_turns, 4);
    assert_eq!(*tools.submissions.lock().unwrap(), ["ready"]);
    assert_eq!(
        *tools.records.inner.calls.lock().unwrap(),
        ["write", "read", "read"]
    );
    let requests = model.requests.lock().unwrap();
    assert!(!requests[3].tools.iter().any(|t| t.name == "write"));
    assert!(
        serde_json::to_string(&requests[3].messages)
            .unwrap()
            .contains("public answer")
    );
}

#[tokio::test]
async fn recovery_allowance_is_shared_even_after_a_successful_read() {
    for (first, last, expected) in [
        (cut("draft"), reasoning_only(), Termination::NoProgress),
        (
            reasoning_only(),
            cut("partial"),
            Termination::ModelOutputLimit,
        ),
    ] {
        let model = Script::new(vec![first, call("r", "read", json!({})), last, done()]);
        let tools = Tools::default();
        let store = MemoryStore::default();
        let result = engine(&model, &tools, &store)
            .with_empty_answer_recovery()
            .with_output_limit_recovery()
            .run(input(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.progress.model_turns, 3);
        assert_eq!(result.termination, expected);
        if expected == Termination::NoProgress {
            assert_saved_partial(&store, &result.output, false).await;
        }
    }
}

#[tokio::test]
async fn rejection_of_an_empty_answer_cannot_trigger_a_recovery() {
    struct Reject;
    impl CompletionCheck for Reject {
        fn check(&self, text: &str, _: u8) -> CompletionDecision {
            assert!(text.trim().is_empty());
            CompletionDecision::Reject
        }
    }
    let model = Script::new(vec![reasoning_only(), done()]);
    let tools = Tools::default();
    let store = MemoryStore::default();
    let gate = CompletionGate::new(1, |_| Reject);
    let result = engine(&model, &tools, &store)
        .with_completion_gate(&gate)
        .with_empty_answer_recovery()
        .run(input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.progress.model_turns, 1);
    assert_eq!(result.termination, Termination::NoProgress);
}
