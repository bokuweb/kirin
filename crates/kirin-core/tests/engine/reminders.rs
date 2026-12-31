use super::*;

#[derive(Default)]
struct ListeningModel {
    script: Mutex<VecDeque<ModelResponse>>,
    hints: Mutex<Vec<Option<String>>>,
    blank_hints: Mutex<Vec<bool>>,
}

#[async_trait]
impl Model for ListeningModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let hint = request.messages.iter().find_map(|m| match m.as_ref() {
            MessageData::User { text } if text.starts_with("Repeated reads") => Some(text),
            _ => None,
        });
        if let Some(text) = hint {
            assert!(!text.contains("private"));
        }
        self.hints.lock().unwrap().push(hint.cloned());
        let blank = request.messages.iter().any(|m| {
            matches!(m.as_ref(),
            MessageData::User { text } if text.starts_with("The last response was empty."))
        });
        self.blank_hints.lock().unwrap().push(blank);
        Ok(self.script.lock().unwrap().pop_front().unwrap_or_else(done))
    }
}

async fn run_script(
    tools: &dyn Toolbox,
    batches: &[&str],
    enabled: bool,
) -> (RunResult, Vec<usize>) {
    run_script_with_budget(tools, batches, enabled, BudgetData::default()).await
}

async fn run_script_with_budget(
    tools: &dyn Toolbox,
    batches: &[&str],
    enabled: bool,
    budget: BudgetData,
) -> (RunResult, Vec<usize>) {
    let model = ListeningModel::default();
    for (step, batch) in batches.iter().enumerate() {
        let calls = batch
            .chars()
            .enumerate()
            .map(|(index, name)| {
                let (tool, args) = match name {
                    'P' => ("poll", json!({})),
                    'T' => (
                        "update_task_state",
                        json!({"goal":"check","steps":[{"description":"work","status":"completed"}]}),
                    ),
                    'W' => ("write", json!({"value":0})),
                    _ => ("read", json!({"private": name})),
                };
                ToolCall::try_call(&format!("{step}-{index}"), tool, args).unwrap()
            })
            .collect();
        model.script.lock().unwrap().push_back(
            ModelResponse::try_new(ModelResponseData {
                calls,
                ..Default::default()
            })
            .unwrap(),
        );
    }
    let store = MemoryStore::default();
    let engine = engine_with_budget(&model, tools, &store, budget);
    let engine = if enabled {
        engine.with_loop_reminders()
    } else {
        engine
    };
    let result = engine
        .run(
            RunInput::try_prompt(scope(), "look up").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns as usize, batches.len() + 1);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(
        !serde_json::to_string(&cp)
            .unwrap()
            .contains("Repeated reads")
    );
    let hints = model
        .hints
        .into_inner()
        .unwrap()
        .into_iter()
        .enumerate()
        .filter_map(|(i, hint)| hint.map(|_| i))
        .collect();
    (result, hints)
}

#[tokio::test]
async fn hints_are_opt_in_one_shot_and_leave_cache_and_dispatch_unchanged() {
    for enabled in [false, true] {
        let tools = Tools::default();
        let (result, hints) =
            run_script(&tools, &["A", "A", "A", "A", "B", "B", "B"], enabled).await;
        assert_eq!(hints, if enabled { vec![3, 7] } else { vec![] });
        assert_eq!(result.progress.cache_hits, 5);
        assert_eq!(*tools.calls.lock().unwrap(), ["read", "read"]);
    }
}

#[tokio::test]
async fn cycle_advice_distinguishes_the_last_cache_hit_from_an_identical_refresh() {
    struct Refresh(&'static str);
    impl CompletionCheck for Refresh {
        fn requires_fresh_read(&self, call: &ToolCall) -> bool {
            call.id == self.0
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }

    // Both orders produce one hit and two identical toolbox observations.
    for (refresh, split, same_call, read_calls_per_tool) in [
        ("second", false, 4, 3),
        ("third", false, 4, 3),
        ("second", true, 3, 3),
        ("third", true, 4, 2),
        ("third", false, 3, 2),
    ] {
        let gate = CompletionGate::new(0, move |_| Refresh(refresh));
        let model = ListeningModel::default();
        let tools = Tools::default();
        let ids = ["first", "second", "third"];
        for batch in ids.chunks(if split { 1 } else { 3 }) {
            let calls = batch
                .iter()
                .map(|id| ToolCall::try_call(id, "read", json!({"private":"A"})).unwrap())
                .collect();
            model.script.lock().unwrap().push_back(
                ModelResponse::try_new(ModelResponseData {
                    calls,
                    ..Default::default()
                })
                .unwrap(),
            );
        }
        let budget = BudgetData {
            same_call,
            read_calls_per_tool,
            ..Default::default()
        };
        let result = engine_with_budget(&model, &tools, &MemoryStore::default(), budget)
            .with_completion_gate(&gate)
            .with_loop_reminders()
            .run(
                RunInput::try_prompt(scope(), "look up").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.progress.cache_hits, 1);
        assert_eq!(*tools.calls.lock().unwrap(), ["read", "read"]);
        let hints = model.hints.into_inner().unwrap();
        assert_eq!(hints.iter().flatten().count(), 1);
        let hint = hints.last().unwrap().as_deref().unwrap();
        assert!(hint.contains("identical results"));
        assert_eq!(hint.contains("cache"), refresh == "second");
        assert_eq!(
            hint.contains("even with different arguments"),
            read_calls_per_tool == 2
        );
        assert_eq!(
            hint.contains("same arguments"),
            same_call == 3 && read_calls_per_tool > 2
        );
    }
}

#[tokio::test]
async fn a_cycle_reports_only_the_limit_on_its_final_tool() {
    struct Lookups;
    #[async_trait]
    impl Toolbox for Lookups {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            ["read", "search"]
                .map(|name| ToolSpec::try_read(name, json!({"type":"object"})))
                .into_iter()
                .collect()
        }

        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            Ok(ToolResult::text("record"))
        }
    }
    // Force every observation to count against the per-tool limit.
    struct Fresh;
    impl CompletionCheck for Fresh {
        fn requires_fresh_read(&self, _: &ToolCall) -> bool {
            true
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }
    for first in ["read", "search"] {
        let model = ListeningModel::default();
        let calls = [first, "search", "read", "search", "read"]
            .into_iter()
            .enumerate()
            .map(|(i, tool)| {
                ToolCall::try_call(&format!("r{i}"), tool, json!({"warmup":i==0})).unwrap()
            })
            .collect();
        model.script.lock().unwrap().extend([
            ModelResponse::try_new(ModelResponseData {
                calls,
                ..Default::default()
            })
            .unwrap(),
            call("probe", "read", json!({"other":true})),
        ]);
        let result = engine_with_budget(
            &model,
            &Lookups,
            &MemoryStore::default(),
            BudgetData {
                read_calls_per_tool: 3,
                ..Default::default()
            },
        )
        .with_loop_reminders()
        .with_completion_gate(&CompletionGate::new(0, |_| Fresh))
        .run(
            RunInput::try_prompt(scope(), "look up").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        let hints = model.hints.into_inner().unwrap();
        let hint = hints[1].as_deref().unwrap();
        assert_eq!(
            hint.contains("even with different arguments"),
            first == "read"
        );
        assert_eq!(
            result.progress.tool_calls,
            if first == "read" { 5 } else { 6 }
        );
        assert_eq!(result.termination, Termination::FinalResponse);
    }
}

#[tokio::test]
async fn read_reminders_account_for_notices_flushed_after_the_batch() {
    struct WithNotices;
    #[async_trait]
    impl Toolbox for WithNotices {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Tools::default().catalog().await
        }

        async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            let (result, text) = match call.arguments["private"].as_str() {
                Some("B") => return Ok(ToolResult::text("record")),
                Some("F") => (ToolResult::error("unavailable"), "notice"),
                Some("V") => (ToolResult::text("record"), call.id.as_str()),
                _ => (ToolResult::text("record"), "notice"),
            };
            result.try_with_contexts(vec![ToolContext::try_new(ToolContextData {
                id: "notice".into(),
                content: vec![json!({"type":"text","text":text})],
                source: json!({"kind":"example"}),
            })?])
        }
    }

    for (batches, expected, hits) in [
        (vec!["A", "A", "A", "A"], vec![3], 0),
        (vec!["A", "B", "AB"], vec![3], 1),
        (vec!["AAA"], vec![1], 0),
        (vec!["F", "F"], vec![2], 0),
        (vec!["V", "V", "V"], vec![], 0),
    ] {
        for enabled in [false, true] {
            let (result, hints) = run_script(&WithNotices, &batches, enabled).await;
            assert_eq!(
                hints,
                if enabled { &expected[..] } else { &[] },
                "{batches:?}"
            );
            assert_eq!(result.progress.cache_hits, hits);
        }
    }
}

#[tokio::test]
async fn blank_responses_neither_break_read_cycles_nor_repeat_delivered_hints() {
    for (batches, expected, distinct) in [
        (vec!["A", "", "A", "A"], 4, 1),
        (vec!["A", "A", "A", "", "A"], 3, 1),
        (vec!["AB", "", "AB", "AB"], 4, 2),
        (vec!["A", "B", "", "AB"], 4, 2),
    ] {
        let tools = Tools::default();
        let (result, hints) = run_script(&tools, &batches, true).await;
        assert_eq!(hints, [expected], "{batches:?}");
        assert_eq!(tools.calls.lock().unwrap().len(), distinct);
        assert_eq!(
            result.progress.cache_hits as usize,
            batches.concat().len() - distinct
        );
    }
}

#[tokio::test]
async fn alternating_batches_trigger_once_and_changed_arguments_break_cycles() {
    for (batches, expected) in [
        (vec!["A", "B", "A", "B", "A", "B"], vec![4]),
        (vec!["A", "B", "C", "D", "A", "B", "C", "D"], vec![8]),
        (vec!["AB", "AB", "AB"], vec![3]),
        (vec!["AB", "AB", "AC"], vec![]),
        (vec!["A", "B", "A", "C"], vec![]),
    ] {
        assert_eq!(
            run_script(&Tools::default(), &batches, true).await.1,
            expected
        );
    }
}

#[tokio::test]
async fn only_reads_after_the_last_poll_or_control_in_a_batch_can_form_a_cycle() {
    for (batches, expected) in [
        (vec!["PAA", "A"], vec![2]),
        (vec!["PAAA", "A"], vec![1]),
        (vec!["PAB", "AB", "AB"], vec![3]),
        (vec!["AA", "PA", "A"], vec![]),
        (vec!["AAAP"], vec![]),
        (vec!["AAAPBBB", "B"], vec![1]),
        (vec!["PAAPA"], vec![]),
        (vec!["TAA", "A"], vec![2]),
        (vec!["AATA"], vec![]),
    ] {
        let (_, hints) = run_script(&Tools::default(), &batches, true).await;
        assert_eq!(hints, expected, "{batches:?}");
    }
}

#[tokio::test]
async fn reads_after_a_write_can_trigger_advice_without_replaying_the_write() {
    for enabled in [false, true] {
        let tools = BatchTools {
            tools: Tools::default(),
            approve_second: false,
            reject_readback: false,
        };
        let (r, hints) = run_script(&tools, &["WAAA", "A"], enabled).await;
        assert_eq!(r.progress.mutations, 1);
        assert_eq!(
            *tools.tools.calls.lock().unwrap(),
            ["write", "read", "read"]
        );
        assert_eq!(r.progress.cache_hits, 3);
        assert_eq!(hints, if enabled { vec![1] } else { vec![] });
    }
}

#[tokio::test]
async fn pollers_mutations_and_changing_observations_do_not_trigger_hints() {
    let tools = BatchTools {
        tools: Tools::default(),
        approve_second: false,
        reject_readback: false,
    };
    let (r, hints) = run_script(&tools, &["P", "P", "P", "A", "A", "W", "A", "A"], true).await;
    assert!(hints.is_empty());
    assert_eq!(r.progress.mutations, 1);
    assert_eq!(
        *tools.tools.calls.lock().unwrap(),
        ["poll", "poll", "poll", "read", "write", "read", "read"]
    );

    struct Changing(AtomicUsize);
    #[async_trait]
    impl Toolbox for Changing {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Tools::default().catalog().await
        }
        fn cache_epoch(&self) -> Result<u64> {
            Ok(self.0.load(Ordering::SeqCst) as u64)
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            Ok(ToolResult::text(
                self.0.fetch_add(1, Ordering::SeqCst).to_string(),
            ))
        }
    }
    for batches in [&["A", "A", "A", "A"][..], &["AAA"]] {
        let (r, hints) = run_script(&Changing(AtomicUsize::new(0)), batches, true).await;
        assert_eq!(r.progress.cache_hits, 0);
        assert!(hints.is_empty());
    }
}

#[tokio::test]
async fn a_changed_tool_definition_invalidates_a_pending_reminder_and_cached_data() {
    struct Reload(AtomicUsize);
    #[async_trait]
    impl Toolbox for Reload {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            let mut spec = ToolSpec::try_read("read", json!({"type":"object"}))?.into_data();
            if self.0.load(Ordering::SeqCst) >= 3 {
                spec.description = "Read the replacement data source".into();
            }
            Ok(vec![ToolSpec::try_new(spec)?])
        }
        fn cache_epoch(&self) -> Result<u64> {
            // Simulate a catalog refresh immediately after the third admission.
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(0)
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            Ok(ToolResult::text("same data"))
        }
    }
    let (r, hints) = run_script(&Reload(AtomicUsize::new(0)), &["A", "A", "A", "A"], true).await;
    assert_eq!(r.progress.cache_hits, 2);
    assert!(hints.is_empty());
}

#[tokio::test]
async fn identical_results_from_different_read_scopes_do_not_form_a_cycle() {
    struct Routes {
        samples: AtomicUsize,
        change_after: usize,
    }
    #[async_trait]
    impl Toolbox for Routes {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Tools::default().catalog().await
        }
        fn cache_epoch(&self) -> Result<u64> {
            Ok(u64::from(
                self.samples.fetch_add(1, Ordering::SeqCst) >= self.change_after,
            ))
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            Ok(ToolResult::text("same data"))
        }
    }
    for (batches, change_after, expected) in [
        (vec!["A", "A", "A", "A"], 1, vec![4]),
        (vec!["A", "A", "A", "A"], 2, vec![]),
        (vec!["AB", "AB", "AB", "AB"], 2, vec![4]),
        (vec!["A", "B", "A", "B", "A", "B"], 2, vec![6]),
        (vec!["AAA"], 2, vec![]),
        (vec!["AAAA"], 1, vec![1]),
        (vec!["PAAA"], 2, vec![]),
        (vec!["APAAA"], 1, vec![1]),
        (vec!["AA", "A", "A"], 1, vec![3]),
    ] {
        let tools = Routes {
            samples: AtomicUsize::new(0),
            change_after,
        };
        let (result, hints) = run_script(&tools, &batches, true).await;
        let count = batches.concat().len();
        assert_eq!(tools.samples.load(Ordering::SeqCst), count);
        assert_eq!(result.progress.tool_calls as usize, count);
        assert_eq!(hints, expected, "{batches:?} after {change_after}");
    }
}

#[tokio::test]
async fn scope_tracking_discards_stale_cycle_advice_but_preserves_failure_advice() {
    struct Refresh;
    impl CompletionCheck for Refresh {
        fn requires_fresh_read(&self, _: &ToolCall) -> bool {
            true
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }
    struct Routes {
        reads: AtomicUsize,
        change_after: usize,
        fail: bool,
    }
    #[async_trait]
    impl Toolbox for Routes {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Tools::default().catalog().await
        }
        fn cache_epoch(&self) -> Result<u64> {
            Ok(u64::from(
                self.reads.load(Ordering::SeqCst) >= self.change_after,
            ))
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(if self.fail {
                ToolResult::error("private error")
            } else {
                ToolResult::text("same data")
            })
        }
    }
    let gate = CompletionGate::new(0, |_| Refresh).with_cache_epoch_tracking();
    for (args, change_after, fail, expected) in [
        ("AAA", 3, false, None),
        ("AA", 2, true, Some("same arguments")),
        ("ABC", 1, true, Some("Review the errors")),
    ] {
        let tools = Routes {
            reads: AtomicUsize::new(0),
            change_after,
            fail,
        };
        let model = ListeningModel::default();
        for (i, arg) in args.chars().enumerate() {
            model.script.lock().unwrap().push_back(call(
                &format!("read-{i}"),
                "read",
                json!({"private": arg}),
            ));
        }
        let result = engine(&model, &tools, &MemoryStore::default())
            .with_loop_reminders()
            .with_completion_gate(&gate)
            .run(
                RunInput::try_prompt(scope(), "look up").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.progress.cache_hits, 0);
        assert_eq!(tools.reads.load(Ordering::SeqCst), args.len());
        let hints = model.hints.into_inner().unwrap();
        assert_eq!(
            hints.iter().flatten().count(),
            usize::from(expected.is_some())
        );
        if let Some(text) = expected {
            assert!(hints[args.len()].as_ref().unwrap().contains(text));
        }
    }
}

#[tokio::test]
async fn repeated_reads_are_detected_across_uneven_batch_boundaries() {
    for (batches, expected) in [
        (vec!["AAA", "A"], vec![1]),
        (vec!["AAAA"], vec![1]),
        (vec!["AA", "BB", "CC"], vec![]),
        (vec!["A", "AA", "A"], vec![2]),
        (vec!["AA", "A", "A"], vec![2]),
        (vec!["BA", "AA"], vec![2]),
        (vec!["AAAB"], vec![]),
        (vec!["AA", "B", "A"], vec![]),
    ] {
        assert_eq!(
            run_script(&Tools::default(), &batches, true).await.1,
            expected,
            "{batches:?}"
        );
    }
}

#[tokio::test]
async fn cycles_survive_regrouping_and_remind_once_even_when_batch_detection_catches_up() {
    for (batches, expected) in [
        (vec!["ABAB", "AB", "AB"], vec![1]),
        (vec!["A", "BA", "B", "AB", "AB"], vec![3]),
        (vec!["AB", "AB", "A"], vec![3]),
        (vec!["ABC", "ABC"], vec![]),
        (vec!["ABC", "ABC", "ABC"], vec![3]),
        (vec!["AB", "CA", "BC"], vec![3]),
        (vec!["ABCDA", "BCD"], vec![2]),
        (vec!["ABABC"], vec![]),
        (vec!["ABAB", "CDCD"], vec![1, 2]),
        (vec!["ABCDE", "ABCDE", "ABCDE"], vec![3]),
    ] {
        assert_eq!(
            run_script(&Tools::default(), &batches, true).await.1,
            expected,
            "{batches:?}"
        );
    }
}

#[tokio::test]
async fn an_identical_batch_ending_in_a_shorter_loop_does_not_repeat_the_hint() {
    for (batches, expected) in [
        (vec!["XABAB", "XABAB"], vec![1]),
        (vec!["XABCABC", "XABCABC"], vec![1]),
        (vec!["XABAB", "", "XABAB"], vec![1]),
        (vec!["XABAB", "YABAB"], vec![1, 2]),
        (vec!["XABAB", "P", "XABAB"], vec![1, 3]),
        (vec!["XABAB", "PXABAB"], vec![1, 2]),
    ] {
        let tools = Tools::default();
        let (result, hints) = run_script(&tools, &batches, true).await;
        assert_eq!(hints, expected, "{batches:?}");
        let reads = batches.concat();
        let distinct = reads
            .chars()
            .collect::<std::collections::HashSet<_>>()
            .len();
        assert_eq!(result.progress.cache_hits as usize, reads.len() - distinct);
        assert_eq!(tools.calls.lock().unwrap().len(), distinct);
    }
}

#[tokio::test]
async fn continuing_just_the_trailing_cycle_after_repeated_batches_stays_quiet() {
    for cycle in ["A", "AB", "ABC", "ABCD"] {
        let tail = cycle.repeat(if cycle.len() == 1 { 3 } else { 2 });
        let batch = format!("X{tail}");
        let tools = Tools::default();
        let (result, hints) = run_script_with_budget(
            &tools,
            &[&batch, &batch, &batch, cycle, cycle],
            true,
            BudgetData {
                same_call: 12,
                history_messages: 64,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(hints, [1], "{batch}");
        let distinct = 1 + cycle.len();
        assert_eq!(tools.calls.lock().unwrap().len(), distinct);
        assert_eq!(
            result.progress.cache_hits as usize,
            3 * batch.len() + 2 * cycle.len() - distinct
        );
    }
}

#[tokio::test]
async fn a_repeated_batch_can_continue_one_read_at_a_time_without_an_extra_hint() {
    for (tail, expected) in [
        (["X", "A", "A", "A"], vec![1]),
        (["A", "A", "A", "A"], vec![1]),
        (["Y", "A", "A", "A"], vec![1, 6]),
    ] {
        let mut batches = vec!["XAAA", "XAAA"];
        batches.extend(tail);
        let (_, hints) = run_script_with_budget(
            &Tools::default(),
            &batches,
            true,
            BudgetData {
                same_call: 12,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(hints, expected, "{tail:?}");
    }
}

#[tokio::test]
async fn every_partition_of_three_laps_produces_one_hint_without_redispatch() {
    let reads = "ABABAB";
    // Each of the five gaps may or may not end a model response.
    for boundaries in 0..(1 << (reads.len() - 1)) {
        let mut batches = Vec::new();
        let mut start = 0;
        for end in 1..reads.len() {
            if boundaries & (1 << (end - 1)) != 0 {
                batches.push(&reads[start..end]);
                start = end;
            }
        }
        batches.push(&reads[start..]);
        let tools = Tools::default();
        let (result, hints) = run_script(&tools, &batches, true).await;
        assert_eq!(hints.len(), 1, "{batches:?}");
        assert_eq!(result.progress.cache_hits, 4);
        assert_eq!(*tools.calls.lock().unwrap(), ["read", "read"]);
    }
}

#[derive(Default)]
struct FailingReads(AtomicUsize);
#[async_trait]
impl Toolbox for FailingReads {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Tools::default().catalog().await
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        match call.arguments["private"].as_str() {
            Some("S") => Ok(ToolResult::text("ok")),
            Some("X" | "Y") => Err(Error::Adapter("offline".into())),
            Some("M" | "N") => Ok(ToolResult::error("TOOL_TRANSPORT_ERROR")),
            _ => Ok(ToolResult::error(format!("private: {}", call.id))),
        }
    }
}

#[tokio::test]
async fn discarded_drafts_preserve_read_streaks_without_replaying_delivered_advice() {
    let mut reasoning = ModelResponseData::default();
    native_replay(&mut reasoning).unwrap();
    let truncated = ModelResponseData {
        text: "incomplete".into(),
        finish: ModelFinish::MaxTokens,
        ..Default::default()
    };
    let repetitive = ModelResponseData {
        text: "Still checking the same record. 確認中。".repeat(90),
        ..Default::default()
    };
    for (kind, draft) in [
        ("truncated", truncated),
        ("repetitive", repetitive),
        ("reasoning", reasoning),
    ] {
        let draft = ModelResponse::try_new(draft).unwrap();
        for reads in ["SSSS", "ABCD"] {
            // Insert the discarded draft just before or just after the
            // third observation would have earned a reminder.
            for position in [2, 3] {
                let model = ListeningModel::default();
                let mut script = reads
                    .chars()
                    .enumerate()
                    .map(|(i, arg)| call(&format!("r{i}"), "read", json!({"private":arg})))
                    .collect::<VecDeque<_>>();
                script.insert(position, draft.clone());
                *model.script.lock().unwrap() = script;
                let tools = FailingReads::default();
                let store = MemoryStore::default();
                let result = engine(&model, &tools, &store)
                    .with_loop_reminders()
                    .with_empty_answer_recovery()
                    .with_output_limit_recovery()
                    .with_repetition_guard()
                    .run(
                        RunInput::try_prompt(scope(), "look up").unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                let case = format!("{kind} after {position} reads in {reads}");
                assert_eq!(result.termination, Termination::FinalResponse, "{case}");
                assert_eq!(result.progress.model_turns, 6, "{case}");
                assert_eq!(result.progress.tool_calls, 4, "{case}");
                let (executions, advice) = if reads == "SSSS" {
                    (1, "identical results")
                } else {
                    (4, "failed")
                };
                assert_eq!(tools.0.load(Ordering::SeqCst), executions, "{case}");
                assert_eq!(result.progress.cache_hits, 4 - executions as u32, "{case}");
                let hints = model.hints.into_inner().unwrap();
                let expected = if position == 2 { 4 } else { 3 };
                assert_eq!(hints.iter().flatten().count(), 1, "{case}");
                assert!(
                    hints[expected]
                        .as_ref()
                        .is_some_and(|hint| hint.contains(advice)),
                    "{case}"
                );
            }
        }
    }
}

#[tokio::test]
async fn an_input_rejected_for_length_keeps_the_read_hint_after_compaction() {
    struct Overflow(ListeningModel);
    #[async_trait]
    impl Model for Overflow {
        async fn complete(
            &self,
            request: ModelRequest,
            cancel: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize conversation") {
                return Ok(done());
            }
            let response = self.0.complete(request, cancel).await?;
            if self.0.hints.lock().unwrap().len() == 4 {
                return Err(Error::ContextLengthExceeded);
            }
            Ok(response)
        }
    }
    let model = Overflow(ListeningModel::default());
    model
        .0
        .script
        .lock()
        .unwrap()
        .extend(["a", "b", "c"].map(|id| call(id, "read", json!({"private":"S"}))));
    let tools = FailingReads::default();
    let result = engine(&model, &tools, &MemoryStore::default())
        .with_loop_reminders()
        .run(
            RunInput::try_prompt(scope(), "look up").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(tools.0.load(Ordering::SeqCst), 1);
    let hints = model.0.hints.into_inner().unwrap();
    assert_eq!(hints.len(), 5);
    assert!(hints[3].as_deref().unwrap().contains("cache"));
    assert_eq!(hints[3], hints[4]);
}

#[tokio::test]
async fn host_correction_of_a_reasoning_only_draft_breaks_the_read_streak() {
    struct RequireAnswer;
    impl CompletionCheck for RequireAnswer {
        fn check(&self, answer: &str, _: u8) -> CompletionDecision {
            if answer.is_empty() {
                CompletionDecision::Retry("Provide a public answer.".into())
            } else {
                CompletionDecision::Accept
            }
        }
    }
    let model = ListeningModel::default();
    let mut reasoning = ModelResponseData::default();
    native_replay(&mut reasoning).unwrap();
    model.script.lock().unwrap().extend([
        call("a", "read", json!({})),
        call("b", "read", json!({})),
        ModelResponse::try_new(reasoning).unwrap(),
        call("c", "read", json!({})),
        done(),
    ]);
    let gate = CompletionGate::new(1, |_| RequireAnswer);
    let result = engine(&model, &Tools::default(), &MemoryStore::default())
        .with_completion_gate(&gate)
        .with_empty_answer_recovery()
        .with_loop_reminders()
        .run(
            RunInput::try_prompt(scope(), "look up").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.cache_hits, 2);
    assert_eq!(model.hints.into_inner().unwrap(), vec![None; 5]);
}

#[tokio::test]
async fn one_more_no_progress_step_warns_across_cache_hits_until_a_fresh_read() {
    #[derive(Default)]
    struct FollowWarning(Mutex<Vec<bool>>);
    #[async_trait]
    impl Model for FollowWarning {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            let mut turns = self.0.lock().unwrap();
            let warning = request.messages.iter().find_map(|m| match m.as_ref() {
                MessageData::User { text }
                    if text.contains("One more step without progress may stop this run") =>
                {
                    Some(text)
                }
                _ => None,
            });
            turns.push(warning.is_some());
            Ok(match turns.len() {
                1 => ModelResponse::try_new(ModelResponseData {
                    calls: ["B", "A", "A", "A"]
                        .into_iter()
                        .enumerate()
                        .map(|(i, key)| {
                            ToolCall::try_call(&format!("read{i}"), "read", json!({"key": key}))
                        })
                        .collect::<Result<_>>()?,
                    ..Default::default()
                })?,
                2 => call("cached", "read", json!({"key":"B"})),
                3 if let Some(text) = warning => {
                    assert!(text.contains("at most 2 calls"));
                    call("alternate", "read", json!({"key":"C"}))
                }
                3 => call("repeat", "read", json!({"key":"A"})),
                _ => done(),
            })
        }
    }
    for enabled in [false, true] {
        let model = FollowWarning::default();
        let store = MemoryStore::default();
        let tools = Tools::default();
        let engine = engine_with_budget(
            &model,
            &tools,
            &store,
            BudgetData {
                same_call: 2,
                no_progress: 2,
                tool_calls: 6,
                ..Default::default()
            },
        );
        let engine = if enabled {
            engine.with_loop_reminders()
        } else {
            engine
        };
        let result = engine
            .run(
                RunInput::try_prompt(scope(), "look up").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.progress.cache_hits, 2);
        let warnings = model.0.into_inner().unwrap();
        if enabled {
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(warnings, [false, true, true, false]);
        } else {
            assert_eq!(result.termination, Termination::NoProgress);
            assert!(!warnings.contains(&true));
        }
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(
            !serde_json::to_string(&cp)
                .unwrap()
                .contains("One more step without progress may stop this run")
        );
    }
}

#[tokio::test]
async fn one_more_tool_error_warns_before_a_retry_even_across_a_cache_hit() {
    struct FollowBudget {
        failure_last: bool,
        warnings: Mutex<Vec<bool>>,
    }
    #[async_trait]
    impl Model for FollowBudget {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            let mut warnings = request.messages.iter().filter_map(|m| match m.as_ref() {
                MessageData::User { text } if text.starts_with("Tool budget:") => Some(text),
                _ => None,
            });
            let warning = warnings.next();
            assert!(warnings.next().is_none());
            let risk = warning.is_some_and(|w| w.contains("Another tool error"));
            let mut turns = self.warnings.lock().unwrap();
            turns.push(risk);
            Ok(match turns.len() {
                1 => {
                    let mut calls = vec![
                        ToolCall::try_call("warm", "read", json!({"private":"S"}))?,
                        ToolCall::try_call("failed", "read", json!({"private":"A"}))?,
                    ];
                    if !self.failure_last {
                        calls.reverse();
                    }
                    ModelResponse::try_new(ModelResponseData {
                        calls,
                        ..Default::default()
                    })?
                }
                2 => call("cached", "read", json!({"private":"S"})),
                3 if !self.failure_last => done(),
                3 if risk => {
                    assert!(warning.unwrap().contains("at most 2 calls"));
                    call("alternate", "read", json!({"private":"S","other":true}))
                }
                3 => call("retry", "read", json!({"private":"A"})),
                _ => done(),
            })
        }
    }
    for (enabled, failure_last) in [(false, true), (true, true), (true, false)] {
        let model = FollowBudget {
            failure_last,
            warnings: Mutex::default(),
        };
        let tools = FailingReads::default();
        let store = MemoryStore::default();
        let engine = engine_with_budget(
            &model,
            &tools,
            &store,
            BudgetData {
                tool_calls: 5,
                consecutive_errors: 2,
                ..Default::default()
            },
        );
        let engine = if enabled {
            engine.with_loop_reminders()
        } else {
            engine
        };
        let result = engine
            .run(
                RunInput::try_prompt(scope(), "look up").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.progress.cache_hits, 1);
        assert_eq!(
            tools.0.load(Ordering::SeqCst),
            2 + usize::from(failure_last)
        );
        let warnings = model.warnings.into_inner().unwrap();
        if !failure_last {
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(warnings, [false, false, false]);
        } else if enabled {
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(warnings, [false, true, true, false]);
        } else {
            assert_eq!(result.termination, Termination::NoProgress);
            assert!(!warnings.contains(&true));
        }
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(
            !serde_json::to_string(&cp)
                .unwrap()
                .contains("Another tool error")
        );
    }
}

#[tokio::test]
async fn failure_hints_arrive_before_read_guards_and_reset_after_success() {
    for (batches, expected) in [
        (vec!["A", "A", "A"], vec![2]),
        (vec!["A", "S", "A", "A"], vec![3]),
        (vec!["ASA"], vec![1]),
        (vec!["A", "S", "B"], vec![]),
        (vec!["PAA"], vec![1]),
        (vec!["PAB", "C"], vec![2]),
        (vec!["ABPC"], vec![]),
        (vec!["APA"], vec![1]),
        (vec!["PXY"], vec![1]),
        (vec!["X", "P", "Y"], vec![3]),
        (vec!["M", "P", "N"], vec![]),
        (vec!["A", "A", "X", "Y", "C"], vec![2, 4]),
        (vec!["AA", "XY"], vec![1, 2]),
        (vec!["AAXY"], vec![1]),
        (vec!["AA", "BB"], vec![1]),
        (vec!["AA", "M", "N"], vec![1]),
        (vec!["X", "Y", "C"], vec![2]),
        (vec!["XY", "C"], vec![1]),
        (vec!["M", "N"], vec![]),
        (vec!["A", "", "A"], vec![3]),
        (vec!["AA", "B", "C"], vec![1]),
        (vec!["A", "BC", "D"], vec![2]),
        (vec!["A", "B", "S", "C", "D"], vec![]),
        (vec!["AAS", "B", "B"], vec![3]),
        (vec!["AA", "S", "BB"], vec![1, 3]),
        (vec!["P", "P", "P"], vec![]),
    ] {
        for enabled in [false, true] {
            let tools = FailingReads::default();
            let (result, hints) = run_script(&tools, &batches, enabled).await;
            assert_eq!(
                hints,
                if enabled { expected.as_slice() } else { &[] },
                "{batches:?}"
            );
            let calls: usize = batches.iter().map(|b| b.len()).sum();
            // READ_GUARD blocks a third identical failure or any read on
            // the same tool after two adapter failures.
            let guarded = matches!(
                batches.concat().as_str(),
                "AAA" | "PPP" | "XYC" | "ASAA" | "AAXYC"
            );
            let dispatched = calls - usize::from(guarded);
            assert_eq!(tools.0.load(Ordering::SeqCst), dispatched, "{batches:?}");
            assert_eq!(result.progress.tool_calls as usize, dispatched);
        }
    }
}

#[tokio::test]
async fn tool_exhaustion_updates_earlier_advice_once_before_the_next_attempt() {
    for sequence in ["AABC", "ABCD"] {
        let model = ListeningModel::default();
        for (index, arg) in sequence.chars().chain(['E']).enumerate() {
            model.script.lock().unwrap().push_back(call(
                &format!("call-{index}"),
                "read",
                json!({"private": arg}),
            ));
        }
        let tools = FailingReads::default();
        let result = engine_with_budget(
            &model,
            &tools,
            &MemoryStore::default(),
            BudgetData {
                read_calls_per_tool: 4,
                ..Default::default()
            },
        )
        .with_loop_reminders()
        .run(
            RunInput::try_prompt(scope(), "look up").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(tools.0.load(Ordering::SeqCst), 4);
        let hints = model.hints.into_inner().unwrap();
        let earlier = if sequence == "AABC" { 2 } else { 3 };
        assert!(
            hints[earlier]
                .as_ref()
                .unwrap()
                .starts_with("Repeated reads failed")
        );
        assert!(
            hints[4]
                .as_ref()
                .unwrap()
                .contains("even with different arguments")
        );
        assert_eq!(hints.iter().flatten().count(), 2);
        assert!(hints[5].is_none());
    }
}

#[tokio::test]
async fn failed_read_advice_distinguishes_argument_and_tool_limits() {
    for (args, same_call, read_calls_per_tool, expected) in [
        ("A", 1, 2, Some("same arguments")),
        ("A", 2, 1, Some("even with different arguments")),
        ("A", 1, 1, Some("even with different arguments")),
        ("S", 1, 1, None),
    ] {
        let model = ListeningModel::default();
        model
            .script
            .lock()
            .unwrap()
            .push_back(call("a", "read", json!({"private": args})));
        let budget = BudgetData {
            same_call,
            read_calls_per_tool,
            ..Default::default()
        };
        let result = engine_with_budget(
            &model,
            &FailingReads::default(),
            &MemoryStore::default(),
            budget,
        )
        .with_loop_reminders()
        .run(
            RunInput::try_prompt(scope(), "look up").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.progress.tool_calls, 1);
        let hints = model.hints.into_inner().unwrap();
        assert_eq!(hints.len(), 2);
        assert_eq!(hints[1].is_some(), expected.is_some());
        if let Some(scope) = expected {
            assert!(hints[1].as_ref().unwrap().contains(scope));
        }
    }
}

#[tokio::test]
async fn blank_advice_is_transient_once_per_streak_and_defers_to_host_guidance() {
    struct Guide;
    impl CompletionCheck for Guide {
        fn guidance(&self, _: &[ToolSpec]) -> Option<String> {
            Some("Use the checked evidence.".into())
        }
        fn check(&self, _: &str, _: u8) -> CompletionDecision {
            CompletionDecision::Accept
        }
    }
    for (enabled, guided) in [(false, false), (true, false), (true, true)] {
        let model = ListeningModel::default();
        let blank = || ModelResponse::try_new(ModelResponseData::default()).unwrap();
        model.script.lock().unwrap().extend([
            call("r", "read", json!({})),
            blank(),
            blank(),
            call("next", "read", json!({"next":true})),
            blank(),
            done(),
        ]);
        let tools = Tools::default();
        let store = MemoryStore::default();
        let gate = CompletionGate::new(1, |_| Guide);
        let mut engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: None,
            events: &NoEvents,
            system: "Help".into(),
            budget: Budget::try_new(BudgetData {
                no_progress: 4,
                ..Default::default()
            })
            .unwrap(),
        })
        .unwrap();
        if enabled {
            engine = engine.with_loop_reminders();
        }
        if guided {
            engine = engine.with_completion_gate(&gate);
        }
        let result = engine
            .run(
                RunInput::try_prompt(scope(), "look up").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.progress.model_turns, 6);
        assert_eq!(*tools.calls.lock().unwrap(), ["read", "read"]);
        let shown = enabled && !guided;
        assert_eq!(
            *model.blank_hints.lock().unwrap(),
            [false, false, shown, false, false, shown]
        );
        let saved = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert!(
            !serde_json::to_string(&saved)
                .unwrap()
                .contains("The last response was empty.")
        );
    }
}
