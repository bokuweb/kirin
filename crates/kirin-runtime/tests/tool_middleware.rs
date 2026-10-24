use async_trait::async_trait;
use kirin_core::{Error, Result, ScopePath, ToolCall, ToolDenial, ToolResult, ToolSpec, Toolbox};
use kirin_runtime::{ScopedRuntime, ToolMiddleware, ToolNext};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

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
struct Body {
    spec: ToolSpec,
    trace: Arc<Mutex<Vec<String>>>,
    calls: AtomicUsize,
    failures: AtomicUsize,
}
impl Body {
    fn new(failures: usize) -> Arc<Self> {
        Arc::new(Self {
            spec: ToolSpec::try_read("read", json!({"type":"object"})).unwrap(),
            trace: Arc::default(),
            calls: AtomicUsize::new(0),
            failures: AtomicUsize::new(failures),
        })
    }
}
#[async_trait]
impl Toolbox for Body {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.spec.clone()])
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        assert_eq!(call.id, "original");
        assert_eq!(call.arguments, json!({"marker":"original"}));
        assert_eq!(call.name, "read");
        self.trace.lock().unwrap().push("body".into());
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self
            .failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            Ok(ToolResult::error("transient body"))
        } else {
            Ok(ToolResult::text("body"))
        }
    }
}
struct Wrapper {
    id: String,
    kind: String,
    trace: Arc<Mutex<Vec<String>>>,
}
#[async_trait]
impl ToolMiddleware for Wrapper {
    async fn execute(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        assert_eq!(call.id, "original");
        assert_eq!(call.arguments, json!({"marker":"original"}));
        assert_eq!(call.name, "read");
        self.trace.lock().unwrap().push(format!("{}+", self.id));
        let result = match self.kind.as_str() {
            "short" => Ok(ToolResult::text("short")),
            "deny" => Ok(ToolResult::error("denied")),
            _ => {
                let mut result = next.run().await;
                if self.kind == "retry" && result.as_ref().is_ok_and(|r| r.is_error) {
                    result = next.run().await;
                }
                result
            }
        };
        self.trace.lock().unwrap().push(format!("{}-", self.id));
        result
    }
}
fn call() -> ToolCall {
    ToolCall::try_call("original", "read", json!({"marker":"original"})).unwrap()
}

#[tokio::test]
async fn shared_actual_runtime_histories() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_middleware.json")).unwrap();
    for history in fixture["histories"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(32).unwrap();
        let owners =
            ["", "a", "b", "child"].map(|name| runtime.try_scope(layer(name), 32).unwrap());
        let binding = runtime
            .topology()
            .bind_parent(path("child"), path("a"))
            .unwrap();
        let body = Body::new(history["failures"].as_u64().unwrap_or(0) as usize);
        owners[0]
            .register_tool(&registry, body.spec.clone(), body.clone())
            .unwrap();
        let mut receipts = std::collections::BTreeMap::new();
        for (index, action) in history["actions"].as_array().unwrap().iter().enumerate() {
            let scope = action["scope"].as_u64().unwrap_or(0) as usize;
            match action["op"].as_str().unwrap() {
                "wrap" => {
                    let receipt = owners[scope]
                        .wrap_tools(
                            &registry,
                            Arc::new(Wrapper {
                                id: action["id"].as_str().unwrap().into(),
                                kind: action["kind"].as_str().unwrap().into(),
                                trace: body.trace.clone(),
                            }),
                        )
                        .unwrap();
                    receipts.insert(action["id"].as_str().unwrap().to_owned(), receipt);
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
                "call" => {
                    body.trace.lock().unwrap().clear();
                    let before = body.calls.load(Ordering::SeqCst);
                    let view = registry.view(&owners[scope]).unwrap();
                    let result = view
                        .execute_checked(&body.spec, &call(), CancellationToken::new())
                        .await
                        .unwrap();
                    let label = format!("{} action {index}", history["name"]);
                    assert_eq!(
                        json!(*body.trace.lock().unwrap()),
                        action["trace"],
                        "{label}"
                    );
                    assert_eq!(
                        result.text_content(),
                        action["value"].as_str().unwrap(),
                        "{label}"
                    );
                    assert_eq!(
                        result.is_error,
                        action["error"].as_bool().unwrap(),
                        "{label}"
                    );
                    assert_eq!(
                        body.calls.load(Ordering::SeqCst) - before,
                        action["bodies"].as_u64().unwrap() as usize,
                        "{label}"
                    );
                }
                op => panic!("unknown op {op}"),
            }
        }
    }
}

struct FalseNoDispatch {
    after: bool,
    changed: bool,
    panic: bool,
}
#[async_trait]
impl ToolMiddleware for FalseNoDispatch {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        if self.after {
            next.run().await?;
        }
        assert!(!self.panic, "PRIVATE panic reason");
        if self.changed {
            Err(Error::ToolDefinitionChanged)
        } else {
            Err(Error::ToolDenied(
                ToolDenial::try_new("host rejection").unwrap(),
            ))
        }
    }
}
#[tokio::test]
async fn no_dispatch_errors_cannot_erase_an_already_invoked_body_and_panics_are_redacted() {
    for after in [false, true] {
        for changed in [false, true] {
            for panic in [false, true] {
                let runtime = ScopedRuntime::try_new(1, 0).unwrap();
                let registry = runtime.try_tool_registry(4).unwrap();
                let owner = runtime.try_scope(layer(""), 4).unwrap();
                let body = Body::new(0);
                owner
                    .register_tool(&registry, body.spec.clone(), body.clone())
                    .unwrap();
                owner
                    .wrap_tools(
                        &registry,
                        Arc::new(FalseNoDispatch {
                            after,
                            changed,
                            panic,
                        }),
                    )
                    .unwrap();
                let error = registry
                    .view(&owner)
                    .unwrap()
                    .execute(&call(), CancellationToken::new())
                    .await
                    .unwrap_err();
                assert_eq!(body.calls.load(Ordering::SeqCst), usize::from(after));
                assert!(!error.to_string().contains("PRIVATE"));
                match (after || panic, changed, error) {
                    (true, _, Error::Adapter(_))
                    | (false, true, Error::ToolDefinitionChanged)
                    | (false, false, Error::ToolDenied(_)) => {}
                    (_, _, error) => panic!("unexpected {error:?}"),
                }
            }
        }
    }
}

struct MergeCancellation(CancellationToken);

struct RejectingBackend {
    body: Arc<Body>,
    denials: AtomicUsize,
    attempts: AtomicUsize,
    cancelled: bool,
}
#[async_trait]
impl Toolbox for RejectingBackend {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        self.body.catalog().await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        self.body.execute(call, cancel).await
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        self.check_definition(expected).await?;
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self
            .denials
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            if self.cancelled {
                Err(Error::ToolCancelledBeforeDispatch)
            } else {
                Err(Error::ToolDenied(
                    ToolDenial::try_new("backend admission").unwrap(),
                ))
            }
        } else {
            self.execute(call, cancel).await
        }
    }
}
struct DelegateTwiceThenDeny;
#[async_trait]
impl ToolMiddleware for DelegateTwiceThenDeny {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        let _ = next.run().await;
        let _ = next.run().await;
        Err(Error::ToolDenied(
            ToolDenial::try_new("wrapper rejection").unwrap(),
        ))
    }
}
#[tokio::test]
async fn effect_accounting_distinguishes_backend_rejections_from_retried_dispatch() {
    for cancelled in [false, true] {
        for denials in 0..=2 {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let registry = runtime.try_tool_registry(4).unwrap();
            let owner = runtime.try_scope(layer(""), 4).unwrap();
            let body = Body::new(0);
            let backend = Arc::new(RejectingBackend {
                body: body.clone(),
                denials: AtomicUsize::new(denials),
                attempts: AtomicUsize::new(0),
                cancelled,
            });
            owner
                .register_tool(&registry, body.spec.clone(), backend.clone())
                .unwrap();
            owner
                .wrap_tools(&registry, Arc::new(DelegateTwiceThenDeny))
                .unwrap();
            let error = registry
                .view(&owner)
                .unwrap()
                .execute(&call(), CancellationToken::new())
                .await
                .unwrap_err();
            assert_eq!(backend.attempts.load(Ordering::SeqCst), 2);
            assert_eq!(body.calls.load(Ordering::SeqCst), 2 - denials);
            if denials == 2 {
                assert!(matches!(error, Error::ToolDenied(_)));
            } else {
                assert!(matches!(error, Error::Adapter(_)));
            }
        }
    }
}
#[async_trait]
impl ToolMiddleware for MergeCancellation {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        next.run_with_cancellation(self.0.clone()).await
    }
}

#[tokio::test]
async fn already_cancelled_additional_token_prevents_inner_wrapper_and_body() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let owner = runtime.try_scope(layer(""), 4).unwrap();
    let body = Body::new(0);
    owner
        .register_tool(&registry, body.spec.clone(), body.clone())
        .unwrap();
    let additional = CancellationToken::new();
    additional.cancel();
    owner
        .wrap_tools(&registry, Arc::new(MergeCancellation(additional)))
        .unwrap();
    owner
        .wrap_tools(
            &registry,
            Arc::new(Wrapper {
                id: "inner".into(),
                kind: "delegate".into(),
                trace: body.trace.clone(),
            }),
        )
        .unwrap();
    let caller = CancellationToken::new();
    assert!(matches!(
        registry
            .view(&owner)
            .unwrap()
            .execute(&call(), caller.clone())
            .await,
        Err(Error::Cancelled)
    ));
    assert!(!caller.is_cancelled());
    assert!(body.trace.lock().unwrap().is_empty());
    assert_eq!(body.calls.load(Ordering::SeqCst), 0);
}
struct WaitingBody {
    spec: ToolSpec,
    started: Arc<tokio::sync::Notify>,
    cancelled: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}
#[async_trait]
impl Toolbox for WaitingBody {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.spec.clone()])
    }
    async fn execute(&self, _: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        self.started.notify_one();
        cancel.cancelled().await;
        self.cancelled.notify_one();
        self.release.notified().await;
        Ok(ToolResult::text("completed after cancellation"))
    }
}
async fn notified(notify: &tokio::sync::Notify) {
    tokio::time::timeout(std::time::Duration::from_secs(5), notify.notified())
        .await
        .unwrap();
}
#[tokio::test]
async fn replacement_cancellation_cannot_detach_caller_and_relay_waits_for_quiescence() {
    for cancel_caller in [false, true] {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(4).unwrap();
        let owner = runtime.try_scope(layer(""), 4).unwrap();
        let body = Arc::new(WaitingBody {
            spec: Body::new(0).spec.clone(),
            started: Arc::default(),
            cancelled: Arc::default(),
            release: Arc::default(),
        });
        owner
            .register_tool(&registry, body.spec.clone(), body.clone())
            .unwrap();
        let additional = CancellationToken::new();
        owner
            .wrap_tools(&registry, Arc::new(MergeCancellation(additional.clone())))
            .unwrap();
        let caller = CancellationToken::new();
        let token = caller.clone();
        let view = registry.view(&owner).unwrap();
        let task = tokio::spawn(async move { view.execute(&call(), token).await });
        notified(&body.started).await;
        // Teardown withdraws future admissions but cannot release this call's
        // captured route/wrapper or allow it to detach the caller signal.
        owner.dispose().await.unwrap();
        if cancel_caller {
            caller.cancel();
        } else {
            additional.cancel();
        }
        notified(&body.cancelled).await;
        assert!(!task.is_finished(), "cancellation abandoned a live body");
        body.release.notify_one();
        assert!(matches!(task.await.unwrap(), Err(Error::Cancelled)));
        assert!(!caller.is_cancelled() || cancel_caller);
    }
}

struct AfterBody {
    ready: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    error: bool,
}
#[async_trait]
impl ToolMiddleware for AfterBody {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        let result = next.run().await?;
        self.ready.notify_one();
        self.release.notified().await;
        if self.error {
            Ok(ToolResult::error("policy feedback"))
        } else {
            Ok(result)
        }
    }
}
#[tokio::test]
async fn caller_cancellation_after_body_replaces_only_a_successful_wrapper_outcome() {
    for error in [false, true] {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(4).unwrap();
        let owner = runtime.try_scope(layer(""), 4).unwrap();
        let body = Body::new(0);
        owner
            .register_tool(&registry, body.spec.clone(), body.clone())
            .unwrap();
        let wrapper = Arc::new(AfterBody {
            ready: Arc::default(),
            release: Arc::default(),
            error,
        });
        owner.wrap_tools(&registry, wrapper.clone()).unwrap();
        let caller = CancellationToken::new();
        let token = caller.clone();
        let view = registry.view(&owner).unwrap();
        let task = tokio::spawn(async move { view.execute(&call(), token).await });
        notified(&wrapper.ready).await;
        caller.cancel();
        wrapper.release.notify_one();
        match task.await.unwrap() {
            Ok(result) => {
                assert!(error);
                assert!(result.is_error);
                assert_eq!(result.text_content(), "policy feedback");
            }
            Err(Error::Cancelled) => assert!(!error),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(body.calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn guards_and_precancellation_run_before_any_short_circuit_wrapper() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(4).unwrap();
    let owner = runtime.try_scope(layer(""), 4).unwrap();
    let body = Body::new(0);
    owner
        .register_tool(&registry, body.spec.clone(), body.clone())
        .unwrap();
    owner
        .wrap_tools(
            &registry,
            Arc::new(Wrapper {
                id: "short".into(),
                kind: "short".into(),
                trace: body.trace.clone(),
            }),
        )
        .unwrap();
    owner
        .guard_tools(
            &registry,
            Arc::new(|_: &ToolCall| Some(ToolDenial::try_new("mandatory").unwrap())),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    assert!(matches!(
        view.execute(&call(), CancellationToken::new()).await,
        Err(Error::ToolDenied(_))
    ));
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        view.execute_checked(&body.spec, &call(), cancelled).await,
        Err(Error::Cancelled)
    ));
    assert!(body.trace.lock().unwrap().is_empty());
}

struct Reentrant {
    runtime: ScopedRuntime,
    registry: kirin_runtime::ScopedToolRegistry,
    owner: kirin_runtime::RuntimeScope,
    remove: Mutex<Vec<kirin_runtime::ScopeRegistration>>,
    replacement: Arc<Body>,
}
#[async_trait]
impl ToolMiddleware for Reentrant {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        // No topology/registry lock may be held across callbacks or destruction.
        let _ = self.runtime.topology().revision()?;
        for receipt in self.remove.lock().unwrap().drain(..) {
            receipt.dispose()?;
        }
        self.owner.register_tool(
            &self.registry,
            self.replacement.spec.clone(),
            self.replacement.clone(),
        )?;
        next.run().await
    }
}
#[tokio::test]
async fn reentrant_replacement_and_removal_keep_the_admitted_route_and_waterfall() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime.try_scope(layer(""), 8).unwrap();
    let old = Body::new(0);
    let new = Body::new(0);
    let route = owner
        .register_tool(&registry, old.spec.clone(), old.clone())
        .unwrap();
    let wrapper = Arc::new(Reentrant {
        runtime: runtime.clone(),
        registry: registry.clone(),
        owner: owner.clone(),
        remove: Mutex::new(vec![route]),
        replacement: new.clone(),
    });
    let outer = owner.wrap_tools(&registry, wrapper.clone()).unwrap();
    let inner = owner
        .wrap_tools(
            &registry,
            Arc::new(Wrapper {
                id: "inner".into(),
                kind: "delegate".into(),
                trace: old.trace.clone(),
            }),
        )
        .unwrap();
    wrapper.remove.lock().unwrap().extend([outer, inner]);
    let view = registry.view(&owner).unwrap();
    view.execute(&call(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(*old.trace.lock().unwrap(), ["inner+", "body", "inner-"]);
    assert_eq!(old.calls.load(Ordering::SeqCst), 1);
    assert_eq!(new.calls.load(Ordering::SeqCst), 0);
    view.execute(&call(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(new.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wrappers_share_capacity_and_foreign_or_closed_registration_is_atomic() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(1).unwrap();
    let owner = runtime.try_scope(layer(""), 4).unwrap();
    let other = ScopedRuntime::try_new(1, 0).unwrap();
    let foreign = other.try_scope(layer(""), 4).unwrap();
    let wrapper = Arc::new(Wrapper {
        id: "x".into(),
        kind: "short".into(),
        trace: Arc::default(),
    });
    let revision = runtime.topology().revision().unwrap();
    assert!(matches!(
        foreign.wrap_tools(&registry, wrapper.clone()),
        Err(Error::Invalid(_))
    ));
    assert_eq!(runtime.topology().revision().unwrap(), revision);
    let receipt = owner.wrap_tools(&registry, wrapper.clone()).unwrap();
    let revision = runtime.topology().revision().unwrap();
    assert!(matches!(
        owner.wrap_tools(&registry, wrapper.clone()),
        Err(Error::Invalid(_))
    ));
    assert_eq!(runtime.topology().revision().unwrap(), revision);
    assert!(receipt.dispose().unwrap());
    assert!(!receipt.dispose().unwrap());
    owner.dispose().await.unwrap();
    let revision = runtime.topology().revision().unwrap();
    assert!(matches!(
        owner.wrap_tools(&registry, wrapper),
        Err(Error::Cancelled)
    ));
    assert_eq!(runtime.topology().revision().unwrap(), revision);
}
