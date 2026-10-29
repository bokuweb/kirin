use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_runtime::{ScopedRuntime, ToolRestriction};
use kirin_skills::SkillLayer;
use kirin_store::FileStore;
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

struct Backend {
    definition: ToolSpec,
    calls: AtomicUsize,
}
#[async_trait]
impl Toolbox for Backend {
    fn instructions(&self) -> Result<String> {
        Ok(format!("route guidance: {}", self.definition.description))
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.definition.clone()])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult::text(self.definition.description.clone()))
    }
}
#[derive(Default)]
struct ModelLog(Mutex<Vec<ModelRequest>>);
#[async_trait]
impl Model for ModelLog {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let user = request
            .messages
            .iter()
            .rposition(|m| matches!(m.as_ref(), MessageData::User { .. }));
        let tool = request
            .messages
            .iter()
            .rposition(|m| matches!(m.as_ref(), MessageData::Tool { .. }));
        let visible = request.tools.iter().any(|t| t.name == "read");
        let calls = if visible && tool <= user {
            vec![ToolCall::try_call("read-call", "read", json!({}))?]
        } else {
            vec![]
        };
        let done = calls.is_empty();
        self.0.lock().unwrap().push(request);
        ModelResponse::try_new(ModelResponseData {
            text: if done { "done".into() } else { String::new() },
            calls,
            ..Default::default()
        })
    }
}
fn layer(name: &str) -> SkillLayer {
    SkillLayer::try_new(if name.is_empty() {
        vec![]
    } else {
        vec![name.into()]
    })
    .unwrap()
}
fn path(name: &str) -> ScopePath {
    ScopePath::try_new(layer(name).path().to_vec()).unwrap()
}
fn source(label: &str) -> Arc<Backend> {
    let mut data = ToolSpec::try_read("read", json!({"type":"object"}))
        .unwrap()
        .into_data();
    data.description = label.into();
    Arc::new(Backend {
        definition: ToolSpec::try_new(data).unwrap(),
        calls: AtomicUsize::new(0),
    })
}

#[tokio::test]
async fn scoped_tools_drive_real_engine_admission_and_durable_results() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(root.path()).unwrap());
    let host = Runtime::try_new_scoped(
        HostData {
            principal: "host".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::try_new(BudgetData {
                history_messages: 128,
                ..Default::default()
            })
            .unwrap(),
        },
        store,
        8,
    )
    .unwrap();
    let composition = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = composition.try_tool_registry(16).unwrap();
    let global = composition.try_scope(layer(""), 4).unwrap();
    let a = composition.try_scope(layer("a"), 4).unwrap();
    let b = composition.try_scope(layer("b"), 4).unwrap();
    let child = composition.try_scope(layer("child"), 4).unwrap();
    let binding = composition
        .topology()
        .bind_parent(path("child"), path("a"))
        .unwrap();
    let sources = [
        source("GLOBAL"),
        source("PARENT_A"),
        source("PARENT_B"),
        source("OWN"),
    ];
    for (owner, backend) in [&global, &a, &b].into_iter().zip(&sources) {
        owner
            .register_tool(&registry, backend.definition.clone(), backend.clone())
            .unwrap();
    }
    let mut own = None;
    let mut registrations = Vec::new();
    for (step, expected) in [
        Some("PARENT_A"),
        None,
        Some("PARENT_B"),
        Some("OWN"),
        None,
        Some("PARENT_B"),
        Some("GLOBAL"),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        match step {
            1 => {
                a.restrict_tools(
                    &registry,
                    ToolRestriction::try_new(None, Some(vec!["read".into()])).unwrap(),
                )
                .unwrap();
            }
            3 => {
                own = Some(
                    child
                        .register_tool(&registry, sources[3].definition.clone(), sources[3].clone())
                        .unwrap(),
                );
            }
            4 => {
                own.take().unwrap().dispose().unwrap();
            }
            5 => {
                binding.rebind(path("b")).unwrap();
            }
            6 => {
                b.dispose().await.unwrap();
            }
            7 => {
                global.dispose().await.unwrap();
            }
            _ => {}
        }
        // A changed ancestry always gets a fresh durable session; old-parent
        // context is never resumed under a different routing parent.
        let session = format!("stage-{step}");
        let model = Arc::new(ModelLog::default());
        registrations.push(
            host.register_session(
                session.clone(),
                model.clone(),
                Arc::new(registry.view(if step == 2 { &b } else { &child }).unwrap()),
                None,
            )
            .unwrap(),
        );
        host.invoke(
            InvocationData {
                session: session.clone(),
                prompt: Some("hello".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        {
            let requests = model.0.lock().unwrap();
            assert_eq!(
                requests.len(),
                if expected.is_some() { 2 } else { 1 },
                "stage {step}"
            );
            for request in requests.iter() {
                assert_eq!(
                    request.tools.iter().any(|t| t.name == "read"),
                    expected.is_some(),
                    "stage {step}"
                );
                if let Some(label) = expected {
                    assert!(
                        request.system.contains(&format!("route guidance: {label}")),
                        "stage {step}"
                    );
                } else {
                    assert!(!request.system.contains("route guidance:"), "stage {step}");
                }
            }
        }
        let key = Scope::try_new(ScopeData {
            principal: "host".into(),
            tenant: "team".into(),
            session,
        })
        .unwrap()
        .key()
        .unwrap();
        let reopened = FileStore::try_new(root.path()).unwrap();
        let checkpoint = reopened.load(&key).await.unwrap().unwrap();
        let results = checkpoint
            .messages
            .iter()
            .filter_map(|m| match m.as_ref() {
                MessageData::Tool { result, .. } => Some(result.text_content()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            results,
            expected.into_iter().map(str::to_owned).collect::<Vec<_>>(),
            "stage {step}"
        );
        let restored: Checkpoint =
            serde_json::from_value(serde_json::to_value(&checkpoint).unwrap()).unwrap();
        assert_eq!(checkpoint, restored);
    }
    assert_eq!(
        sources.each_ref().map(|s| s.calls.load(Ordering::SeqCst)),
        [1, 1, 2, 1]
    );
    host.shutdown().await.unwrap();
    drop(registrations);
}
