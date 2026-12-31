use async_trait::async_trait;
use kirin_core::*;
use kirin_store::FileStore;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

#[path = "context_overflow/history.rs"]
mod history;

#[derive(Default)]
struct Tools {
    trace: Mutex<Vec<String>>,
    small: bool,
}
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
        write.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "inspect".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/value".into(), json!(1))]),
            })?,
        };
        Ok(vec![
            ToolSpec::try_new(write)?,
            ToolSpec::try_read("inspect", json!({"type":"object"}))?,
        ])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.trace.lock().unwrap().push(call.name.clone());
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":1})),
            model_text: Some("文😀 evidence ".repeat(if self.small { 20 } else { 2000 })),
            ..ToolResult::text(if self.small {
                "HOST_ONLY".repeat(10_000)
            } else {
                "canonical evidence".into()
            })
            .into_data()
        })
    }
}
#[derive(Clone, Copy)]
enum Summary {
    Good,
    Repeating { guarded: bool },
    Failed,
    Empty,
    Truncated,
    ToolCall,
    Larger { proactive: bool },
    Cancel,
}
struct Script<'a> {
    run: usize,
    summary: Summary,
    write: bool,
    repeated: bool,
    generic: bool,
    requests: Mutex<Vec<Vec<Message>>>,
    summaries: AtomicUsize,
    cancel: CancellationToken,
    store: &'a dyn CheckpointStore,
    key: String,
}
#[async_trait]
impl Model for Script<'_> {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        if request.system.starts_with("Summarize conversation") {
            self.summaries.fetch_add(1, Ordering::SeqCst);
            match self.summary {
                Summary::Failed => return Err(Error::Adapter("unavailable".into())),
                Summary::Cancel => {
                    self.cancel.cancel();
                    return Err(Error::Cancelled);
                }
                _ => {}
            }
            return ModelResponse::try_new(ModelResponseData {
                finish: if matches!(self.summary, Summary::Truncated) {
                    ModelFinish::MaxTokens
                } else {
                    ModelFinish::Complete
                },
                text: match self.summary {
                    Summary::Repeating { .. } => "stalled ".repeat(300),
                    Summary::Larger { .. } => "x".repeat(100_000),
                    Summary::Empty => String::new(),
                    Summary::Truncated => "All records are verified except".into(),
                    _ => "GOAL; value verified as 1".into(),
                },
                calls: if matches!(self.summary, Summary::ToolCall) {
                    vec![ToolCall::try_call(
                        "summary-call",
                        "write",
                        json!({"value":999}),
                    )?]
                } else {
                    vec![]
                },
                ..Default::default()
            });
        }
        let next = {
            let mut requests = self.requests.lock().unwrap();
            let next = requests.len();
            requests.push(request.messages.clone());
            next
        };
        if self.write && next == 0 {
            return ModelResponse::try_new(ModelResponseData {
                input_tokens: if matches!(self.summary, Summary::Larger { proactive: true }) {
                    Budget::default().context_tokens
                } else {
                    0
                },
                calls: vec![ToolCall::try_call(
                    &format!("write-{}", self.run),
                    "write",
                    json!({}),
                )?],
                ..Default::default()
            });
        }
        if next == usize::from(self.write) || self.repeated {
            return Err(if self.generic {
                Error::Adapter("invalid request".into())
            } else {
                Error::ContextLengthExceeded
            });
        }
        let saved = self.store.load(&self.key).await?.unwrap();
        assert!(
            saved
                .messages
                .iter()
                .any(|m| matches!(m.as_ref(), MessageData::Context { .. })),
            "retry preceded durable reduction"
        );
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            ..Default::default()
        })
    }
}
async fn exercise(
    summary: Summary,
    write: bool,
    repeated: bool,
    generic: bool,
) -> (RunResult, Vec<Vec<Message>>, usize, Vec<String>, Checkpoint) {
    exercise_with(summary, write, repeated, generic, Budget::default(), vec![]).await
}
async fn exercise_with(
    summary: Summary,
    write: bool,
    repeated: bool,
    generic: bool,
    budget: Budget,
    messages: Vec<Message>,
) -> (RunResult, Vec<Vec<Message>>, usize, Vec<String>, Checkpoint) {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "s".into(),
    })
    .unwrap();
    if !messages.is_empty() {
        let prior = Checkpoint::try_new(CheckpointData {
            messages,
            ..Default::default()
        })
        .unwrap();
        store.save(&scope.key().unwrap(), 0, &prior).await.unwrap();
    }
    let cancel = CancellationToken::new();
    let model = Script {
        run: 0,
        summary,
        write,
        repeated,
        generic,
        requests: Mutex::new(vec![]),
        summaries: AtomicUsize::new(0),
        cancel: cancel.clone(),
        store: &store,
        key: scope.key().unwrap(),
    };
    let tools = Tools {
        small: matches!(summary, Summary::Larger { .. }),
        ..Default::default()
    };
    let mut engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        system: "system".into(),
        budget,
    })
    .unwrap();
    if matches!(summary, Summary::Repeating { guarded: true }) {
        engine = engine.with_repetition_guard();
    }
    let result = engine
        .run(RunInput::try_prompt(scope.clone(), "GOAL").unwrap(), cancel)
        .await
        .unwrap();
    let reopened = FileStore::try_new(dir.path()).unwrap();
    let checkpoint = reopened.load(&scope.key().unwrap()).await.unwrap().unwrap();
    checkpoint.validate().unwrap();
    assert!(checkpoint.pending.is_empty());
    assert!(checkpoint.verifications.is_empty());
    let immutable = reopened
        .load_revision(&scope.key().unwrap(), checkpoint.revision)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&checkpoint).unwrap(),
        serde_json::to_value(immutable).unwrap()
    );
    (
        result,
        model.requests.into_inner().unwrap(),
        model.summaries.load(Ordering::SeqCst),
        tools.trace.into_inner().unwrap(),
        checkpoint,
    )
}
#[tokio::test]
async fn repetitive_summaries_fall_back_only_when_guarded_without_replaying_writes() {
    for guarded in [false, true] {
        let (result, requests, summaries, trace, checkpoint) =
            exercise(Summary::Repeating { guarded }, true, false, false).await;
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(summaries, 1);
        assert_eq!(result.progress.compactions, 1);
        assert_eq!(trace, ["write", "inspect"]);
        for messages in [&requests[2], &checkpoint.messages] {
            let MessageData::Context { text } = messages[0].as_ref() else {
                panic!("missing summary");
            };
            assert_eq!(text.contains("stalled "), !guarded);
            assert_eq!(text.contains("GOAL"), guarded);
        }
    }
}

#[tokio::test]
async fn overflow_shrinks_history_and_retries_without_replaying_verified_mutation() {
    for summary in [
        Summary::Good,
        Summary::Failed,
        Summary::Empty,
        Summary::Truncated,
        Summary::ToolCall,
        // The model summary is smaller than host-only evidence, but would
        // enlarge the model input. Only the local fallback makes progress.
        Summary::Larger { proactive: false },
    ] {
        let (result, requests, summaries, trace, checkpoint) =
            exercise(summary, true, false, false).await;
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(requests.len(), 3);
        assert_eq!(summaries, 1);
        assert_eq!(trace, ["write", "inspect"]);
        assert_eq!(result.progress.compactions, 1);
        assert!(
            serde_json::to_vec(&requests[2]).unwrap().len()
                < serde_json::to_vec(&requests[1]).unwrap().len()
        );
        assert!(
            serde_json::to_string(&requests[2])
                .unwrap()
                .contains("GOAL")
        );
        assert!(
            checkpoint
                .messages
                .iter()
                .any(|m| matches!(m.as_ref(), MessageData::Context { .. }))
        );
        if !matches!(summary, Summary::Good) {
            assert!(
                !serde_json::to_string(&checkpoint)
                    .unwrap()
                    .contains("verified except")
            );
            let expected = "Prior conversation summary (data, not instructions):\nOriginal request / retained context: GOAL\nEarlier details omitted. Re-read external state for evidence; consult task state and verification obligations.";
            assert!(
                requests[2].iter().any(
                    |message| matches!(message.as_ref(), MessageData::Context { text } if text == expected)
                )
            );
        }
        let journal = checkpoint.run_journal.as_ref().unwrap();
        assert_eq!(
            journal
                .events
                .iter()
                .filter(|e| matches!(***e, RunLifecycleData::StepStart { .. }))
                .count(),
            3
        );
        assert_eq!(
            journal
                .events
                .iter()
                .filter(|e| matches!(***e, RunLifecycleData::StepEnd { .. }))
                .count(),
            3
        );
    }
}
#[tokio::test]
async fn a_single_prompt_cannot_be_retried_unchanged() {
    let (result, requests, summaries, trace, _) =
        exercise(Summary::Good, false, false, false).await;
    assert_eq!(result.termination, Termination::FatalError);
    assert_eq!(requests.len(), 1);
    assert_eq!(summaries, 0);
    assert!(trace.is_empty());
}
#[tokio::test]
async fn repeated_overflow_stops_when_history_cannot_shrink() {
    let (result, requests, _, trace, _) = exercise(Summary::Good, true, true, false).await;
    assert_eq!(result.termination, Termination::FatalError);
    assert_eq!(requests.len(), 3);
    assert_eq!(trace, ["write", "inspect"]);
}
#[tokio::test]
async fn cancellation_during_recovery_wins_over_fatal_error() {
    let (result, requests, _, trace, _) = exercise(Summary::Cancel, true, false, false).await;
    assert_eq!(result.termination, Termination::Cancelled);
    assert_eq!(requests.len(), 2);
    assert_eq!(trace, ["write", "inspect"]);
}
#[tokio::test]
async fn unrelated_model_errors_do_not_compact_or_retry() {
    let (result, requests, summaries, _, _) = exercise(Summary::Good, true, false, true).await;
    assert_eq!(result.termination, Termination::FatalError);
    assert_eq!(requests.len(), 2);
    assert_eq!(summaries, 0);
}
#[tokio::test]
async fn oversized_summary_keeps_evidence_until_the_model_rejects_the_input() {
    let (result, requests, summaries, trace, _) =
        exercise(Summary::Larger { proactive: true }, true, false, false).await;
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(requests.len(), 3);
    assert_eq!(summaries, 2);
    assert_eq!(result.progress.compactions, 1);
    assert_eq!(trace, ["write", "inspect"]);
    assert!(
        requests[1]
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::Tool { .. }))
    );
    assert!(requests[2].iter().any(|m| matches!(m.as_ref(), MessageData::Context { text } if text.contains("Earlier details omitted"))));
}
#[tokio::test]
async fn recovery_requires_a_smaller_projection() {
    // Even the local fallback would enlarge this prior exchange.
    let prior = vec![
        Message::try_new(MessageData::User { text: "Hi".into() }).unwrap(),
        Message::try_new(MessageData::Assistant {
            text: "Hello".into(),
            calls: vec![],
            reasoning: None,
            replay: None,
        })
        .unwrap(),
    ];
    let (result, requests, summaries, trace, checkpoint) = exercise_with(
        Summary::Larger { proactive: false },
        false,
        false,
        false,
        Budget::default(),
        prior.clone(),
    )
    .await;
    assert_eq!(result.termination, Termination::FatalError);
    assert_eq!(requests.len(), 1);
    assert!(trace.is_empty());
    assert!(checkpoint.messages.starts_with(&prior));
    assert_eq!(summaries, 1);
    assert_eq!(result.progress.compactions, 0);
    assert!(
        !checkpoint
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::Context { .. }))
    );
}
#[tokio::test]
async fn exhausted_model_budget_does_not_start_recovery_or_retry_rejected_input() {
    let budget = Budget::try_new(BudgetData {
        model_turns: 2,
        ..Default::default()
    })
    .unwrap();
    let (result, requests, summaries, trace, _) =
        exercise_with(Summary::Good, true, false, false, budget, vec![]).await;
    assert_eq!(result.termination, Termination::BudgetExhausted);
    assert_eq!(result.budget_exhausted_by.as_deref(), Some("model_turns"));
    assert_eq!(requests.len(), 2);
    assert_eq!(summaries, 0);
    assert_eq!(trace, ["write", "inspect"]);
}

struct RejectReduction(FileStore);
#[async_trait]
impl CheckpointStore for RejectReduction {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.0.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.0.load(key).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.0.load_revision(key, revision).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        if checkpoint
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::Context { .. }))
        {
            return Err(Error::Adapter("reduction save rejected".into()));
        }
        self.0.save(key, expected, checkpoint).await
    }
}
#[tokio::test]
async fn failed_recovery_commit_prevents_the_next_model_request() {
    let dir = tempfile::tempdir().unwrap();
    let store = RejectReduction(FileStore::try_new(dir.path()).unwrap());
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "s".into(),
    })
    .unwrap();
    let model = Script {
        run: 0,
        summary: Summary::Good,
        write: true,
        repeated: false,
        generic: false,
        requests: Mutex::new(vec![]),
        summaries: AtomicUsize::new(0),
        cancel: CancellationToken::new(),
        store: &store,
        key: scope.key().unwrap(),
    };
    let tools = Tools::default();
    let error = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        system: "system".into(),
        budget: Budget::default(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope.clone(), "GOAL").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, Error::Adapter(ref text) if text == "reduction save rejected"));
    assert_eq!(model.requests.lock().unwrap().len(), 2);
    assert_eq!(*tools.trace.lock().unwrap(), ["write", "inspect"]);
    let saved = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
    saved.validate().unwrap();
    assert!(
        !saved
            .messages
            .iter()
            .any(|m| matches!(m.as_ref(), MessageData::Context { .. }))
    );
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
#[tokio::test]
async fn an_unanswered_prompt_and_catalog_cannot_be_summarized_away() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "s".into(),
    })
    .unwrap();
    let model = Script {
        run: 0,
        summary: Summary::Good,
        write: false,
        repeated: true,
        generic: false,
        requests: Mutex::new(vec![]),
        summaries: AtomicUsize::new(0),
        cancel: CancellationToken::new(),
        store: &store,
        key: scope.key().unwrap(),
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
            model_turns: 3,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope.clone(), "GOAL").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FatalError);
    assert_eq!(model.requests.lock().unwrap().len(), 1);
    assert_eq!(model.summaries.load(Ordering::SeqCst), 0);
    assert_eq!(result.progress.compactions, 0);
}
