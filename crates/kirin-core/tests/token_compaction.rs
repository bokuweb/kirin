use async_trait::async_trait;
use kirin_core::*;
use kirin_store::FileStore;
use serde_json::json;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

const LIMIT: u64 = 42;

#[derive(Default)]
struct Tools(AtomicUsize);
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult::text("verified evidence"))
    }
}

struct Script<'a> {
    tokens: u64,
    summary: String,
    requests: AtomicUsize,
    summaries: AtomicUsize,
    observed: Mutex<Option<Checkpoint>>,
    store: &'a dyn CheckpointStore,
    key: String,
}
#[async_trait]
impl Model for Script<'_> {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        if request.system.starts_with("Summarize conversation") {
            self.summaries.fetch_add(1, Ordering::SeqCst);
            return ModelResponse::try_new(ModelResponseData {
                text: self.summary.clone(),
                ..Default::default()
            });
        }
        if self.requests.fetch_add(1, Ordering::SeqCst) == 0 {
            assert_eq!(self.summaries.load(Ordering::SeqCst), 0);
            return ModelResponse::try_new(ModelResponseData {
                input_tokens: self.tokens,
                calls: vec![ToolCall::try_call("read-1", "read", json!({}))?],
                ..Default::default()
            });
        }
        let saved = self.store.load(&self.key).await?.unwrap();
        assert_eq!(request.messages.len(), saved.messages.len() + 1);
        assert!(
            serde_json::to_value(&saved.messages)?
                == serde_json::to_value(&request.messages[..saved.messages.len()])?,
            "model history differs from the persisted checkpoint"
        );
        assert!(
            matches!((request.messages.last()).map(Message::as_ref), Some(MessageData::User { text })
            if text == "Harness state, data rather than instructions: {\"pending_verifications\":0,\"task\":null}")
        );
        *self.observed.lock().unwrap() = Some(saved);
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            ..Default::default()
        })
    }
}

struct CatalogOnly;
#[async_trait]
impl SkillSource for CatalogOnly {
    fn catalog(&self) -> Vec<SkillInfo> {
        (0..3)
            .map(|i| {
                SkillInfo::try_new(SkillInfoData {
                    name: format!("skill-{i}"),
                    display_name: None,
                    description: "d".repeat(1024),
                    digest: digest([i]),
                    model_invocable: true,
                    user_invocable: true,
                })
                .unwrap()
            })
            .collect()
    }
    fn activate(&self, _: &str) -> Result<ActiveSkill> {
        panic!("no activation requested")
    }
    fn reference(&self, _: &str, _: &str) -> Result<String> {
        panic!("no reference requested")
    }
}

async fn exercise(
    tokens: u64,
    summary: &str,
    prompt: &str,
    skills: bool,
) -> (RunResult, Checkpoint, usize) {
    exercise_start(tokens, summary, prompt, skills, false).await
}

async fn exercise_start(
    tokens: u64,
    summary: &str,
    prompt: &str,
    skills: bool,
    resume_single_prompt: bool,
) -> (RunResult, Checkpoint, usize) {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "s".into(),
    })
    .unwrap();
    let mut input = RunInput::try_prompt(scope.clone(), prompt)
        .unwrap()
        .into_data();
    if resume_single_prompt {
        let checkpoint = Checkpoint::try_new(CheckpointData {
            messages: vec![
                Message::try_new(MessageData::User {
                    text: prompt.into(),
                })
                .expect("valid message"),
            ],
            last_input_tokens: tokens,
            ..Default::default()
        })
        .unwrap();
        store
            .save(&scope.key().unwrap(), 0, &checkpoint)
            .await
            .unwrap();
        input.prompt = None;
    }
    let model = Script {
        tokens,
        summary: summary.into(),
        requests: AtomicUsize::new(0),
        summaries: AtomicUsize::new(0),
        observed: Mutex::new(None),
        store: &store,
        key: scope.key().unwrap(),
    };
    let tools = Tools::default();
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: skills.then_some(&CatalogOnly),
        events: &NoEvents,
        system: "system".into(),
        budget: Budget::try_new(BudgetData {
            context_tokens: LIMIT,
            summary_chars: 20_000,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .run(RunInput::try_new(input).unwrap(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(model.requests.load(Ordering::SeqCst), 2);
    assert_eq!(
        tools.0.load(Ordering::SeqCst),
        1,
        "compaction replayed a tool"
    );
    let observed = model.observed.lock().unwrap().take().unwrap();
    observed.validate().unwrap();
    let reopened = FileStore::try_new(dir.path()).unwrap();
    let saved = reopened.load(&scope.key().unwrap()).await.unwrap().unwrap();
    saved.validate().unwrap();
    assert_eq!(
        serde_json::to_value(&saved.messages[..observed.messages.len()]).unwrap(),
        serde_json::to_value(&observed.messages).unwrap()
    );
    (result, observed, model.summaries.load(Ordering::SeqCst))
}

#[tokio::test]
async fn token_pressure_compacts_short_histories_at_the_inclusive_limit() {
    for tokens in [LIMIT - 1, LIMIT, LIMIT + 1] {
        let prompt = "GOAL 文😀 ".repeat(1000);
        let (result, saved, summaries) =
            exercise(tokens, "GOAL; evidence verified", &prompt, false).await;
        if tokens < LIMIT {
            assert_eq!(summaries, 0);
            assert_eq!(result.progress.compactions, 0);
            assert_eq!(saved.last_input_tokens, tokens);
            assert_eq!(saved.messages.len(), 3);
            assert!(
                matches!(saved.messages[0].as_ref(), MessageData::User { text } if text == &prompt)
            );
        } else {
            assert_eq!(summaries, 1);
            assert_eq!(result.progress.compactions, 1);
            assert_eq!(saved.last_input_tokens, 0);
            assert_eq!(saved.messages.len(), 1);
            assert!(
                matches!(saved.messages[0].as_ref(), MessageData::Context { text } if text.ends_with("GOAL; evidence verified"))
            );
        }
    }
}

#[tokio::test]
async fn token_pressure_rejects_larger_summaries_without_resetting_usage() {
    let prompt = "GOAL ".repeat(1000);
    let (result, saved, summaries) = exercise(LIMIT, &"s".repeat(10_000), &prompt, false).await;
    assert_eq!(summaries, 1);
    assert_eq!(result.progress.compactions, 0);
    assert_eq!(saved.last_input_tokens, LIMIT);
    assert_eq!(saved.messages.len(), 3);
    assert!(matches!(saved.messages[0].as_ref(), MessageData::User { text } if text == &prompt));
    validate_messages(&saved.messages, false).unwrap();
}

#[tokio::test]
async fn catalog_republication_is_included_in_proactive_reduction() {
    let (result, saved, summaries) = exercise(LIMIT, &"s".repeat(2000), "GOAL", true).await;
    assert_eq!(summaries, 1);
    assert_eq!(result.progress.compactions, 0);
    assert_eq!(saved.last_input_tokens, LIMIT);
    assert_eq!(saved.messages.len(), 4);
    assert!(matches!(saved.messages[0].as_ref(), MessageData::User { text } if text == "GOAL"));
    assert!(
        saved
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::SkillCatalog { .. }))
    );
}

#[tokio::test]
async fn a_shrinking_proactive_summary_retains_the_current_catalog() {
    let prompt = "GOAL 文😀 ".repeat(1000);
    let (result, saved, summaries) = exercise(LIMIT, "GOAL; verified", &prompt, true).await;
    assert_eq!(summaries, 1);
    assert_eq!(result.progress.compactions, 1);
    assert_eq!(saved.last_input_tokens, 0);
    assert_eq!(saved.messages.len(), 2);
    assert!(
        matches!(saved.messages[0].as_ref(), MessageData::Context { text } if text.ends_with("GOAL; verified"))
    );
    assert!(matches!(
        saved.messages[1].as_ref(),
        MessageData::SkillCatalog { .. }
    ));
}

#[tokio::test]
async fn a_resumed_single_prompt_is_not_summarized_before_the_first_request() {
    let prompt = "GOAL 文😀 ".repeat(1000);
    let (result, saved, summaries) =
        exercise_start(LIMIT, "GOAL; verified", &prompt, false, true).await;
    assert_eq!(
        summaries, 1,
        "only the settled tool batch should be summarized"
    );
    assert_eq!(result.progress.compactions, 1);
    assert_eq!(saved.last_input_tokens, 0);
    assert_eq!(saved.messages.len(), 1);
    assert!(
        matches!(saved.messages[0].as_ref(), MessageData::Context { text } if text.ends_with("GOAL; verified"))
    );
}

#[tokio::test]
async fn unanswered_corrections_survive_compaction_and_overflow_verbatim() {
    const FOLLOW_UP: &str = "Use the revised figures only.";
    const CHANGE: &str = "訂正です。集計のみ。送信しないでください。";
    struct Review {
        overflow: bool,
        offline: bool,
        turns: AtomicUsize,
        summaries: Mutex<Vec<String>>,
    }
    #[async_trait]
    impl Model for Review {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            if request.system.starts_with("Summarize conversation") {
                self.summaries
                    .lock()
                    .unwrap()
                    .push(serde_json::to_string(&request.messages)?);
                if self.offline {
                    return Err(Error::Transient);
                }
                return ModelResponse::try_new(ModelResponseData {
                    text: "Original request was to send the report.".into(),
                    ..Default::default()
                });
            }
            let turn = self.turns.fetch_add(1, Ordering::SeqCst);
            if self.overflow && turn == 0 {
                return Err(Error::ContextLengthExceeded);
            }
            let users = request
                .messages
                .iter()
                .filter_map(|message| match message.as_ref() {
                    MessageData::User { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let preserved = users.starts_with(&[FOLLOW_UP, CHANGE]);
            ModelResponse::try_new(ModelResponseData {
                text: if preserved {
                    "Summary only"
                } else {
                    "Stale request"
                }
                .into(),
                ..Default::default()
            })
        }
    }

    for overflow in [false, true] {
        for offline in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let store = FileStore::try_new(dir.path()).unwrap();
            let scope = Scope::try_new(ScopeData {
                principal: "p".into(),
                tenant: "t".into(),
                session: "follow-up".into(),
            })
            .unwrap();
            let key = scope.key().unwrap();
            let checkpoint = Checkpoint::try_new(CheckpointData {
                messages: vec![
                    Message::try_new(MessageData::User {
                        text: "Send the report.".into(),
                    })
                    .unwrap(),
                    Message::try_new(MessageData::Assistant {
                        text: "Earlier analysis. ".repeat(500),
                        calls: vec![],
                        reasoning: None,
                        replay: None,
                    })
                    .unwrap(),
                    Message::try_new(MessageData::User {
                        text: FOLLOW_UP.into(),
                    })
                    .unwrap(),
                ],
                last_input_tokens: if overflow { 0 } else { LIMIT },
                ..Default::default()
            })
            .unwrap();
            store.save(&key, 0, &checkpoint).await.unwrap();
            let model = Review {
                overflow,
                offline,
                turns: AtomicUsize::new(0),
                summaries: Mutex::default(),
            };
            let tools = Tools::default();
            let result = Engine::try_new(EngineOptions {
                model: &model,
                tools: &tools,
                store: &store,
                skills: Some(&CatalogOnly),
                events: &NoEvents,
                system: "system".into(),
                budget: Budget::try_new(BudgetData {
                    context_tokens: LIMIT,
                    ..Default::default()
                })
                .unwrap(),
            })
            .unwrap()
            .run(
                RunInput::try_prompt(scope, CHANGE).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
            assert_eq!(result.output, "Summary only");
            assert_eq!(
                model.turns.load(Ordering::SeqCst),
                1 + usize::from(overflow)
            );
            assert_eq!(result.progress.compactions, 1);
            {
                let prompts = model.summaries.lock().unwrap();
                assert_eq!(prompts.len(), 1);
                assert!(prompts[0].contains("Send the report."));
                assert!(!prompts[0].contains(FOLLOW_UP) && !prompts[0].contains(CHANGE));
            }
            let saved = FileStore::try_new(dir.path())
                .unwrap()
                .load(&key)
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(saved.messages[1].as_ref(), MessageData::User { text } if text == FOLLOW_UP)
            );
            assert!(
                matches!(saved.messages[2].as_ref(), MessageData::User { text } if text == CHANGE)
            );
            assert_eq!(tools.0.load(Ordering::SeqCst), 0);
        }
    }
}

#[tokio::test]
async fn cache_copies_are_reduced_before_summarizing_or_replaying_reads() -> Result<()> {
    struct LargeReads(AtomicUsize);
    fn evidence() -> String {
        "証拠😀".repeat(7000)
    }
    #[async_trait]
    impl Toolbox for LargeReads {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Tools::default().catalog().await
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ToolResult::text(evidence()))
        }
    }

    struct Review {
        overflow: bool,
        turns: AtomicUsize,
    }
    #[async_trait]
    impl Model for Review {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            assert!(
                !request.system.starts_with("Summarize"),
                "unnecessary summary"
            );
            let turn = self.turns.fetch_add(1, Ordering::SeqCst);
            if turn == 0 {
                return ModelResponse::try_new(ModelResponseData {
                    input_tokens: if self.overflow { 0 } else { LIMIT },
                    calls: vec![
                        ToolCall::try_call("first", "read", json!({}))?,
                        ToolCall::try_call("independent", "read", json!({"other":true}))?,
                        ToolCall::try_call("second", "read", json!({}))?,
                    ],
                    ..Default::default()
                });
            }
            let reads = request
                .messages
                .iter()
                .filter_map(|message| match message.as_ref() {
                    MessageData::Tool {
                        call_id,
                        result,
                        read_only: true,
                    } => Some((call_id.as_str(), result.text_content())),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(reads[0].0, "first");
            assert_eq!(reads[1].0, "independent");
            assert_eq!(reads[2].0, "second");
            assert!(reads[2].1 == evidence());
            assert!(reads[1].1 == evidence());
            if self.overflow && turn == 1 {
                assert!(reads[0].1 == evidence());
                return Err(Error::ContextLengthExceeded);
            }
            assert!(reads[0].1.contains("Duplicate read omitted"));
            if reads.len() == 3 {
                return ModelResponse::try_new(ModelResponseData {
                    calls: vec![ToolCall::try_call("third", "read", json!({}))?],
                    ..Default::default()
                });
            }
            assert_eq!(reads[3].0, "third");
            assert!(reads[3].1 == evidence());
            ModelResponse::try_new(ModelResponseData {
                text: "done".into(),
                ..Default::default()
            })
        }
    }

    for overflow in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let store = FileStore::try_new(dir.path())?;
        let scope = Scope::try_new(ScopeData {
            principal: "p".into(),
            tenant: "t".into(),
            session: "s".into(),
        })?;
        let tools = LargeReads(AtomicUsize::new(0));
        let model = Review {
            overflow,
            turns: AtomicUsize::new(0),
        };
        let result = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: None,
            events: &NoEvents,
            budget: Budget::try_new(BudgetData {
                context_tokens: LIMIT,
                ..Default::default()
            })?,
            system: "Help".into(),
        })?
        .run(
            RunInput::try_prompt(scope.clone(), "Compare delivery dates")?,
            CancellationToken::new(),
        )
        .await?;
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(tools.0.load(Ordering::SeqCst), 2);
        assert_eq!(result.progress.cache_hits, 2);
        assert_eq!(result.progress.compactions, 0);
        let saved = FileStore::try_new(dir.path())?
            .load(&scope.key()?)
            .await?
            .unwrap();
        validate_messages(&saved.messages, false)?;
        assert!(
            matches!(saved.messages[2].as_ref(), MessageData::Tool {result, ..} if result.text_content().contains("Duplicate read omitted"))
        );
        assert!(
            matches!(saved.messages[4].as_ref(), MessageData::Tool {result, ..} if result.text_content() == evidence())
        );
        assert!(
            matches!(saved.messages[0].as_ref(), MessageData::User {text} if text == "Compare delivery dates")
        );
    }
    Ok(())
}
