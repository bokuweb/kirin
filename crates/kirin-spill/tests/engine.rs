#![cfg(unix)]
use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::{
    NativeTool, ScopedRuntime, ToolOutput, ToolPostDecision, ToolPostNext, ToolPostPolicy,
    ToolPresentation, ToolValueExecutor,
};
use kirin_skills::SkillLayer;
use kirin_spill::{LocalSpillStore, SpillPolicy};
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "spill".into(),
    })
    .unwrap()
}
fn text(value: &Value) -> String {
    format!("HEAD {value}\n{}\nTAIL", "日本語🦀".repeat(400))
}
fn context() -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: "post-context".into(),
        content: vec![json!({"type":"text","text":"independent context"})],
        source: json!({"kind":"test"}),
    })
    .unwrap()
}
struct Body;
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        Ok(json!({"ids":[1,2]}))
    }
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":text(value)})],
            Some(json!({"format":"native"})),
            Some("old model projection".into()),
        )
    }
}
struct Post(bool);
#[async_trait]
impl ToolPostPolicy for Post {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        let decision = next.run().await?;
        let decision = if self.0 {
            ToolPostDecision::try_accept(None, Some(json!({"ids":[3]})))?
        } else {
            decision
        };
        decision.try_with_contexts(vec![context()])
    }
}
struct Script(bool, bool);
#[async_trait]
impl Model for Script {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let issued = request.messages.iter().find_map(|m| {
            if let MessageData::Tool { result, .. } = m.as_ref() {
                Some(result)
            } else {
                None
            }
        });
        if let Some(result) = issued {
            assert_eq!(
                result.value,
                Some(if self.0 {
                    json!({"ids":[3]})
                } else {
                    json!({"ids":[1,2]})
                })
            );
            assert_eq!(result.meta, Some(json!({"format":"native"})));
            if self.0 {
                assert_eq!(result.text_content(), text(result.value.as_ref().unwrap()));
            } else {
                if self.1 {
                    assert!(kirin_spill::estimate_text_tokens(&result.text_content()) <= 200);
                } else {
                    assert!(result.text_content().len() <= 640);
                }
                assert!(
                    result
                        .text_content()
                        .contains("Full formatted result stored at:")
                );
                assert!(result.model_text.is_none());
            }
            assert_eq!(
                request
                    .messages
                    .iter()
                    .filter(|m| matches!(m.as_ref(),MessageData::ToolContext{context:c} if c==&context()))
                    .count(),
                1
            );
        }
        ModelResponse::try_new(ModelResponseData {
            text: if issued.is_some() {
                "done".into()
            } else {
                String::new()
            },
            calls: if issued.is_some() {
                vec![]
            } else {
                vec![ToolCall::try_call("call", "fetch", json!({}))?]
            },
            ..Default::default()
        })
    }
}
#[tokio::test]
async fn engine_retains_native_value_context_and_spill_across_durable_reopen() {
    engine_spill_budget(false).await;
}
#[tokio::test]
async fn engine_retains_native_value_context_and_token_spill_across_durable_reopen() {
    engine_spill_budget(true).await;
}
async fn engine_spill_budget(tokens: bool) {
    for replacement in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let local = Arc::new(LocalSpillStore::try_new(temp.path().join("spill")).unwrap());
        let store = FileStore::try_new(temp.path().join("history")).unwrap();
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
            .unwrap();
        let mut spec = ToolSpec::try_read("fetch", json!({"type":"object"}))
            .unwrap()
            .into_data();
        spec.output_schema = Some(
            json!({"type":"object","required":["ids"],"properties":{"ids":{"type":"array","items":{"type":"integer"}}}}),
        );
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    ToolSpec::try_new(spec).unwrap(),
                    Arc::new(Body),
                    Arc::new(Output),
                )
                .unwrap(),
            )
            .unwrap();
        let policy = Arc::new(if tokens {
            SpillPolicy::try_new_tokens(scope(), local.clone(), 200).unwrap()
        } else {
            SpillPolicy::try_new(scope(), local.clone(), 640).unwrap()
        });
        owner.after_tools(&registry, policy.clone()).unwrap();
        owner
            .after_tools(&registry, Arc::new(Post(replacement)))
            .unwrap();
        let view = registry.view(&owner).unwrap();
        let script = Script(replacement, tokens);
        let result = Engine::try_new(EngineOptions {
            model: &script,
            tools: &view,
            store: &store,
            skills: None,
            events: &NoEvents,
            system: "help".into(),
            budget: Budget::try_new(BudgetData::default()).unwrap(),
        })
        .unwrap()
        .run(
            RunInput::try_prompt(scope(), "fetch data").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.output, "done");
        assert_eq!(policy.failure_count(), 0);
        let before = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
        drop(store);
        drop(view);
        owner.dispose().await.unwrap();
        drop(policy);
        drop(local);
        let reopened = FileStore::try_new(temp.path().join("history"))
            .unwrap()
            .load(&scope().key().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(&reopened).unwrap()
        );
        let result = reopened
            .messages
            .iter()
            .find_map(|m| {
                if let MessageData::Tool { result, .. } = m.as_ref() {
                    Some(result)
                } else {
                    None
                }
            })
            .unwrap();
        let local = LocalSpillStore::try_new(temp.path().join("spill")).unwrap();
        if replacement {
            assert_eq!(std::fs::read_dir(local.root()).unwrap().count(), 0);
        } else {
            let session = std::fs::read_dir(local.root())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let artifacts = std::fs::read_dir(session)
                .unwrap()
                .collect::<std::io::Result<Vec<_>>>()
                .unwrap();
            assert_eq!(artifacts.len(), 1);
            let path = artifacts[0].path();
            assert!(result.text_content().contains(path.to_str().unwrap()));
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                text(&json!({"ids":[1,2]}))
            );
        }
    }
}
