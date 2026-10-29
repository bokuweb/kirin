use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::{ScopedRuntime, ToolExecution, ToolGuard};
use kirin_skills::SkillLayer;
use kirin_store::FileStore;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

struct Backend {
    spec: ToolSpec,
    calls: AtomicUsize,
}
#[async_trait]
impl Toolbox for Backend {
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        if canonical_tool_definition(self.spec.clone())? == *expected {
            Ok(())
        } else {
            Err(Error::ToolDefinitionChanged)
        }
    }

    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.spec.clone()])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult::text("external"))
    }
}
struct Reads {
    turn: AtomicUsize,
    blocked: Arc<AtomicBool>,
}
#[async_trait]
impl Model for Reads {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let turn = self.turn.fetch_add(1, Ordering::SeqCst);
        self.blocked.store(turn == 1, Ordering::SeqCst);
        if turn > 0 {
            let result = request
                .messages
                .iter()
                .rev()
                .find_map(|m| match m.as_ref() {
                    MessageData::Tool { result, .. } => Some(result),
                    _ => None,
                })
                .unwrap();
            assert_eq!(result.is_error, turn == 2 || turn == 4);
        }
        let calls = match turn {
            0..=2 => vec![ToolCall::try_call(
                &format!("read{turn}"),
                "read",
                json!({}),
            )?],
            3 => vec![ToolCall::try_call(
                "control",
                "update_task_state",
                json!({"goal":"blocked", "steps":[]}),
            )?],
            _ => vec![],
        };
        ModelResponse::try_new(ModelResponseData {
            calls,
            text: if turn == 4 {
                "done".into()
            } else {
                String::new()
            },
            ..Default::default()
        })
    }
}
fn scope(session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "host".into(),
        tenant: "team".into(),
        session: session.into(),
    })
    .unwrap()
}
#[tokio::test]
async fn cached_reads_and_harness_controls_cannot_bypass_live_guards() {
    cached_guards(false).await;
}
#[tokio::test]
async fn execution_aware_guards_protect_cached_reads_and_controls_after_reopen() {
    cached_guards(true).await;
}
struct ContextGuard(Arc<AtomicBool>);
impl ToolGuard for ContextGuard {
    fn denial(&self, _: &ToolCall) -> Option<ToolDenial> {
        None
    }
    fn denial_in_context(&self, execution: &ToolExecution) -> Option<ToolDenial> {
        assert_eq!(execution.scope().unwrap().components(), &[] as &[String]);
        assert_eq!(
            execution.definition().is_some(),
            execution.call().name == "read"
        );
        (self.0.load(Ordering::SeqCst) || execution.call().name == "update_task_state")
            .then(|| ToolDenial::try_new("host policy").unwrap())
    }
}
async fn cached_guards(execution_aware: bool) {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
        .unwrap();
    let body = Arc::new(Backend {
        spec: ToolSpec::try_read("read", json!({"type":"object"})).unwrap(),
        calls: AtomicUsize::new(0),
    });
    owner
        .register_tool(&registry, body.spec.clone(), body.clone())
        .unwrap();
    let blocked = Arc::new(AtomicBool::new(false));
    let policy = blocked.clone();
    let guard: Arc<dyn ToolGuard> = if execution_aware {
        Arc::new(ContextGuard(policy))
    } else {
        Arc::new(move |call: &ToolCall| {
            (policy.load(Ordering::SeqCst) || call.name == "update_task_state")
                .then(|| ToolDenial::try_new("host policy").unwrap())
        })
    };
    owner.guard_tools(&registry, guard).unwrap();
    let view = registry.view(&owner).unwrap();
    let model = Reads {
        turn: AtomicUsize::new(0),
        blocked,
    };
    let scope = scope("read-guard");
    let events = NoEvents;
    let output = Engine::try_new(EngineOptions {
        model: &model,
        tools: &view,
        store: &store,
        skills: None,
        events: &events,
        system: "Help".into(),
        budget: Budget::default(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope.clone(), "work").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(output.termination, Termination::FinalResponse);
    assert_eq!(output.progress.cache_hits, 1);
    assert_eq!(body.calls.load(Ordering::SeqCst), 1);
    let reopened = FileStore::try_new(root.path()).unwrap();
    let checkpoint = reopened.load(&scope.key().unwrap()).await.unwrap().unwrap();
    assert!(checkpoint.task.is_none());
    assert!(checkpoint.pending.is_empty());
    let results = checkpoint
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::Tool { result, .. } => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 4);
    assert_eq!(
        results.iter().map(|r| r.is_error).collect::<Vec<_>>(),
        [false, true, false, true]
    );
    assert!(
        results[1]
            .text_content()
            .contains("TOOL_DENIED: host policy")
    );
    assert!(
        results[3]
            .text_content()
            .contains("TOOL_DENIED: host policy")
    );
    let serialized = serde_json::to_vec(&checkpoint).unwrap();
    assert!(!String::from_utf8_lossy(&serialized).contains("ToolExecutionToken"));
    let _: Checkpoint = serde_json::from_slice(&serialized).unwrap();
}
struct WriteOnce(AtomicUsize);
#[async_trait]
impl Model for WriteOnce {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        ModelResponse::try_new(ModelResponseData {
            calls: if first {
                vec![ToolCall::try_call("write-call", "write", json!({}))?]
            } else {
                vec![]
            },
            text: if first { String::new() } else { "done".into() },
            ..Default::default()
        })
    }
}
struct BlockOnStart(Arc<AtomicBool>);
impl EventSink for BlockOnStart {
    fn emit(&self, event: Event) {
        if event.kind == "tool_started" {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}
#[tokio::test]
async fn denial_after_durable_start_does_not_leave_a_phantom_mutation_or_verification() {
    for case in ["denied", "panic", "local", "approval"] {
        let panic = case == "panic";
        let root = tempfile::tempdir().unwrap();
        let store = FileStore::try_new(root.path()).unwrap();
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
            .unwrap();
        let mut data = ToolSpec::try_read("write", json!({"type":"object"}))
            .unwrap()
            .into_data();
        data.local = case == "local";
        data.policy = ToolPolicy::Mutation {
            approval: case == "approval",
            verification: Verification::try_new(VerificationData {
                tool: "verify".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/ok".into(), json!(true))]),
            })
            .unwrap(),
        };
        let body = Arc::new(Backend {
            spec: ToolSpec::try_new(data).unwrap(),
            calls: AtomicUsize::new(0),
        });
        let verify = Arc::new(Backend {
            spec: ToolSpec::try_read("verify", json!({"type":"object"})).unwrap(),
            calls: AtomicUsize::new(0),
        });
        owner
            .register_tool(&registry, body.spec.clone(), body.clone())
            .unwrap();
        owner
            .register_tool(&registry, verify.spec.clone(), verify.clone())
            .unwrap();
        let blocked = Arc::new(AtomicBool::new(case == "local" || case == "approval"));
        let policy = blocked.clone();
        owner
            .guard_tools(
                &registry,
                Arc::new(move |_: &ToolCall| {
                    if policy.load(Ordering::SeqCst) {
                        assert!(!panic, "private policy panic");
                        Some(ToolDenial::try_new("changed policy").unwrap())
                    } else {
                        None
                    }
                }),
            )
            .unwrap();
        let view = registry.view(&owner).unwrap();
        let model = WriteOnce(AtomicUsize::new(0));
        let events = BlockOnStart(blocked);
        let scope = scope(case);
        let output = Engine::try_new(EngineOptions {
            model: &model,
            tools: &view,
            store: &store,
            skills: None,
            events: &events,
            system: "Help".into(),
            budget: Budget::default(),
        })
        .unwrap()
        .run(
            RunInput::try_prompt(scope.clone(), "write").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(output.termination, Termination::FinalResponse);
        assert_eq!(output.progress.mutations, 0);
        assert_eq!(output.progress.retries, 0);
        assert_eq!(body.calls.load(Ordering::SeqCst), 0);
        assert_eq!(verify.calls.load(Ordering::SeqCst), 0);
        let checkpoint = FileStore::try_new(root.path())
            .unwrap()
            .load(&scope.key().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert!(checkpoint.verifications.is_empty());
        assert!(checkpoint.pending.is_empty());
        let result = checkpoint
            .messages
            .iter()
            .find_map(|m| match m.as_ref() {
                MessageData::Tool { result, .. } => Some(result),
                _ => None,
            })
            .unwrap();
        assert!(result.is_error);
        assert_eq!(
            result.text_content(),
            format!(
                "TOOL_DENIED: {}",
                if panic {
                    "tool guard failed"
                } else {
                    "changed policy"
                }
            )
        );
    }
}
