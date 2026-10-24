use async_trait::async_trait;
use kirin_core::{Error, Result, ScopePath, ToolCall, ToolDenial, ToolResult, ToolSpec, Toolbox};
use kirin_runtime::{
    ScopedRuntime, ToolApproval, ToolApprovalOutcome, ToolApprovalRequest, ToolPreDecision,
    ToolPreNext, ToolPrePolicy,
};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct Delegate;
#[async_trait]
impl ToolPrePolicy for Delegate {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        next.run().await
    }
}

#[test]
fn policy_is_an_object_safe_host_adapter() {
    let _: Box<dyn ToolPrePolicy> = Box::new(Delegate);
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
fn call() -> ToolCall {
    ToolCall::try_call("original", "read", json!({"marker":"original"})).unwrap()
}
fn request() -> ToolApprovalRequest {
    ToolApprovalRequest::try_new(
        Some(ToolDenial::try_new("audit reason").unwrap()),
        BTreeMap::from([
            ("en".into(), ToolDenial::try_new("Approve read?").unwrap()),
            (
                "ja".into(),
                ToolDenial::try_new("読み取りを承認しますか？").unwrap(),
            ),
        ]),
    )
    .unwrap()
}
fn assert_call(call: &ToolCall) {
    assert_eq!(call.id, "original");
    assert_eq!(call.name, "read");
    assert_eq!(call.arguments, json!({"marker":"original"}));
}
struct Body {
    spec: ToolSpec,
    trace: Arc<Mutex<Vec<String>>>,
    calls: AtomicUsize,
}
impl Body {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            spec: ToolSpec::try_read("read", json!({"type":"object"})).unwrap(),
            trace: Arc::default(),
            calls: AtomicUsize::new(0),
        })
    }
}
#[async_trait]
impl Toolbox for Body {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.spec.clone()])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        assert_call(call);
        self.trace.lock().unwrap().push("body".into());
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult::text("body"))
    }
}
struct Policy {
    id: String,
    kind: String,
    trace: Arc<Mutex<Vec<String>>>,
}
#[async_trait]
impl ToolPrePolicy for Policy {
    async fn decide(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        assert_call(call);
        self.trace.lock().unwrap().push(format!("{}+", self.id));
        if self.kind.starts_with("abort-") {
            cancel.cancel();
        }
        let decision = match self.kind.as_str() {
            "abort-allow" => ToolPreDecision::Allow,
            "deny" | "abort-deny" => ToolPreDecision::Deny(ToolDenial::try_new("policy denial")?),
            "cancel" => ToolPreDecision::Cancel,
            "ask" | "abort-ask" => ToolPreDecision::Ask(request()),
            _ => {
                let result = next.run().await?;
                if self.kind == "twice" {
                    next.run().await?
                } else {
                    result
                }
            }
        };
        self.trace.lock().unwrap().push(format!("{}-", self.id));
        Ok(decision)
    }
}
struct Approval {
    outcome: Mutex<ToolApprovalOutcome>,
    trace: Arc<Mutex<Vec<String>>>,
}
#[async_trait]
impl ToolApproval for Approval {
    async fn request(
        &self,
        call: &ToolCall,
        scope: &ScopePath,
        input: &ToolApprovalRequest,
        _: CancellationToken,
    ) -> Result<ToolApprovalOutcome> {
        assert_call(call);
        assert_eq!(scope, &path("child"));
        assert_eq!(input, &request());
        self.trace.lock().unwrap().push("approval".into());
        Ok(*self.outcome.lock().unwrap())
    }
}
#[tokio::test]
async fn shared_actual_pre_execute_histories() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_pre_policy.json")).unwrap();
    for history in fixture["histories"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let body = Body::new();
        let approval = Arc::new(Approval {
            outcome: Mutex::new(ToolApprovalOutcome::AllowedOnce),
            trace: body.trace.clone(),
        });
        let registry = if history["approval"].as_bool().unwrap() {
            runtime
                .try_tool_registry_with_approval(32, approval.clone())
                .unwrap()
        } else {
            runtime.try_tool_registry(32).unwrap()
        };
        let owners = ["", "a", "b", "child"].map(|n| runtime.try_scope(layer(n), 32).unwrap());
        let binding = runtime
            .topology()
            .bind_parent(path("child"), path("a"))
            .unwrap();
        owners[0]
            .register_tool(&registry, body.spec.clone(), body.clone())
            .unwrap();
        let mut receipts = BTreeMap::new();
        for (index, action) in history["actions"].as_array().unwrap().iter().enumerate() {
            let scope = action["scope"].as_u64().unwrap_or(0) as usize;
            match action["op"].as_str().unwrap() {
                "pre" => {
                    receipts.insert(
                        action["id"].as_str().unwrap().to_owned(),
                        owners[scope]
                            .before_tools(
                                &registry,
                                Arc::new(Policy {
                                    id: action["id"].as_str().unwrap().into(),
                                    kind: action["kind"].as_str().unwrap().into(),
                                    trace: body.trace.clone(),
                                }),
                            )
                            .unwrap(),
                    );
                }
                "guard" => {
                    let trace = body.trace.clone();
                    let id = action["id"].as_str().unwrap().to_owned();
                    receipts.insert(
                        id.clone(),
                        owners[scope]
                            .guard_tools(
                                &registry,
                                Arc::new(move |_: &ToolCall| {
                                    trace.lock().unwrap().push(id.clone());
                                    Some(ToolDenial::try_new("mandatory guard").unwrap())
                                }),
                            )
                            .unwrap(),
                    );
                }
                "remove" => {
                    receipts[action["id"].as_str().unwrap()].dispose().unwrap();
                }
                "rebind" => {
                    binding
                        .rebind(path(
                            ["", "a", "b"][action["parent"].as_u64().unwrap() as usize],
                        ))
                        .unwrap();
                }
                "close" => owners[scope].dispose().await.unwrap(),
                "outcome" => {
                    *approval.outcome.lock().unwrap() = match action["value"].as_str().unwrap() {
                        "allowed-once" => ToolApprovalOutcome::AllowedOnce,
                        "rejected" => ToolApprovalOutcome::Rejected,
                        "cancelled" => ToolApprovalOutcome::Cancelled,
                        _ => ToolApprovalOutcome::Unavailable,
                    }
                }
                "call" => {
                    body.trace.lock().unwrap().clear();
                    let before = body.calls.load(Ordering::SeqCst);
                    let result = registry
                        .view(&owners[scope])
                        .unwrap()
                        .execute_checked(&body.spec, &call(), CancellationToken::new())
                        .await;
                    let label = format!("{} action {index}", history["name"]);
                    assert_eq!(
                        json!(*body.trace.lock().unwrap()),
                        action["trace"],
                        "{label}"
                    );
                    match action["status"].as_str().unwrap() {
                        "allowed" => assert_eq!(result.unwrap().text_content(), "body", "{label}"),
                        "denied" => assert!(
                            matches!(result,Err(Error::ToolDenied(ref r)) if r.reason()==action["reason"].as_str().unwrap()),
                            "{label}: {result:?}"
                        ),
                        _ => assert!(
                            matches!(result, Err(Error::ToolCancelledBeforeDispatch)),
                            "{label}: {result:?}"
                        ),
                    }
                    assert_eq!(
                        body.calls.load(Ordering::SeqCst) - before,
                        usize::from(action["status"] == "allowed"),
                        "{label}"
                    );
                }
                _ => panic!("unknown action"),
            }
        }
    }
}

#[test]
fn approval_requests_and_decisions_cannot_decode_invalid_instances() {
    let valid = request();
    assert_eq!(
        serde_json::from_value::<ToolApprovalRequest>(serde_json::to_value(&valid).unwrap())
            .unwrap(),
        valid
    );
    for input in [
        json!({"reason":"\n"}),
        json!({"reason":"x","unknown":true}),
        json!({"display_reason":{"ja":"text"}}),
        json!({"display_reason":{"en":""}}),
        json!({"display_reason":{"en":"yes","../bad":"no"}}),
        json!({"display_reason":{"en":"yes","-ja":"no"}}),
        json!({"display_reason":{"en":"yes","ja--JP":"no"}}),
        json!({"display_reason":{"en":"yes",("x".repeat(33)):"no"}}),
    ] {
        assert!(serde_json::from_value::<ToolApprovalRequest>(input).is_err());
    }
    let many = (0..17)
        .map(|n| {
            (
                if n == 0 { "en".into() } else { format!("x{n}") },
                ToolDenial::try_new("text").unwrap(),
            )
        })
        .collect();
    assert!(ToolApprovalRequest::try_new(None, many).is_err());
    assert!(
        serde_json::from_value::<ToolPreDecision>(
            json!({"kind":"ask","data":{"display_reason":{"ja":"missing English"}}})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<ToolPreDecision>(json!({"kind":"allow","extra":true})).is_err()
    );
    for decision in [
        ToolPreDecision::Allow,
        ToolPreDecision::Cancel,
        ToolPreDecision::Deny(ToolDenial::try_new("deny").unwrap()),
        ToolPreDecision::Ask(valid),
    ] {
        assert_eq!(
            serde_json::from_value::<ToolPreDecision>(serde_json::to_value(&decision).unwrap())
                .unwrap(),
            decision
        );
    }
}

struct Blocking {
    entered: Notify,
    observed: Notify,
    release: Notify,
    decision: ToolPreDecision,
    outcome: ToolApprovalOutcome,
}
impl Blocking {
    async fn wait(&self, cancel: CancellationToken) {
        self.entered.notify_one();
        cancel.cancelled().await;
        self.observed.notify_one();
        self.release.notified().await;
    }
}
#[async_trait]
impl ToolPrePolicy for Blocking {
    async fn decide(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        _: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        assert_call(call);
        self.wait(cancel).await;
        Ok(self.decision.clone())
    }
}
#[async_trait]
impl ToolApproval for Blocking {
    async fn request(
        &self,
        call: &ToolCall,
        scope: &ScopePath,
        input: &ToolApprovalRequest,
        cancel: CancellationToken,
    ) -> Result<ToolApprovalOutcome> {
        assert_call(call);
        assert_eq!(scope, &path("child"));
        assert_eq!(input, &request());
        self.wait(cancel).await;
        Ok(self.outcome)
    }
}
#[tokio::test]
async fn cancellation_waits_for_pre_policy_and_approval_quiescence_without_body_dispatch() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        for (ask, denied, outcome) in [
            (false, false, ToolApprovalOutcome::AllowedOnce),
            (false, true, ToolApprovalOutcome::AllowedOnce),
            (true, false, ToolApprovalOutcome::AllowedOnce),
            (true, false, ToolApprovalOutcome::Cancelled),
            (true, true, ToolApprovalOutcome::Rejected),
        ] {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let body = Body::new();
            let gate = Arc::new(Blocking {
                entered: Notify::new(),
                observed: Notify::new(),
                release: Notify::new(),
                decision: if denied {
                    ToolPreDecision::Deny(ToolDenial::try_new("explicit denial").unwrap())
                } else {
                    ToolPreDecision::Allow
                },
                outcome,
            });
            let registry = runtime
                .try_tool_registry_with_approval(8, gate.clone())
                .unwrap();
            let owner = runtime.try_scope(layer("child"), 8).unwrap();
            owner
                .register_tool(&registry, body.spec.clone(), body.clone())
                .unwrap();
            if ask {
                owner
                    .before_tools(
                        &registry,
                        Arc::new(Policy {
                            id: "ask".into(),
                            kind: "ask".into(),
                            trace: body.trace.clone(),
                        }),
                    )
                    .unwrap();
            } else {
                owner.before_tools(&registry, gate.clone()).unwrap();
            }
            let view = registry.view(&owner).unwrap();
            let spec = body.spec.clone();
            let cancel = CancellationToken::new();
            let token = cancel.clone();
            let task =
                tokio::spawn(async move { view.execute_checked(&spec, &call(), token).await });
            gate.entered.notified().await;
            cancel.cancel();
            gate.observed.notified().await;
            owner.dispose().await.unwrap();
            assert!(!task.is_finished());
            assert_eq!(body.calls.load(Ordering::SeqCst), 0);
            gate.release.notify_one();
            let result = task.await.unwrap();
            if denied {
                assert!(matches!(result, Err(Error::ToolDenied(_))));
            } else {
                assert!(
                    matches!(result, Err(Error::ToolCancelledBeforeDispatch)),
                    "{result:?}"
                );
            }
            assert_eq!(body.calls.load(Ordering::SeqCst), 0);
        }
    })
    .await
    .expect("cancellation must settle after release");
}

#[tokio::test]
async fn policy_registration_rejections_preserve_epochs_and_capacity() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(1).unwrap();
    let owner = runtime.try_scope(layer("child"), 8).unwrap();
    let view = registry.view(&owner).unwrap();
    let receipt = owner.before_tools(&registry, Arc::new(Delegate)).unwrap();
    let before = runtime.topology().revision().unwrap();
    let epoch = view.cache_epoch().unwrap();
    assert!(owner.before_tools(&registry, Arc::new(Delegate)).is_err());
    assert_eq!(runtime.topology().revision().unwrap(), before);
    assert_eq!(view.cache_epoch().unwrap(), epoch);
    let other = ScopedRuntime::try_new(1, 0)
        .unwrap()
        .try_scope(layer("other"), 8)
        .unwrap();
    assert!(other.before_tools(&registry, Arc::new(Delegate)).is_err());
    assert_eq!(runtime.topology().revision().unwrap(), before);
    assert!(receipt.dispose().unwrap());
    assert!(!receipt.dispose().unwrap());
    assert_ne!(view.cache_epoch().unwrap(), epoch);
    owner.dispose().await.unwrap();
    let before = runtime.topology().revision().unwrap();
    assert!(matches!(
        owner.before_tools(&registry, Arc::new(Delegate)),
        Err(Error::Cancelled)
    ));
    assert_eq!(runtime.topology().revision().unwrap(), before);
    assert!(
        runtime
            .try_tool_registry_with_approval(
                0,
                Arc::new(Approval {
                    outcome: Mutex::new(ToolApprovalOutcome::AllowedOnce),
                    trace: Arc::default()
                })
            )
            .is_err()
    );
}

struct Failing {
    panic: bool,
}
impl Failing {
    fn fail<T>(&self) -> Result<T> {
        if self.panic {
            panic!("PRIVATE host failure");
        }
        Err(Error::Adapter("PRIVATE host failure".into()))
    }
}
#[async_trait]
impl ToolPrePolicy for Failing {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        _: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        self.fail()
    }
}
#[async_trait]
impl ToolApproval for Failing {
    async fn request(
        &self,
        _: &ToolCall,
        _: &ScopePath,
        _: &ToolApprovalRequest,
        _: CancellationToken,
    ) -> Result<ToolApprovalOutcome> {
        self.fail()
    }
}
#[tokio::test]
async fn policy_and_approval_failures_are_redacted_and_fail_closed() {
    for ask in [false, true] {
        for panic in [false, true] {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let body = Body::new();
            let failure = Arc::new(Failing { panic });
            let registry = runtime
                .try_tool_registry_with_approval(8, failure.clone())
                .unwrap();
            let owner = runtime.try_scope(layer("child"), 8).unwrap();
            owner
                .register_tool(&registry, body.spec.clone(), body.clone())
                .unwrap();
            let policy: Arc<dyn ToolPrePolicy> = if ask {
                Arc::new(Policy {
                    id: "ask".into(),
                    kind: "ask".into(),
                    trace: body.trace.clone(),
                })
            } else {
                failure
            };
            owner.before_tools(&registry, policy).unwrap();
            let error = registry
                .view(&owner)
                .unwrap()
                .execute(&call(), CancellationToken::new())
                .await
                .unwrap_err();
            assert!(
                matches!(&error,Error::ToolDenied(reason) if reason.to_string()=="tool pre-execute policy failed"),
                "{error:?}"
            );
            assert!(!error.to_string().contains("PRIVATE"));
            assert_eq!(body.calls.load(Ordering::SeqCst), 0);
        }
    }
}
struct Paused {
    entered: Notify,
    release: Notify,
}
#[async_trait]
impl ToolPrePolicy for Paused {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        self.entered.notify_one();
        self.release.notified().await;
        next.run().await
    }
}
#[tokio::test]
async fn pending_admission_retains_route_and_policy_snapshot_across_reentrant_changes() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let parent = runtime.try_scope(layer("a"), 8).unwrap();
        let child = runtime.try_scope(layer("child"), 8).unwrap();
        let binding = runtime
            .topology()
            .bind_parent(path("child"), path("a"))
            .unwrap();
        let old = Body::new();
        let replacement = Body::new();
        let route = parent
            .register_tool(&registry, old.spec.clone(), old.clone())
            .unwrap();
        let pause = Arc::new(Paused {
            entered: Notify::new(),
            release: Notify::new(),
        });
        let policy = parent.before_tools(&registry, pause.clone()).unwrap();
        let view = registry.view(&child).unwrap();
        let admitted = view.clone();
        let task =
            tokio::spawn(async move { admitted.execute(&call(), CancellationToken::new()).await });
        pause.entered.notified().await;
        route.dispose().unwrap();
        policy.dispose().unwrap();
        binding.rebind(path("b")).unwrap();
        child
            .register_tool(&registry, replacement.spec.clone(), replacement.clone())
            .unwrap();
        child
            .before_tools(
                &registry,
                Arc::new(Policy {
                    id: "new deny".into(),
                    kind: "deny".into(),
                    trace: replacement.trace.clone(),
                }),
            )
            .unwrap();
        pause.release.notify_one();
        assert_eq!(task.await.unwrap().unwrap().text_content(), "body");
        assert_eq!(old.calls.load(Ordering::SeqCst), 1);
        assert_eq!(replacement.calls.load(Ordering::SeqCst), 0);
        assert!(matches!(
            view.execute(&call(), CancellationToken::new()).await,
            Err(Error::ToolDenied(_))
        ));
        assert_eq!(old.calls.load(Ordering::SeqCst), 1);
        assert_eq!(replacement.calls.load(Ordering::SeqCst), 0);
    })
    .await
    .expect("admission must settle without registry locks across callbacks");
}
