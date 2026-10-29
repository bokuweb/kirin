use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::{
    ScopedRuntime, ToolApprovalRequest, ToolMiddleware, ToolNext, ToolPostDecision, ToolPostNext,
    ToolPostPolicy, ToolPreDecision, ToolPreNext, ToolPrePolicy,
};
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
    write: ToolSpec,
    verify: ToolSpec,
    changed: AtomicBool,
    writes: AtomicUsize,
    verifies: AtomicUsize,
}
#[async_trait]
impl Toolbox for Backend {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.write.clone(), self.verify.clone()])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        if call.name == "write" {
            self.writes.fetch_add(1, Ordering::SeqCst);
            self.changed.store(true, Ordering::SeqCst);
            Ok(ToolResult::text("written"))
        } else {
            self.verifies.fetch_add(1, Ordering::SeqCst);
            ToolResult::try_new(ToolResultData {
                structured_content: Some(json!({"ok": self.changed.load(Ordering::SeqCst)})),
                ..ToolResult::text("verified").into_data()
            })
        }
    }
}
struct Policy {
    after: bool,
    mode: &'static str,
}
#[async_trait]
impl ToolMiddleware for Policy {
    async fn execute(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        if call.name != "write" {
            return next.run().await;
        }
        if self.after {
            next.run().await?;
        }
        match self.mode {
            "changed" => Err(Error::ToolDefinitionChanged),
            "cancelled" => Err(Error::ToolCancelledBeforeDispatch),
            "panic" => panic!("PRIVATE middleware panic"),
            _ => Err(Error::ToolDenied(ToolDenial::try_new("policy denial")?)),
        }
    }
}
#[async_trait]
impl ToolPrePolicy for Policy {
    async fn decide(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        if call.name != "write" {
            return next.run().await;
        }
        match self.mode {
            "pre-cancel" => Ok(ToolPreDecision::Cancel),
            "pre-ask" => Ok(ToolPreDecision::Ask(ToolApprovalRequest::try_new(
                Some(ToolDenial::try_new("policy denial")?),
                BTreeMap::new(),
            )?)),
            "pre-error" => Err(Error::Adapter("PRIVATE policy error".into())),
            "pre-panic" => panic!("PRIVATE policy panic"),
            _ => Ok(ToolPreDecision::Deny(ToolDenial::try_new("policy denial")?)),
        }
    }
}
#[async_trait]
impl ToolPostPolicy for Policy {
    async fn decide(
        &self,
        call: &ToolCall,
        _: &ToolResult,
        cancel: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        if call.name != "write" {
            return next.run().await;
        }
        match self.mode {
            "post-block" => ToolPostDecision::try_block(vec![
                json!({"type":"text","text":"blocked after write"}),
            ]),
            "post-error" => Err(Error::ToolDenied(ToolDenial::try_new(
                "PRIVATE post error",
            )?)),
            "post-panic" => panic!("PRIVATE post panic"),
            "post-cancel" => {
                cancel.cancel();
                ToolPostDecision::try_accept(None, None)
            }
            "post-value" => ToolPostDecision::try_accept(None, Some(json!(false))),
            "post-invalid" => ToolPostDecision::try_accept(None, Some(json!("wrong type"))),
            "post-content" => ToolPostDecision::try_accept(
                Some(vec![json!({"type":"text","text":"reviewed write"})]),
                None,
            ),
            _ => next.run().await,
        }
    }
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

#[tokio::test]
async fn middleware_cannot_clear_a_dispatched_mutations_durable_verification() {
    for (after, mode) in [
        (false, "denied"),
        (false, "changed"),
        (false, "cancelled"),
        (false, "pre-denied"),
        (false, "pre-cancel"),
        (false, "pre-ask"),
        (false, "pre-error"),
        (false, "pre-panic"),
        (true, "denied"),
        (true, "changed"),
        (true, "cancelled"),
        (true, "panic"),
    ] {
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
        data.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "verify".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/ok".into(), json!(true))]),
            })
            .unwrap(),
        };
        let body = Arc::new(Backend {
            write: ToolSpec::try_new(data).unwrap(),
            verify: ToolSpec::try_read("verify", json!({"type":"object"})).unwrap(),
            changed: AtomicBool::new(false),
            writes: AtomicUsize::new(0),
            verifies: AtomicUsize::new(0),
        });
        owner
            .register_tool(&registry, body.write.clone(), body.clone())
            .unwrap();
        owner
            .register_tool(&registry, body.verify.clone(), body.clone())
            .unwrap();
        if mode.starts_with("pre-") {
            owner
                .before_tools(&registry, Arc::new(Policy { after, mode }))
                .unwrap();
        } else {
            owner
                .wrap_tools(&registry, Arc::new(Policy { after, mode }))
                .unwrap();
        }
        let view = registry.view(&owner).unwrap();
        let scope = Scope::try_new(ScopeData {
            principal: "host".into(),
            tenant: "team".into(),
            session: format!("{after}-{mode}"),
        })
        .unwrap();
        let model = WriteOnce(AtomicUsize::new(0));
        let output = Engine::try_new(EngineOptions {
            model: &model,
            tools: &view,
            store: &store,
            skills: None,
            events: &NoEvents,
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
        assert_eq!(output.progress.mutations, u32::from(after));
        assert_eq!(body.writes.load(Ordering::SeqCst), usize::from(after));
        assert_eq!(body.verifies.load(Ordering::SeqCst), usize::from(after));
        let checkpoint = FileStore::try_new(root.path())
            .unwrap()
            .load(&scope.key().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert!(checkpoint.verifications.is_empty());
        assert!(checkpoint.pending.is_empty());
        let write_result = checkpoint
            .messages
            .iter()
            .find_map(|m| match m.as_ref() {
                MessageData::Tool {
                    call_id, result, ..
                } if call_id == "write-call" => Some(result),
                _ => None,
            })
            .unwrap();
        assert!(write_result.is_error);
        assert_eq!(
            write_result.text_content(),
            if after {
                "TOOL_OUTCOME_UNKNOWN: verify external state"
            } else if mode == "cancelled" || mode == "pre-cancel" {
                "CANCELLED"
            } else if mode == "pre-error" || mode == "pre-panic" {
                "TOOL_DENIED: tool pre-execute policy failed"
            } else if mode == "changed" {
                "TOOL_DEFINITION_CHANGED: request a new call using the current definition"
            } else {
                "TOOL_DENIED: policy denial"
            }
        );
        let bytes = serde_json::to_vec(&checkpoint).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("PRIVATE"));
        let _: Checkpoint = serde_json::from_slice(&bytes).unwrap();
    }
}

use kirin_runtime::{NativeTool, ToolOutput, ToolPresentation, ToolValueExecutor};
use serde_json::Value;
struct NativeBackend {
    backend: Arc<Backend>,
    mode: &'static str,
}
#[async_trait]
impl ToolValueExecutor for NativeBackend {
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<Value> {
        if call.name == "write" {
            self.backend.writes.fetch_add(1, Ordering::SeqCst);
            self.backend.changed.store(true, Ordering::SeqCst);
            match self.mode {
                "body-error" => {
                    return Err(Error::ToolDenied(ToolDenial::try_new(
                        "PRIVATE body denial",
                    )?));
                }
                "body-panic" => panic!("PRIVATE body panic"),
                "invalid-value" => return Ok(json!("wrong type")),
                _ => {}
            }
            Ok(json!(true))
        } else {
            self.backend.verifies.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"ok":self.backend.changed.load(Ordering::SeqCst)}))
        }
    }
}
struct NativePresentation(&'static str);
impl ToolOutput for NativePresentation {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        match self.0 {
            "render-error" => {
                return Err(Error::ToolDenied(ToolDenial::try_new(
                    "PRIVATE projection denial",
                )?));
            }
            "render-panic" => panic!("PRIVATE projection panic"),
            _ => {}
        }
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            Some(Value::Null),
            None,
        )
    }
}
#[tokio::test]
async fn native_output_failures_preserve_durable_mutation_verification() {
    for mode in [
        "ok",
        "body-error",
        "body-panic",
        "invalid-value",
        "render-error",
        "render-panic",
        "post-block",
        "post-error",
        "post-panic",
        "post-cancel",
        "post-value",
        "post-invalid",
        "post-content",
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = FileStore::try_new(root.path()).unwrap();
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(8).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 8)
            .unwrap();
        let mut write = ToolSpec::try_read("write", json!({"type":"object"}))
            .unwrap()
            .into_data();
        write.output_schema = Some(json!({"type":"boolean"}));
        write.policy = ToolPolicy::Mutation {
            approval: false,
            verification: Verification::try_new(VerificationData {
                tool: "verify".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/ok".into(), json!(true))]),
            })
            .unwrap(),
        };
        let mut verify = ToolSpec::try_read("verify", json!({"type":"object"}))
            .unwrap()
            .into_data();
        verify.output_schema =
            Some(json!({"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}}));
        let backend = Arc::new(Backend {
            write: ToolSpec::try_new(write).unwrap(),
            verify: ToolSpec::try_new(verify).unwrap(),
            changed: AtomicBool::new(false),
            writes: AtomicUsize::new(0),
            verifies: AtomicUsize::new(0),
        });
        let native = Arc::new(NativeBackend {
            backend: backend.clone(),
            mode,
        });
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    backend.write.clone(),
                    native.clone(),
                    Arc::new(NativePresentation(mode)),
                )
                .unwrap(),
            )
            .unwrap();
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    backend.verify.clone(),
                    native,
                    Arc::new(NativePresentation("ok")),
                )
                .unwrap(),
            )
            .unwrap();
        if mode.starts_with("post-") {
            owner
                .after_tools(&registry, Arc::new(Policy { after: true, mode }))
                .unwrap();
        }
        let view = registry.view(&owner).unwrap();
        let scope = Scope::try_new(ScopeData {
            principal: "host".into(),
            tenant: "team".into(),
            session: mode.into(),
        })
        .unwrap();
        let model = WriteOnce(AtomicUsize::new(0));
        let output = Engine::try_new(EngineOptions {
            model: &model,
            tools: &view,
            store: &store,
            skills: None,
            events: &NoEvents,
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
        assert_eq!(output.termination, Termination::FinalResponse, "{mode}");
        assert_eq!(output.progress.mutations, 1, "{mode}");
        assert_eq!(backend.writes.load(Ordering::SeqCst), 1, "{mode}");
        assert_eq!(backend.verifies.load(Ordering::SeqCst), 1, "{mode}");
        let checkpoint = FileStore::try_new(root.path())
            .unwrap()
            .load(&scope.key().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert!(checkpoint.verifications.is_empty(), "{mode}");
        let result = checkpoint
            .messages
            .iter()
            .find_map(|m| match m.as_ref() {
                MessageData::Tool {
                    call_id, result, ..
                } if call_id == "write-call" => Some(result),
                _ => None,
            })
            .unwrap();
        let success = matches!(mode, "ok" | "post-value" | "post-content");
        assert_eq!(result.is_error, !success, "{mode}");
        if success {
            assert_eq!(result.value, Some(json!(mode != "post-value")));
            assert_eq!(result.meta, Some(Value::Null));
            if mode == "post-content" {
                assert_eq!(result.text_content(), "reviewed write");
            }
        } else {
            assert_eq!(result.value, None);
            if mode == "post-block" {
                assert_eq!(result.text_content(), "blocked after write");
            }
        }
        assert!(
            !serde_json::to_string(&checkpoint)
                .unwrap()
                .contains("PRIVATE"),
            "{mode}"
        );
    }
}
