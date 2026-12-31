use super::*;

struct Receipts {
    local: bool,
    receipt: Option<ToolResult>,
    pointer: &'static str,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl Toolbox for Receipts {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
        write.local = self.local;
        write.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "read".into(),
                arguments: json!({"id":{"$result":self.pointer}}),
                expected: BTreeMap::from([("/value".into(), json!({"$args":"/value"}))]),
            })?,
        };
        Ok(vec![
            ToolSpec::try_new(write)?,
            ToolSpec::try_read("read", json!({"type":"object"}))?,
        ])
    }

    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.lock().unwrap().push(call.name.clone());
        if call.name == "write" {
            return self.receipt.clone().ok_or(Error::Transient);
        }
        let id = if self.pointer.is_empty() {
            json!(null)
        } else {
            json!("created")
        };
        assert_eq!(call.arguments, json!({"id":id}));
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":7})),
            ..ToolResult::text("verbose status".repeat(100)).into_data()
        })
    }
}

fn budget() -> BudgetData {
    BudgetData {
        tool_result_chars: 256,
        ..Default::default()
    }
}

#[tokio::test]
async fn large_presentations_keep_small_verification_values_across_reopen() {
    for local in [false, true] {
        let receipt = ToolResult::try_new(ToolResultData {
            value: Some(json!({"id":"created"})),
            ..ToolResult::text("verbose receipt".repeat(100)).into_data()
        })
        .unwrap();
        let tools = Receipts {
            local,
            receipt: Some(receipt.clone()),
            pointer: "/id",
            calls: Mutex::default(),
        };
        let dir = tempfile::tempdir().unwrap();
        let initial = RunInput::try_prompt(scope(), "change").unwrap();
        let mut resume = initial.to_data();
        resume.prompt = None;
        let model = Script::new(vec![call("change", "write", json!({"value":7})), done()]);
        let store = FileStore::try_new(dir.path()).unwrap();
        let first = engine_with_budget(
            &model,
            &tools,
            &store,
            BudgetData {
                tool_calls: 1,
                ..budget()
            },
        )
        .run(initial, CancellationToken::new())
        .await
        .unwrap();
        if local {
            let PendingState::Local { token } = &first.pending[0].state else {
                panic!()
            };
            resume.local_result = Some(
                LocalResult::try_new(LocalResultData {
                    call_id: "change".into(),
                    token: token.clone(),
                    result: receipt,
                })
                .unwrap(),
            );
        } else {
            assert_eq!(first.termination, Termination::BudgetExhausted);
            assert_eq!(first.verifications[0].result, Some(json!({"id":"created"})));
        }
        drop(store);
        let store = FileStore::try_new(dir.path()).unwrap();
        let model = Script::new(vec![done(), done(), done()]);
        let next = engine_with_budget(&model, &tools, &store, budget())
            .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
            .await
            .unwrap();
        assert!(next.verifications.is_empty());
        assert_eq!(next.termination, Termination::FinalResponse);
        let calls = tools.calls.into_inner().unwrap();
        assert_eq!(
            calls,
            if local {
                vec!["read"]
            } else {
                vec!["write", "read"]
            }
        );
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        let results: Vec<_> = cp
            .messages
            .iter()
            .filter_map(|msg| match msg.as_ref() {
                MessageData::Tool { result, .. } => Some(result),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert!(
            results
                .iter()
                .all(|r| r.is_error && r.text_content().starts_with("TOOL_OUTPUT_TOO_LARGE"))
        );
        assert!(!serde_json::to_string(&cp).unwrap().contains("verbose"));
    }
}

#[test]
fn legacy_receipts_keep_their_meaning_and_conflicting_null_markers_are_rejected() {
    let mut wire = json!({
        "mutation_id": "saved",
        "verification": {"tool":"read", "arguments":{}, "expected":{"/value":7}},
        "arguments": {}
    });
    let decode =
        |value: &serde_json::Value| serde_json::from_value::<PendingVerification>(value.clone());
    let unknown = decode(&wire).unwrap();
    assert_eq!(unknown.result, None);
    wire["result"] = json!(null);
    assert_eq!(decode(&wire).unwrap(), unknown);
    assert_eq!(serde_json::to_value(&unknown).unwrap(), wire);

    let explicit = unknown.try_with_result(json!(null)).unwrap();
    assert_ne!(unknown, explicit);
    wire["result_is_null"] = json!(true);
    assert_eq!(serde_json::to_value(&explicit).unwrap(), wire);
    assert_eq!(decode(&wire).unwrap().result, Some(json!(null)));
    wire.as_object_mut().unwrap().remove("result");
    assert!(decode(&wire).is_err());
    wire["result"] = json!({"result_is_null":true});
    assert!(decode(&wire).is_err());
    wire.as_object_mut().unwrap().remove("result_is_null");
    let object = decode(&wire).unwrap();
    assert_eq!(object.result.as_ref(), Some(&wire["result"]));
    assert_eq!(serde_json::to_value(object).unwrap(), wire);
}

#[tokio::test]
async fn root_null_receipt_remains_distinct_from_a_lost_response_on_resume() {
    for returned in [false, true] {
        let tools = Receipts {
            local: false,
            receipt: returned.then(|| {
                ToolResult::try_new(ToolResultData {
                    value: Some(json!(null)),
                    ..ToolResult::text("ok").into_data()
                })
                .unwrap()
            }),
            pointer: "",
            calls: Mutex::default(),
        };
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::try_new(dir.path()).unwrap();
        let model = Script::new(vec![call("change", "write", json!({"value":7})), done()]);
        let first = engine_with_budget(
            &model,
            &tools,
            &store,
            BudgetData {
                tool_calls: 1,
                ..budget()
            },
        )
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let expected = returned.then_some(json!(null));
        assert_eq!(first.verifications[0].result, expected);
        drop(store);

        let store = FileStore::try_new(dir.path()).unwrap();
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert_eq!(cp.verifications[0].result, expected);
        let model = Script::new(vec![done(), done(), done()]);
        let next = engine_with_budget(&model, &tools, &store, budget())
            .run(
                RunInput::try_prompt(scope(), "continue").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let calls = tools.calls.into_inner().unwrap();
        if returned {
            assert_eq!(next.termination, Termination::FinalResponse);
            assert!(next.verifications.is_empty());
            assert_eq!(calls, ["write", "read"]);
        } else {
            assert_eq!(next.termination, Termination::NoProgress);
            assert_eq!(next.verifications.len(), 1);
            assert_eq!(calls, ["write"]);
        }
    }
}

#[tokio::test]
async fn errors_and_unbounded_data_never_supply_verification_arguments() {
    let oversized = ToolResult::try_new(ToolResultData {
        structured_content: Some(json!({"text":"created","extra":"\n".repeat(128)})),
        ..ToolResult::text("ok").into_data()
    })
    .unwrap();
    for receipt in [
        None,
        Some(ToolResult::error("created")),
        Some(ToolResult::text("large".repeat(100))),
        Some(oversized),
    ] {
        let tools = Receipts {
            local: false,
            receipt,
            pointer: "/text",
            calls: Mutex::default(),
        };
        let model = Script::new(vec![
            call("change", "write", json!({"value":7})),
            done(),
            done(),
            done(),
        ]);
        let store = MemoryStore::default();
        let run = engine_with_budget(&model, &tools, &store, budget())
            .run(
                RunInput::try_prompt(scope(), "change").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(run.termination, Termination::NoProgress);
        assert_eq!(run.verifications.len(), 1);
        assert_eq!(run.verifications[0].result, None);
        assert_eq!(tools.calls.into_inner().unwrap(), ["write"]);
    }
}

#[tokio::test]
async fn small_receipt_cannot_settle_a_mismatched_readback() {
    let tools = Receipts {
        local: false,
        receipt: Some(ToolResult::text("created")),
        pointer: "/text",
        calls: Mutex::default(),
    };
    let model = Script::new(vec![
        call("change", "write", json!({"value":8})),
        done(),
        done(),
        done(),
    ]);
    let store = MemoryStore::default();
    let run = engine_with_budget(&model, &tools, &store, budget())
        .run(
            RunInput::try_prompt(scope(), "change").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(run.termination, Termination::NoProgress);
    assert_eq!(run.verifications.len(), 1);
    assert_eq!(run.verifications[0].result, Some(json!({"text":"created"})));
    let calls = tools.calls.into_inner().unwrap();
    assert_eq!(calls[0], "write");
    assert!(calls.len() > 1 && calls[1..].iter().all(|name| name == "read"));
}

fn saved_checks(verifications: Vec<PendingVerification>) -> Checkpoint {
    Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Context {
                text: "Earlier writes pending verification".into(),
            })
            .unwrap(),
        ],
        verifications,
        ..Default::default()
    })
    .unwrap()
}

async fn resume_checks(tools: &Tools, store: &MemoryStore) -> RunResult {
    let model = Script::new(vec![done(), done(), done()]);
    engine_with_budget(
        &model,
        tools,
        store,
        BudgetData {
            tool_calls: 1,
            ..budget()
        },
    )
    .run(
        RunInput::try_prompt(scope(), "continue").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap()
}

async fn resume_with_one_call(
    tools: &Tools,
    verifications: Vec<PendingVerification>,
) -> (RunResult, Checkpoint) {
    let store = MemoryStore::default();
    let key = scope().key().unwrap();
    store
        .save(&key, 0, &saved_checks(verifications))
        .await
        .unwrap();
    let run = resume_checks(tools, &store).await;
    let saved = store.load(&key).await.unwrap().unwrap();
    assert_eq!(saved.verifications, run.verifications);
    (run, saved)
}

#[tokio::test]
async fn a_mismatch_cannot_starve_later_checks_even_after_an_interrupted_read() {
    let check = |id: &str, expected: usize, result| {
        PendingVerification::try_new(PendingVerificationData {
            mutation_id: id.into(),
            verification: verify_local_write(),
            arguments: json!({"value":expected}),
            result,
        })
        .unwrap()
    };
    let slow = check("slow", 1, Some(json!({"id":"a"})));
    let missing = check("missing", 0, None);
    let ready = check("ready", 0, Some(json!({"id":"b"})));
    let tools = Tools::default();
    let key = scope().key().unwrap();
    let initial = saved_checks(vec![slow.clone(), missing.clone(), ready]);
    let history = MemoryStore::default();
    history.save(&key, 0, &initial).await.unwrap();
    let first = resume_checks(&tools, &history).await;
    assert_eq!(first.progress.tool_calls, 1);
    assert_eq!(first.verifications.len(), 3);

    // Restart both after the mismatch and from the commit before dispatch.
    let interrupted = MemoryStore::default();
    for revision in 1..first.revision {
        let cp = history.load_revision(&key, revision).await.unwrap();
        if cp
            .pending
            .values()
            .any(|p| p.call.name == "read" && matches!(p.state, PendingState::Started))
        {
            interrupted.save(&key, 0, &cp).await.unwrap();
            break;
        }
    }
    for store in [&history, &interrupted] {
        let next = resume_checks(&tools, store).await;
        assert_eq!(next.progress.tool_calls, 1);
        assert_eq!(next.progress.mutations, 0);
        assert_eq!(next.verifications, [missing.clone(), slow.clone()]);
        assert_eq!(
            store.load(&key).await.unwrap().unwrap().verifications,
            next.verifications
        );
    }
    assert_eq!(*tools.calls.lock().unwrap(), ["read", "read", "read"]);
}

#[tokio::test]
async fn importing_a_checkpoint_at_a_fresh_revision_keeps_read_ids_unique() {
    let tools = Tools::default();
    let key = scope().key().unwrap();
    let pending = PendingVerification::try_new(PendingVerificationData {
        mutation_id: "change".into(),
        verification: verify_local_write(),
        arguments: json!({"value":1}),
        result: Some(json!({"id":"a"})),
    })
    .unwrap();
    let mut cp = saved_checks(vec![pending]);
    for value in [0, 0, 1] {
        tools.value.store(value, Ordering::SeqCst);
        let store = MemoryStore::default();
        store.save(&key, 0, &cp).await.unwrap();
        let next = resume_checks(&tools, &store).await;
        assert_eq!(next.progress.tool_calls, 1);
        cp = store.load(&key).await.unwrap().unwrap();
        assert_eq!(cp.verifications.is_empty(), value == 1);
    }
    assert_eq!(*tools.calls.lock().unwrap(), ["read", "read", "read"]);
}

#[tokio::test]
async fn unresolvable_expected_values_leave_the_last_read_for_a_possible_match() {
    let pending = |id: &str, expected| {
        PendingVerification::try_new(PendingVerificationData {
            mutation_id: id.into(),
            verification: Verification::try_new(VerificationData {
                tool: "read".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/value".into(), expected)]),
            })
            .unwrap(),
            arguments: json!({"value":0}),
            result: None,
        })
        .unwrap()
    };
    let blocked = vec![
        pending("lost", json!([{"field":{"$result":""}}])),
        pending("missing", json!({"$args":"/absent"})),
        pending("incomplete", json!({"$result":"/missing"}))
            .try_with_result(json!({}))
            .unwrap(),
        pending("large", json!([{"$result":""}, {"$result":""}]))
            .try_with_result(json!("x".repeat(127)))
            .unwrap(),
        pending("deep", json!([{"$result":""}]))
            .try_with_result((0..64).fold(json!(0), |value, _| json!([value])))
            .unwrap(),
    ];
    let mut checks = blocked.clone();
    checks.push(pending("ready", json!({"$args":"/value"})));
    let tools = Tools::default();
    let (run, _) = resume_with_one_call(&tools, checks).await;
    assert_eq!(tools.calls.into_inner().unwrap(), ["read"]);
    assert_eq!(run.progress.tool_calls, 1);
    assert_eq!(run.verifications, blocked);
}

#[tokio::test]
async fn expected_reference_budgets_are_inclusive_and_per_assertion() {
    let tools = Tools::default();
    // Each copy costs 128 encoded bytes, including the two quotes.
    let pending = PendingVerification::try_new(PendingVerificationData {
        mutation_id: "saved".into(),
        verification: Verification::try_new(VerificationData {
            tool: "read".into(),
            arguments: json!({}),
            expected: BTreeMap::from([
                ("/one".into(), json!([{"$result":""}, {"$result":""}])),
                ("/two".into(), json!({"$result":""})),
            ]),
        })
        .unwrap(),
        arguments: json!({}),
        result: Some(json!("x".repeat(126))),
    })
    .unwrap();
    let (run, _) = resume_with_one_call(&tools, vec![pending.clone()]).await;
    assert_eq!(tools.calls.into_inner().unwrap(), ["read"]);
    // The read ran, but its output does not match the two assertions.
    assert_eq!(run.verifications, [pending]);
}

#[tokio::test]
async fn expanded_verification_arguments_respect_the_call_limit_on_resume() {
    for bytes in [1_000_000, 1_000_001] {
        let tools = Tools::default();
        let mut expanded = json!({"a\n":["\n".repeat(200_000),""],"b":{"x":true}});
        let suffix = "a".repeat(bytes - serde_json::to_vec(&expanded).unwrap().len());
        expanded["a\n"][1] = json!(suffix);
        assert_eq!(serde_json::to_vec(&expanded).unwrap().len(), bytes);
        let pending = PendingVerification::try_new(PendingVerificationData {
            mutation_id:"saved".into(),
            verification: Verification::try_new(VerificationData {
                tool:"read".into(),
                arguments: json!({"a\n":[{"$args":"/payload"},{"$result":"/receipt"}],"b":{"x":true}}),
                expected: BTreeMap::from([("/value".into(),json!(0))]),
            }).unwrap(),
            arguments: json!({"payload":expanded["a\n"][0]}),
            result: Some(json!({"receipt":expanded["a\n"][1]})),
        }).unwrap();
        let (run, saved) = resume_with_one_call(&tools, vec![pending.clone()]).await;
        if bytes == 1_000_000 {
            assert_eq!(*tools.calls.lock().unwrap(), ["read"]);
            assert!(saved.verifications.is_empty());
            assert!(saved.messages.iter().any(|m| matches!(m.as_ref(),
                MessageData::Assistant { calls,.. } if calls.iter().any(|c| c.arguments == expanded)
            )));
        } else {
            assert_eq!(run.termination, Termination::NoProgress);
            assert_eq!(run.progress.tool_calls, 0);
            assert_eq!(saved.verifications, [pending]);
            assert!(tools.calls.lock().unwrap().is_empty());
        }
    }
}
