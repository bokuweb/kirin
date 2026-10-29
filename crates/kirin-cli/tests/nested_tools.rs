use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

fn definition(name: &str) -> ToolSpec {
    let mut data = ToolSpec::try_read(name, json!({"type":"object"}))
        .unwrap()
        .into_data();
    data.output_schema = Some(json!({"type":"boolean"}));
    if matches!(name, "composite" | "leaf") {
        data.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "verify".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/ok".into(), json!(true))]),
            })
            .unwrap(),
        };
    }
    if name == "verify" {
        data.output_schema =
            Some(json!({"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}}));
    }
    ToolSpec::try_new(data).unwrap()
}
fn context() -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: "nested-context".into(),
        content: vec![json!({"type":"text","text":"leaf completed"})],
        source: json!({"kind":"example","form":"notice","summary":"nested result"}),
    })
    .unwrap()
}
#[derive(Default)]
struct State {
    executions: Mutex<Vec<ToolExecution>>,
    effects: AtomicUsize,
    verifications: AtomicUsize,
    siblings: AtomicUsize,
}
struct Body {
    view: ScopedToolbox,
    state: Arc<State>,
}
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        run: &ToolRunContext,
    ) -> Result<Value> {
        self.state
            .executions
            .lock()
            .unwrap()
            .push(run.execution().clone());
        match call.name.as_str() {
            "composite" => {
                let child = self
                    .view
                    .execute_nested_checked(
                        run,
                        &definition("leaf"),
                        &ToolCall::try_call("nested-call", "leaf", json!({}))?,
                    )
                    .await?;
                for item in &child.additional_contexts {
                    run.defer_context(item.clone())?;
                }
                if child.concludes_turn {
                    run.conclude_turn()?;
                }
                assert!(!child.is_error);
            }
            "leaf" => {
                self.state.effects.fetch_add(1, Ordering::SeqCst);
                run.defer_context(context())?;
                run.conclude_turn()?;
            }
            "verify" => {
                self.state.verifications.fetch_add(1, Ordering::SeqCst);
                return Ok(json!({"ok":self.state.effects.load(Ordering::SeqCst) == 1}));
            }
            "sibling" => {
                self.state.siblings.fetch_add(1, Ordering::SeqCst);
            }
            _ => unreachable!(),
        }
        Ok(json!(true))
    }
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )
    }
}
#[derive(Default)]
struct Script(AtomicUsize);
#[async_trait]
impl Model for Script {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        ModelResponse::try_new(ModelResponseData {
            calls: if first {
                vec![
                    ToolCall::try_call("outer-call", "composite", json!({}))?,
                    ToolCall::try_call("sibling-call", "sibling", json!({}))?,
                ]
            } else {
                vec![]
            },
            text: if first { "" } else { "continued" }.into(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn nested_conclusion_drains_the_batch_verifies_the_composite_and_survives_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(directory.path()).unwrap();
    let runtime = ScopedRuntime::try_new(16, 16).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let registry = runtime.try_tool_registry(16).unwrap();
    let view = registry.view(&owner).unwrap();
    let state = Arc::new(State::default());
    let body = Arc::new(Body {
        view: view.clone(),
        state: state.clone(),
    });
    for name in ["composite", "leaf", "sibling", "verify"] {
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(definition(name), body.clone(), Arc::new(Output)).unwrap(),
            )
            .unwrap();
    }
    let model = Script::default();
    let scope = Scope::try_new(ScopeData {
        principal: "host".into(),
        tenant: "team".into(),
        session: "nested".into(),
    })
    .unwrap();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &view,
        store: &store,
        skills: None,
        events: &NoEvents,
        system: "Help".into(),
        budget: Budget::default(),
    })
    .unwrap();
    let result = engine
        .run(
            RunInput::try_prompt(scope.clone(), "work").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::ToolConcluded);
    assert!(result.output.is_empty());
    assert_eq!(result.progress.mutations, 1);
    assert_eq!(state.effects.load(Ordering::SeqCst), 1);
    assert_eq!(state.siblings.load(Ordering::SeqCst), 1);
    assert_eq!(state.verifications.load(Ordering::SeqCst), 1);
    assert_eq!(model.0.load(Ordering::SeqCst), 1);
    {
        let executions = state.executions.lock().unwrap();
        let outer = executions
            .iter()
            .find(|e| e.call().name == "composite")
            .unwrap();
        let child = executions.iter().find(|e| e.call().name == "leaf").unwrap();
        assert_eq!(outer.root_call_id(), "outer-call");
        assert_eq!(outer.parent(), None);
        assert_eq!(child.root_call_id(), "outer-call");
        assert_eq!(child.parent(), Some(outer.token()));
        assert_ne!(child.token(), outer.token());
        assert_eq!(
            executions
                .iter()
                .map(|e| e.call().name.as_str())
                .collect::<Vec<_>>(),
            ["composite", "leaf", "verify", "sibling"]
        );
    }
    let reopened = FileStore::try_new(directory.path()).unwrap();
    let checkpoint = reopened.load(&scope.key().unwrap()).await.unwrap().unwrap();
    assert!(checkpoint.pending.is_empty());
    assert!(checkpoint.verifications.is_empty());
    let outer_index = checkpoint
        .messages
        .iter()
        .position(
            |m| matches!(m.as_ref(), MessageData::Tool { call_id, .. } if call_id == "outer-call"),
        )
        .unwrap();
    let MessageData::Tool { result, .. } = checkpoint.messages[outer_index].as_ref() else {
        unreachable!()
    };
    assert!(result.concludes_turn);
    assert_eq!(result.additional_contexts, vec![context()]);
    let sibling_index = checkpoint
        .messages
        .iter()
        .position(|m| matches!(m.as_ref(), MessageData::Tool { call_id, .. } if call_id == "sibling-call"))
        .unwrap();
    assert!(outer_index < sibling_index);
    assert_eq!(
        checkpoint.messages[sibling_index + 1].as_ref(),
        &MessageData::ToolContext { context: context() }
    );
    assert_eq!(
        checkpoint
            .messages
            .iter()
            .filter(|m| matches!(m.as_ref(), MessageData::ToolContext { .. }))
            .count(),
        1
    );
    // Runtime composition commits through its outer result, without inventing a
    // model-requested call or independently scheduling child verification.
    assert!(!checkpoint.messages.iter().any(
        |m| matches!(m.as_ref(), MessageData::Tool { call_id, .. } if call_id == "nested-call")
    ));
    let serialized = serde_json::to_string(&checkpoint).unwrap();
    for private in ["ToolExecutionToken", "root_call_id", "\"parent\""] {
        assert!(!serialized.contains(private));
    }
    let result = Engine::try_new(EngineOptions {
        model: &model,
        tools: &view,
        store: &reopened,
        skills: None,
        events: &NoEvents,
        system: "Help".into(),
        budget: Budget::default(),
    })
    .unwrap()
    .run(
        RunInput::try_prompt(scope, "continue").unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.output, "continued");
    assert_eq!(model.0.load(Ordering::SeqCst), 2);
    assert_eq!(state.effects.load(Ordering::SeqCst), 1);
    owner.dispose().await.unwrap();
}
