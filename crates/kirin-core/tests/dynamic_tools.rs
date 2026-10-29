use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct ChangingTools {
    generation: AtomicUsize,
    executions: AtomicUsize,
    approval: bool,
}
#[async_trait]
impl Toolbox for ChangingTools {
    fn instructions(&self) -> Result<String> {
        Ok(format!(
            "literal guidance generation {} {{value}}",
            self.generation.load(Ordering::SeqCst)
        ))
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let version = self.generation.load(Ordering::SeqCst);
        let read = ToolSpec::try_read("read", json!({"type":"object"}))?;
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
        write.description = format!("write generation {version}");
        write.policy = ToolPolicy::Mutation {
            approval: self.approval,
            verification: Verification::try_new(VerificationData {
                tool: "read".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/value".into(), json!(1))]),
            })?,
        };
        let mut result = vec![read, ToolSpec::try_new(write)?];
        if version > 0 {
            result.push(ToolSpec::try_read("added", json!({"type":"object"}))?);
        }
        Ok(result)
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        self.generation.store(1, Ordering::SeqCst);
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":1})),
            ..ToolResult::text("ok").into_data()
        })
    }
}
struct ChangingModel<'a> {
    tools: &'a ChangingTools,
    turn: AtomicUsize,
    change_during_request: bool,
    change_after_checkpoint: bool,
}
#[async_trait]
impl Model for ChangingModel<'_> {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let turn = self.turn.fetch_add(1, Ordering::SeqCst);
        if turn == 0 {
            assert!(request.system.contains("generation 0 {value}"));
            assert!(!request.tools.iter().any(|tool| tool.name == "added"));
            if self.change_during_request {
                self.tools.generation.store(1, Ordering::SeqCst);
            }
            ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call(
                    "one",
                    if self.change_during_request || self.change_after_checkpoint {
                        "write"
                    } else {
                        "read"
                    },
                    json!({}),
                )?],
                ..Default::default()
            })
        } else {
            assert!(request.system.contains("generation 1 {value}"));
            assert!(request.tools.iter().any(|tool| tool.name == "added"));
            if self.change_during_request || self.change_after_checkpoint {
                assert!(request.messages.iter().any(|message| matches!(message.as_ref(), MessageData::Tool { result, .. } if result.is_error && result.text_content().contains("TOOL_DEFINITION_CHANGED"))));
            }
            ModelResponse::try_new(ModelResponseData {
                text: "done".into(),
                ..Default::default()
            })
        }
    }
}
struct ChangesOnStart<'a> {
    tools: &'a ChangingTools,
    enabled: bool,
}
impl EventSink for ChangesOnStart<'_> {
    fn emit(&self, event: Event) {
        if self.enabled && event.kind == "tool_started" {
            self.tools.generation.store(1, Ordering::SeqCst);
        }
    }
}
async fn run(change_during_request: bool, change_after_checkpoint: bool) {
    let tools = ChangingTools::default();
    let model = ChangingModel {
        tools: &tools,
        turn: AtomicUsize::new(0),
        change_during_request,
        change_after_checkpoint,
    };
    let events = ChangesOnStart {
        tools: &tools,
        enabled: change_after_checkpoint,
    };
    let store = MemoryStore::default();
    let scope = Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "tenant".into(),
        session: "dynamic".into(),
    })
    .unwrap();
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &events,
        system: "Be useful".into(),
        budget: Budget::default(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope.clone(), "work").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(
        tools.executions.load(Ordering::SeqCst),
        usize::from(!change_during_request && !change_after_checkpoint)
    );
    assert_eq!(result.progress.mutations, 0);
    assert!(
        store
            .load(&scope.key().unwrap())
            .await
            .unwrap()
            .unwrap()
            .verifications
            .is_empty()
    );
}
#[tokio::test]
async fn each_model_step_observes_current_tools_and_literal_guidance() {
    run(false, false).await;
}
#[tokio::test]
async fn a_changed_definition_cannot_dispatch_an_old_mutation_or_create_a_verification_obligation()
{
    run(true, false).await;
}
#[tokio::test]
async fn a_change_after_the_started_checkpoint_cannot_leave_a_phantom_mutation() {
    run(false, true).await;
}

struct ReadTwice(AtomicUsize);
#[async_trait]
impl Model for ReadTwice {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let turn = self.0.fetch_add(1, Ordering::SeqCst);
        ModelResponse::try_new(if turn < 2 {
            ModelResponseData {
                calls: vec![ToolCall::try_call(
                    &format!("read{turn}"),
                    "read",
                    json!({}),
                )?],
                ..Default::default()
            }
        } else {
            ModelResponseData {
                text: "done".into(),
                ..Default::default()
            }
        })
    }
}
#[tokio::test]
async fn a_catalog_change_invalidates_cached_reads_before_the_next_step() {
    let tools = ChangingTools::default();
    let model = ReadTwice(AtomicUsize::new(0));
    let store = MemoryStore::default();
    let scope = Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "tenant".into(),
        session: "cache".into(),
    })
    .unwrap();
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        system: "Be useful".into(),
        budget: Budget::default(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope, "work").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.cache_hits, 0);
    assert_eq!(tools.executions.load(Ordering::SeqCst), 2);
}

struct LatestModel;
#[async_trait]
impl Model for LatestModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        assert!(request.system.contains("generation 1 {value}"));
        assert!(request.tools.iter().any(|tool| tool.name == "added"));
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            ..Default::default()
        })
    }
}
struct ChangesOnCheckpoint<'a>(&'a ChangingTools);
impl EventSink for ChangesOnCheckpoint<'_> {
    fn emit(&self, event: Event) {
        if event.kind == "checkpoint_committed" {
            self.0.generation.store(1, Ordering::SeqCst);
        }
    }
}
#[tokio::test]
async fn the_first_model_step_refreshes_tools_after_initial_checkpoint_work() {
    let tools = ChangingTools::default();
    let store = MemoryStore::default();
    let events = ChangesOnCheckpoint(&tools);
    let scope = Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "tenant".into(),
        session: "initial-refresh".into(),
    })
    .unwrap();
    let result = Engine::try_new(EngineOptions {
        model: &LatestModel,
        tools: &tools,
        store: &store,
        skills: None,
        events: &events,
        system: "Be useful".into(),
        budget: Budget::default(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope, "work").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 1);
}

struct ResumedModel(AtomicUsize);
#[async_trait]
impl Model for ResumedModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call("write", "write", json!({}))?],
                ..Default::default()
            })
        } else {
            LatestModel
                .complete(request, CancellationToken::new())
                .await
        }
    }
}
#[tokio::test]
async fn the_first_resumed_model_step_observes_changes_from_the_approved_call() {
    let tools = ChangingTools {
        approval: true,
        ..Default::default()
    };
    let model = ResumedModel(AtomicUsize::new(0));
    let store = MemoryStore::default();
    let scope = Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "tenant".into(),
        session: "resume-refresh".into(),
    })
    .unwrap();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store: &store,
        skills: None,
        events: &NoEvents,
        system: "Be useful".into(),
        budget: Budget::default(),
    })
    .unwrap();
    let input = RunInput::try_prompt(scope, "work").unwrap();
    let pending = engine
        .run(input.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(pending.termination, Termination::ApprovalPending);
    let PendingState::Approval { intent } = &pending.pending[0].state else {
        panic!("expected approval");
    };
    let mut resume = input.into_data();
    resume.prompt = None;
    resume.approved.insert(intent.clone());
    let result = engine
        .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.mutations, 1);
    assert_eq!(result.progress.model_turns, 1);
    assert_eq!(tools.executions.load(Ordering::SeqCst), 2);
}

struct EpochTools {
    epoch: AtomicUsize,
    calls: AtomicUsize,
    change_during_execution: bool,
}
#[async_trait]
impl Toolbox for EpochTools {
    fn cache_epoch(&self) -> Result<u64> {
        Ok(self.epoch.load(Ordering::SeqCst) as u64)
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![ToolSpec::try_read("read", json!({"type":"object"}))?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        let value = self.epoch.load(Ordering::SeqCst);
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 && self.change_during_execution {
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
        Ok(ToolResult::text(value.to_string()))
    }
}
struct EpochModel<'a> {
    tools: &'a EpochTools,
    turn: AtomicUsize,
}
#[async_trait]
impl Model for EpochModel<'_> {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let turn = self.turn.fetch_add(1, Ordering::SeqCst);
        if turn > 0 {
            let result = request
                .messages
                .iter()
                .rev()
                .find_map(|message| {
                    if let MessageData::Tool { result, .. } = message.as_ref() {
                        Some(result)
                    } else {
                        None
                    }
                })
                .unwrap();
            let expected = usize::from(if self.tools.change_during_execution {
                turn > 1
            } else {
                turn > 2
            });
            assert_eq!(result.text_content(), expected.to_string());
        }
        if turn == 2 && !self.tools.change_during_execution {
            // Same schema, policy, description and instructions; only routing changes.
            self.tools.epoch.store(1, Ordering::SeqCst);
        }
        ModelResponse::try_new(if turn < 4 {
            ModelResponseData {
                calls: vec![ToolCall::try_call(
                    &format!("read{turn}"),
                    "read",
                    json!({}),
                )?],
                ..Default::default()
            }
        } else {
            ModelResponseData {
                text: "done".into(),
                ..Default::default()
            }
        })
    }
}
#[tokio::test]
async fn cache_epochs_invalidate_identical_definitions_without_relabeling_in_flight_results() {
    for change_during_execution in [false, true] {
        let tools = EpochTools {
            epoch: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            change_during_execution,
        };
        let model = EpochModel {
            tools: &tools,
            turn: AtomicUsize::new(0),
        };
        let store = MemoryStore::default();
        let scope = Scope::try_new(ScopeData {
            principal: "user".into(),
            tenant: "tenant".into(),
            session: "epoch".into(),
        })
        .unwrap();
        let result = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &store,
            skills: None,
            events: &NoEvents,
            system: "Be useful".into(),
            budget: Budget::default(),
        })
        .unwrap()
        .run(
            RunInput::try_prompt(scope, "work").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.progress.cache_hits, 2);
        assert_eq!(tools.calls.load(Ordering::SeqCst), 2);
    }
}
