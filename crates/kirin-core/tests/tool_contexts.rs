use kirin_core::*;
use serde_json::json;
use std::collections::BTreeMap;

fn context(id: &str) -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: id.into(),
        content: vec![json!({"type":"text","text":id})],
        source: json!({"kind":"example","form":"notice","summary":id}),
    })
    .unwrap()
}

#[test]
fn checked_contexts_preserve_identity_source_and_blocks() {
    let notice = context("notice-1");
    assert_eq!(
        serde_json::from_value::<ToolContext>(serde_json::to_value(&notice).unwrap()).unwrap(),
        notice
    );
    assert_eq!(notice.model_text().unwrap(), "notice-1");
    for wire in [
        json!({"id":"","content":[],"source":{"kind":"x"}}),
        json!({"id":"x","content":[{"type":"text","text":1}],"source":{"kind":"x"}}),
        json!({"id":"x","content":[],"source":{}}),
        json!({"id":"x","content":[],"source":{"kind":"x","form":4}}),
        json!({"id":"x","content":[],"source":{"kind":"x","form":"notice","summary":"a\nb"}}),
        json!({"id":"x","content":[],"source":{"kind":"x","form":"notice","summary":"😀".repeat(61)}}),
        json!({"id":"x","content":[],"source":{"kind":"x","form":"notice"}}),
        json!({"id":"x","content":[],"source":{"kind":"x","form":"snapshot","sections":"wrong"}}),
        json!({"id":"x","content":[],"source":{"kind":"x"},"role":"assistant"}),
    ] {
        assert!(serde_json::from_value::<ToolContext>(wire).is_err());
    }
    let result = ToolResult::text("body")
        .try_with_contexts(vec![notice])
        .unwrap();
    assert!(!result.model_content().unwrap().contains("notice-1"));
    let decoded: ToolResult =
        serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
    assert_eq!(decoded.additional_contexts, result.additional_contexts);
    assert!(
        ToolResult::text("")
            .try_with_contexts(vec![context("x"); 257])
            .is_err()
    );
}

#[test]
fn interrupted_batch_flushes_durable_contexts_once_after_all_results() {
    let a = ToolCall::try_call("a", "read", json!({})).unwrap();
    let b = ToolCall::try_call("b", "read", json!({})).unwrap();
    let queued = context("queued");
    let mut checkpoint = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Assistant {
                text: String::new(),
                replay: None,
                reasoning: None,
                calls: vec![a.clone(), b.clone()],
            })
            .expect("valid message"),
            Message::try_new(MessageData::Tool {
                call_id: a.id.clone(),
                read_only: true,
                result: ToolResult::text("done")
                    .try_with_contexts(vec![queued.clone()])
                    .unwrap(),
            })
            .expect("valid message"),
        ],
        pending: BTreeMap::from([(
            b.id.clone(),
            PendingCall::try_new(PendingCallData {
                call: b,
                state: PendingState::Started,
            })
            .unwrap(),
        )]),
        queued_tool_contexts: vec![queued.clone()],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(checkpoint.repair_interrupted_tools(), 1);
    assert!(checkpoint.queued_tool_contexts.is_empty());
    assert!(
        matches!((checkpoint.messages.last()).map(Message::as_ref), Some(MessageData::ToolContext { context }) if context == &queued)
    );
    assert!(matches!(
        (checkpoint.messages[2]).as_ref(),
        MessageData::Tool { .. }
    ));
    let before = serde_json::to_value(&checkpoint).unwrap();
    assert_eq!(checkpoint.repair_interrupted_tools(), 0);
    assert_eq!(serde_json::to_value(&checkpoint).unwrap(), before);
    validate_messages(&checkpoint.messages, false).unwrap();
    let mut invalid = checkpoint.into_data();
    invalid.queued_tool_contexts = vec![queued];
    assert!(Checkpoint::try_new(invalid).is_err());
}

use async_trait::async_trait;
use kirin_store::FileStore;
use proptest::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

struct ModelScript;
#[async_trait]
impl Model for ModelScript {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let round = request
            .messages
            .iter()
            .rev()
            .find_map(|m| match m.as_ref() {
                MessageData::User { text } => text
                    .strip_prefix("round ")
                    .and_then(|n| n.parse::<usize>().ok()),
                _ => None,
            })
            .expect("explicit round prompt");
        let id = format!("{round}-a");
        let issued = request
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(),MessageData::Assistant {calls,..} if calls.iter().any(|c| c.id==id)));
        ModelResponse::try_new(ModelResponseData {
            text: if issued { "done".into() } else { String::new() },
            calls: if issued {
                vec![]
            } else {
                ['a', 'b', 'c']
                    .into_iter()
                    .map(|suffix| {
                        ToolCall::try_call(
                            &format!("{round}-{suffix}"),
                            if suffix == 'c' { "local" } else { "read" },
                            json!({}),
                        )
                        .unwrap()
                    })
                    .collect()
            },
            ..Default::default()
        })
    }
}
#[derive(Default)]
struct ContextTools(AtomicUsize);
#[async_trait]
impl Toolbox for ContextTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut local = ToolSpec::try_read("local", json!({"type":"object"}))?.into_data();
        local.local = true;
        Ok(vec![
            ToolSpec::try_read("read", json!({"type":"object"}))?,
            ToolSpec::try_new(local)?,
        ])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ToolResult::text("body").try_with_contexts(vec![context(&call.id)])
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "contexts".into(),
    })
    .unwrap()
}
fn engine<'a>(tools: &'a dyn Toolbox, store: &'a dyn CheckpointStore) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model: &ModelScript,
        tools,
        store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(BudgetData {
            history_messages: 1024,
            ..Default::default()
        })
        .unwrap(),
        system: "help".into(),
    })
    .unwrap()
}
fn resume() -> RunInputData {
    let mut input = RunInput::try_prompt(scope(), "unused").unwrap().into_data();
    input.prompt = None;
    input
}
fn delivered(cp: &Checkpoint) -> Vec<String> {
    cp.messages
        .iter()
        .filter_map(|m| {
            if let MessageData::ToolContext { context } = m.as_ref() {
                Some(context.id.clone())
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn resumed_follow_up_keeps_the_last_read_and_notice_within_the_count_budget() -> Result<()> {
    const FOLLOW_UP: &str = "Give only the total and its status";
    struct Review<'a>(&'a [Message]);
    #[async_trait]
    impl Model for Review<'_> {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize conversation") {
                return ModelResponse::try_new(ModelResponseData {
                    text: "Report requested".into(),
                    ..Default::default()
                });
            }
            validate_messages(&request.messages, false)?;
            assert!(matches!(
                request.messages[0].as_ref(),
                MessageData::Context { .. }
            ));
            assert_eq!(&request.messages[1..4], self.0);
            assert!(
                matches!(request.messages[4].as_ref(), MessageData::User { text } if text == FOLLOW_UP)
            );
            ModelResponse::try_new(ModelResponseData {
                text: "42 (provisional)".into(),
                ..Default::default()
            })
        }
    }
    let root = tempfile::tempdir().unwrap();
    let mut messages = vec![
        Message::try_new(MessageData::User {
            text: "Earlier request".into()
        })?;
        4
    ];
    messages.extend([
        Message::try_new(MessageData::Assistant {
            text: String::new(),
            calls: vec![ToolCall::try_call("r", "read", json!({}))?],
            reasoning: None,
            replay: None,
        })?,
        Message::try_new(MessageData::Tool {
            call_id: "r".into(),
            read_only: true,
            result: ToolResult::text("Total: 42")
                .try_with_contexts(vec![context("provisional")])?,
        })?,
        Message::try_new(MessageData::ToolContext {
            context: context("provisional"),
        })?,
    ]);
    let checkpoint = Checkpoint::try_new(CheckpointData {
        messages,
        ..Default::default()
    })?;
    let key = scope().key()?;
    FileStore::try_new(root.path())?
        .save(&key, 0, &checkpoint)
        .await?;
    let store = FileStore::try_new(root.path())?;
    let tools = ContextTools::default();
    let result = Engine::try_new(EngineOptions {
        model: &Review(&checkpoint.messages[4..]),
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        budget: Budget::try_new(BudgetData {
            history_messages: 7,
            ..Default::default()
        })?,
        system: "help".into(),
    })?
    .run(
        RunInput::try_prompt(scope(), FOLLOW_UP)?,
        CancellationToken::new(),
    )
    .await?;
    assert_eq!(result.progress.compactions, 1);
    assert_eq!(result.output, "42 (provisional)");
    assert_eq!(tools.0.load(Ordering::SeqCst), 0);
    assert_eq!(
        delivered(&store.load(&key).await?.unwrap()),
        ["provisional"]
    );
    Ok(())
}

#[tokio::test]
async fn compaction_keeps_the_latest_read_with_its_notice_or_summarizes_both() {
    struct Review {
        pressure: bool,
        turn: AtomicUsize,
        summaries: AtomicUsize,
    }
    #[async_trait]
    impl Model for Review {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize conversation") {
                self.summaries.fetch_add(1, Ordering::SeqCst);
                let MessageData::User { text } = request.messages[0].as_ref() else {
                    panic!("missing summary input");
                };
                let rows: Vec<Message> = serde_json::from_str(text)?;
                validate_messages(&rows, false)?;
                assert_eq!(rows.len(), if self.pressure { 7 } else { 4 });
                assert!(
                    matches!(rows.last().unwrap().as_ref(), MessageData::ToolContext { context }
                    if context.id == if self.pressure { "r2" } else { "r1" })
                );
                return ModelResponse::try_new(ModelResponseData {
                    text: "Earlier reads complete".into(),
                    ..Default::default()
                });
            }
            let turn = self.turn.fetch_add(1, Ordering::SeqCst);
            if turn < 2 {
                return ModelResponse::try_new(ModelResponseData {
                    calls: vec![ToolCall::try_call(
                        &format!("r{}", turn + 1),
                        "read",
                        json!({"page":turn}),
                    )?],
                    input_tokens: if self.pressure && turn == 1 {
                        Budget::default().context_tokens
                    } else {
                        0
                    },
                    ..Default::default()
                });
            }
            assert!(matches!(
                request.messages[0].as_ref(),
                MessageData::Context { .. }
            ));
            if self.pressure {
                assert_eq!(request.messages.len(), 2); // summary and harness state
            } else {
                assert!(
                    matches!(request.messages[1].as_ref(), MessageData::Assistant { calls, .. } if calls[0].id == "r2")
                );
                assert!(
                    matches!(request.messages[2].as_ref(), MessageData::Tool { call_id, .. } if call_id == "r2")
                );
                assert!(
                    matches!(request.messages[3].as_ref(), MessageData::ToolContext { context } if context.id == "r2")
                );
            }
            ModelResponse::try_new(ModelResponseData {
                text: "done".into(),
                ..Default::default()
            })
        }
    }
    for pressure in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = FileStore::try_new(root.path()).unwrap();
        let tools = ContextTools::default();
        let model = Review {
            pressure,
            turn: AtomicUsize::new(0),
            summaries: AtomicUsize::new(0),
        };
        let result = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: None,
            events: &NoEvents,
            budget: Budget::try_new(BudgetData {
                history_messages: 6,
                ..Default::default()
            })
            .unwrap(),
            system: "help".into(),
        })
        .unwrap()
        .run(
            RunInput::try_prompt(scope(), "Compare pages").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(model.summaries.load(Ordering::SeqCst), 1);
        assert_eq!(tools.0.load(Ordering::SeqCst), 2);
        let reopened = FileStore::try_new(root.path()).unwrap();
        let saved = reopened
            .load(&scope().key().unwrap())
            .await
            .unwrap()
            .unwrap();
        saved.validate().unwrap();
        assert_eq!(
            delivered(&saved),
            if pressure { vec![] } else { vec!["r2"] }
        );
    }
}

// Independent operation model: only round, waiting state, delivered FIFO and
// body count. The SUT is the public Engine and reopened on-disk FileStore.
#[derive(Clone, Copy, Debug)]
enum Command {
    Start,
    Settle,
    Reopen,
    BadToken,
    Cancel,
    Resume,
}
async fn history(commands: Vec<Command>) {
    let dir = tempfile::tempdir().unwrap();
    let mut store = FileStore::try_new(dir.path()).unwrap();
    let tools = ContextTools::default();
    let mut round = 0usize;
    let mut waiting = false;
    let mut expected = vec![];
    let mut bodies = 0;
    let mut last_local = None;
    for op in std::iter::once(Command::Start).chain(commands) {
        match op {
            Command::Start if !waiting => {
                round += 1;
                bodies += 2;
                waiting = true;
                let result = engine(&tools, &store)
                    .run(
                        RunInput::try_prompt(scope(), format!("round {round}")).unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(result.termination, Termination::LocalToolPending);
            }
            Command::Settle if waiting => {
                let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                let pending = cp.pending.values().next().unwrap();
                let PendingState::Local { token } = &pending.state else {
                    panic!("local pending")
                };
                let mut input = resume();
                input.local_result = Some(
                    LocalResult::try_new(LocalResultData {
                        call_id: pending.call.id.clone(),
                        token: token.clone(),
                        result: ToolResult::text("local done")
                            .try_with_contexts(vec![context(&format!("{round}-c"))])
                            .unwrap(),
                    })
                    .unwrap(),
                );
                last_local = input.local_result.clone();
                let result = engine(&tools, &store)
                    .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
                    .await
                    .unwrap();
                assert_eq!(result.termination, Termination::FinalResponse);
                expected.extend(['a', 'b', 'c'].map(|c| format!("{round}-{c}")));
                waiting = false;
            }
            Command::Reopen => {
                drop(store);
                store = FileStore::try_new(dir.path()).unwrap();
            }
            Command::BadToken => {
                let before = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                let mut input = resume();
                input.local_result = Some(
                    LocalResult::try_new(LocalResultData {
                        call_id: format!("{round}-c"),
                        token: digest("wrong"),
                        result: ToolResult::text("bad")
                            .try_with_contexts(vec![context("never")])
                            .unwrap(),
                    })
                    .unwrap(),
                );
                assert!(
                    engine(&tools, &store)
                        .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
                        .await
                        .is_err()
                );
                let after = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                assert_eq!(before.messages, after.messages);
            }
            Command::Cancel => {
                let cancel = CancellationToken::new();
                cancel.cancel();
                let _ = engine(&tools, &store)
                    .run(RunInput::try_new(resume()).unwrap(), cancel)
                    .await;
            }
            Command::Resume => {
                let result = engine(&tools, &store)
                    .run(
                        RunInput::try_new(resume()).unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    result.termination,
                    if waiting {
                        Termination::LocalToolPending
                    } else {
                        Termination::FinalResponse
                    }
                );
            }
            Command::Start => {
                let before = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                assert!(
                    engine(&tools, &store)
                        .run(
                            RunInput::try_prompt(scope(), "round 999").unwrap(),
                            CancellationToken::new()
                        )
                        .await
                        .is_err()
                );
                assert_eq!(
                    store
                        .load(&scope().key().unwrap())
                        .await
                        .unwrap()
                        .unwrap()
                        .messages,
                    before.messages
                );
            }
            Command::Settle => {
                let before = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
                let mut input = resume();
                input.local_result = last_local.clone();
                assert!(input.local_result.is_some(), "idle follows a settled round");
                assert!(
                    engine(&tools, &store)
                        .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
                        .await
                        .is_err()
                );
                assert_eq!(
                    store
                        .load(&scope().key().unwrap())
                        .await
                        .unwrap()
                        .unwrap()
                        .messages,
                    before.messages
                );
            }
        }
        let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        assert_eq!(delivered(&cp), expected);
        assert_eq!(cp.pending.len(), usize::from(waiting));
        assert_eq!(
            cp.queued_tool_contexts
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>(),
            if waiting {
                vec![format!("{round}-a"), format!("{round}-b")]
            } else {
                vec![]
            }
        );
        assert_eq!(
            tools.0.load(Ordering::SeqCst),
            bodies,
            "context-bearing reads must bypass cache"
        );
        validate_messages(&cp.messages, waiting).unwrap();
        let mut repaired = cp.clone();
        assert_eq!(repaired.repair_interrupted_tools(), 0);
        assert_eq!(delivered(&repaired), expected);
    }
}
#[tokio::test]
async fn local_batch_roundtrip_rejects_replay_and_preserves_fifo() {
    history(vec![
        Command::Reopen,
        Command::BadToken,
        Command::Resume,
        Command::Cancel,
        Command::Reopen,
        Command::Settle,
        Command::Settle,
        Command::Reopen,
        Command::Start,
        Command::Settle,
        Command::Reopen,
    ])
    .await;
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn durable_context_histories(commands in prop::collection::vec(prop_oneof![Just(Command::Start),Just(Command::Settle),Just(Command::Reopen),Just(Command::BadToken),Just(Command::Cancel),Just(Command::Resume)],1..21)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(history(commands));
    }
}

#[test]
fn context_bounds_and_legacy_checkpoint_defaults_are_checked() {
    let old = serde_json::to_value(Checkpoint::default()).unwrap();
    assert!(old.get("queued_tool_contexts").is_none());
    assert!(
        serde_json::from_value::<Checkpoint>(old)
            .unwrap()
            .queued_tool_contexts
            .is_empty()
    );
    let mut data = context("x").into_data();
    data.content = vec![json!({"type":"text","text":"a".repeat(2_000_000)})];
    assert!(ToolContext::try_new(data).is_err());
    let mut deep = json!(0);
    for _ in 0..66 {
        deep = json!([deep]);
    }
    let mut data = context("x").into_data();
    data.source["extension"] = deep;
    assert!(ToolContext::try_new(data).is_err());
    let mut data = context("x").into_data();
    data.content = vec![json!({"type":"text","text":"a".repeat(1_100_000)})];
    let large = ToolContext::try_new(data).unwrap();
    assert!(
        ToolResult::text("")
            .try_with_contexts(vec![large.clone(), large])
            .is_err()
    );
}
#[test]
fn pruning_preserves_native_values_and_contexts() {
    let contextual = ToolResult::text("a".repeat(10_000))
        .try_with_contexts(vec![context("notice")])
        .unwrap();
    let native = ToolResult::try_new(ToolResultData {
        value: Some(json!(42)),
        ..ToolResult::text("b".repeat(10_000)).into_data()
    })
    .unwrap();
    let mut messages = vec![
        Message::try_new(MessageData::Tool {
            call_id: "contextual".into(),
            read_only: true,
            result: contextual.clone(),
        })
        .expect("valid message"),
        Message::try_new(MessageData::Tool {
            call_id: "native".into(),
            read_only: true,
            result: native.clone(),
        })
        .expect("valid message"),
        Message::try_new(MessageData::Tool {
            call_id: "plain".into(),
            read_only: true,
            result: ToolResult::text("c".repeat(30_000)),
        })
        .expect("valid message"),
    ];
    messages.extend((0..4).map(|_| {
        Message::try_new(MessageData::User {
            text: "tail".into(),
        })
        .expect("valid message")
    }));
    assert!(prune_results(&mut messages, &Budget::default()) > 0);
    assert!(matches!(messages[0].as_ref(),MessageData::Tool {result,..} if result==&contextual));
    assert!(matches!(messages[1].as_ref(),MessageData::Tool {result,..} if result==&native));
}

struct LargeTools(bool);
#[async_trait]
impl Toolbox for LargeTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        ContextTools::default().catalog().await
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        if self.0 {
            let mut data = context(&call.id).into_data();
            data.content = vec![json!({"type":"text","text":"context".repeat(30_000)})];
            ToolResult::text("small body").try_with_contexts(vec![ToolContext::try_new(data)?])
        } else {
            ToolResult::text("large".repeat(30_000)).try_with_contexts(vec![context(&call.id)])
        }
    }
}
#[tokio::test]
async fn oversized_tool_output_keeps_separate_contexts() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let result = engine(&LargeTools(false), &store)
        .run(
            RunInput::try_prompt(scope(), "round 1").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::LocalToolPending);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        cp.queued_tool_contexts,
        vec![context("1-a"), context("1-b")]
    );
    assert!(
        cp.messages
            .iter()
            .filter_map(|m| match m.as_ref() {
                MessageData::Tool { result, .. } => Some(result),
                _ => None,
            })
            .all(|r| r.is_error && r.text_content().starts_with("TOOL_OUTPUT_TOO_LARGE"))
    );
}

struct MutationScript;
#[async_trait]
impl Model for MutationScript {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let issued = request
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(),MessageData::Assistant {calls,..} if !calls.is_empty()));
        ModelResponse::try_new(ModelResponseData {
            text: if issued { "done".into() } else { String::new() },
            calls: if issued {
                vec![]
            } else {
                vec![
                    ToolCall::try_call("write", "write", json!({}))?,
                    ToolCall::try_call("local", "local", json!({}))?,
                ]
            },
            ..Default::default()
        })
    }
}
struct MutationTools;
#[async_trait]
impl Toolbox for MutationTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut tools = ContextTools::default().catalog().await?;
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
        write.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "read".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/ok".into(), json!(true))]),
            })?,
        };
        tools.push(ToolSpec::try_new(write)?);
        Ok(tools)
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"ok":true})),
            ..ToolResult::text("done").into_data()
        })?
        .try_with_contexts(vec![context(if call.name == "write" {
            "write"
        } else {
            "verify"
        })])
    }
}
#[tokio::test]
async fn verification_context_waits_for_pending_batch_and_survives_reopen() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    fn run(store: &dyn CheckpointStore) -> Engine<'_> {
        Engine::try_new(EngineOptions {
            model: &MutationScript,
            tools: &MutationTools,
            store,
            skills: None,
            events: &NoEvents,
            budget: Budget::default(),
            system: "help".into(),
        })
        .unwrap()
    }
    let first = run(&store)
        .run(
            RunInput::try_prompt(scope(), "write and hand off").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(first.termination, Termination::LocalToolPending);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        cp.queued_tool_contexts,
        vec![context("write"), context("verify")]
    );
    assert!(cp.verifications.is_empty());
    assert!(delivered(&cp).is_empty());
    let PendingState::Local { token } = &cp.pending["local"].state else {
        panic!()
    };
    let mut input = resume();
    input.local_result = Some(
        LocalResult::try_new(LocalResultData {
            call_id: "local".into(),
            token: token.clone(),
            result: ToolResult::text("local")
                .try_with_contexts(vec![context("local")])
                .unwrap(),
        })
        .unwrap(),
    );
    drop(store);
    let reopened = FileStore::try_new(root.path()).unwrap();
    let result = run(&reopened)
        .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    let cp = reopened
        .load(&scope().key().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(delivered(&cp), vec!["write", "verify", "local"]);
    validate_messages(&cp.messages, false).unwrap();
}

#[tokio::test]
async fn separate_context_size_does_not_consume_tool_presentation_budget() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let result = engine(&LargeTools(true), &store)
        .run(
            RunInput::try_prompt(scope(), "round 1").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::LocalToolPending);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(cp.queued_tool_contexts.len(), 2);
    assert!(
        cp.messages
            .iter()
            .filter_map(|m| match m.as_ref() {
                MessageData::Tool { result, .. } => Some(result),
                _ => None,
            })
            .all(|r| !r.is_error && r.text_content() == "small body")
    );
}
