use kirin_core::{Error, ToolDenial, ToolFailurePresentation, ToolResult};

#[test]
fn presentations_require_failure_and_keep_the_original_cause() {
    assert!(
        ToolFailurePresentation::try_new(Error::Transient, ToolResult::text("success")).is_err()
    );
    let cause = Error::ToolDenied(ToolDenial::try_new("host policy").unwrap());
    let inner = ToolFailurePresentation::try_new(cause, ToolResult::error("first")).unwrap();
    let outer = ToolFailurePresentation::try_new(
        Error::ToolPresented(Box::new(inner)),
        ToolResult::error("last"),
    )
    .unwrap();
    let error = Error::ToolPresented(Box::new(outer));
    assert!(error.guarantees_no_tool_dispatch());
    assert!(matches!(error.tool_cause(), Error::ToolDenied(_)));
    let (cause, result) = error.into_tool_parts();
    assert!(matches!(cause, Error::ToolDenied(_)));
    assert_eq!(result.unwrap().text_content(), "last");
}

#[test]
fn operational_errors_cannot_gain_no_dispatch_authority_from_a_presentation() {
    for cause in [
        Error::Transient,
        Error::Cancelled,
        Error::Adapter("private".into()),
    ] {
        let error = Error::ToolPresented(Box::new(
            ToolFailurePresentation::try_new(cause, ToolResult::error("public")).unwrap(),
        ));
        assert!(!error.guarantees_no_tool_dispatch());
        assert_eq!(error.into_tool_parts().1.unwrap().text_content(), "public");
    }
}

use async_trait::async_trait;
use kirin_core::*;
use kirin_store::{FileStore, MemoryStore};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

struct PresentedTools {
    mode: u8,
    calls: AtomicUsize,
}
#[async_trait]
impl Toolbox for PresentedTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let read = ToolSpec::try_read("read", json!({"type":"object"}))?;
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
        write.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "read".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/value".into(), json!(1))]),
            })?,
        };
        Ok(vec![read, ToolSpec::try_new(write)?])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        let count = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.mode == 4 && count > 0 {
            return Ok(ToolResult::text("retry succeeded"));
        }
        let cause = match self.mode {
            0 => Error::ToolDenied(ToolDenial::try_new("host")?),
            1 => Error::ToolDefinitionChanged,
            2 => Error::ToolCancelledBeforeDispatch,
            4 => Error::Transient,
            _ => Error::Adapter("PRIVATE".into()),
        };
        // Failed verification reads remain failed; their display cannot supply a
        // matching /value or clear the mutation's durable obligation.
        assert!(call.name == "write" || call.name == "read");
        Err(Error::ToolPresented(Box::new(
            ToolFailurePresentation::try_new(cause, ToolResult::error("final:error"))?,
        )))
    }
}
struct PresentedModel {
    turn: AtomicUsize,
    read: bool,
}
#[async_trait]
impl Model for PresentedModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        if self.turn.fetch_add(1, Ordering::SeqCst) == 0 {
            return ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call(
                    "one",
                    if self.read { "read" } else { "write" },
                    json!({}),
                )?],
                ..Default::default()
            });
        }
        let expected = if self.read && !request.tools.is_empty() {
            "retry succeeded"
        } else {
            "final:error"
        };
        assert!(request.messages.iter().any(|m| matches!(m.as_ref(),MessageData::Tool {result,..} if result.text_content() == expected)));
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            ..Default::default()
        })
    }
}
#[tokio::test(start_paused = true)]
async fn read_retry_deadline_and_call_limit_preserve_the_last_failure() {
    for (work_ms, tool_calls, reason) in [(50, 2, "wall_time"), (1000, 1, "tool_calls")] {
        let tools = PresentedTools {
            mode: 4,
            calls: AtomicUsize::new(0),
        };
        let model = PresentedModel {
            turn: AtomicUsize::new(0),
            read: true,
        };
        let scope = Scope::try_new(ScopeData {
            principal: "user".into(),
            tenant: "tenant".into(),
            session: "retry".into(),
        })
        .unwrap();
        let start = tokio::time::Instant::now();
        let result = Engine::try_new(EngineOptions {
            model: &model,
            tools: &tools,
            store: &MemoryStore::default(),
            skills: None,
            events: &NoEvents,
            system: "work".into(),
            budget: Budget::try_new(BudgetData {
                tool_calls,
                wall_time_ms: work_ms + 100,
                finalization_ms: 100,
                ..Default::default()
            })
            .unwrap(),
        })
        .unwrap()
        .run(
            RunInput::try_prompt(scope, "work").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(tools.calls.into_inner(), 1);
        assert_eq!(result.progress.tool_calls, 1);
        assert_eq!(result.progress.retries, 0);
        assert_eq!(result.budget_exhausted_by.as_deref(), Some(reason));
        assert_eq!(result.output, "done");
        if tool_calls == 1 {
            assert!(start.elapsed().is_zero());
        }
    }
}
async fn engine_case(store: &dyn CheckpointStore, mode: u8) {
    let tools = PresentedTools {
        mode,
        calls: AtomicUsize::new(0),
    };
    let model = PresentedModel {
        turn: AtomicUsize::new(0),
        read: mode == 4,
    };
    let scope = Scope::try_new(ScopeData {
        principal: "user".into(),
        tenant: "tenant".into(),
        session: format!("presented-{mode}"),
    })
    .unwrap();
    let mut budget = Budget::default().into_data();
    budget.model_turns = 3;
    budget.read_retries = 1;
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &tools,
        store,
        skills: None,
        events: &NoEvents,
        system: "work".into(),
        budget: Budget::try_new(budget).unwrap(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope.clone(), "work").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let checkpoint = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
    assert_eq!(result.progress.mutations, u32::from(mode == 3));
    assert_eq!(checkpoint.verifications.len(), usize::from(mode == 3));
    if mode == 4 {
        assert_eq!(result.progress.retries, 1);
        assert_eq!(tools.calls.load(Ordering::SeqCst), 2);
    }
    if mode != 3 {
        assert_eq!(result.termination, Termination::FinalResponse);
    }
}
#[tokio::test]
async fn engine_preserves_cause_for_durable_mutations_and_read_retries() {
    for mode in 0..5 {
        engine_case(&MemoryStore::default(), mode).await;
        let root = tempfile::tempdir().unwrap();
        engine_case(&FileStore::try_new(root.path()).unwrap(), mode).await;
        let reopened = FileStore::try_new(root.path()).unwrap();
        let scope = Scope::try_new(ScopeData {
            principal: "user".into(),
            tenant: "tenant".into(),
            session: format!("presented-{mode}"),
        })
        .unwrap();
        assert_eq!(
            reopened
                .load(&scope.key().unwrap())
                .await
                .unwrap()
                .unwrap()
                .verifications
                .len(),
            usize::from(mode == 3)
        );
    }
}
