use async_trait::async_trait;
use kirin_core::{
    Error, HarnessControl, Result, ScopePath, ToolCall, ToolResult, ToolSpec, Toolbox,
};
use kirin_runtime::{ScopedRuntime, ToolRestriction};
use kirin_skills::SkillLayer;
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[path = "support/tools_state_machine.rs"]
mod state_machine;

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
fn spec(name: &str, label: &str) -> ToolSpec {
    let mut data = ToolSpec::try_read(name, json!({"type":"object"}))
        .unwrap()
        .into_data();
    data.description = label.into();
    ToolSpec::try_new(data).unwrap()
}
struct Backend {
    definition: ToolSpec,
    calls: AtomicUsize,
}
#[async_trait]
impl Toolbox for Backend {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![self.definition.clone()])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult::text(self.definition.description.clone()))
    }
}
fn backend(name: &str, label: &str) -> Arc<Backend> {
    Arc::new(Backend {
        definition: spec(name, label),
        calls: AtomicUsize::new(0),
    })
}
async fn names(view: &dyn Toolbox) -> Vec<String> {
    view.catalog()
        .await
        .unwrap()
        .iter()
        .map(|t| t.name.clone())
        .collect()
}

#[tokio::test]
async fn restrictions_intersect_inherited_routes_but_own_routes_are_exempt() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let tools = runtime.try_tool_registry(16).unwrap();
    let global = runtime.try_scope(layer(""), 8).unwrap();
    let parent = runtime.try_scope(layer("parent"), 8).unwrap();
    let child = parent.try_child(layer("child"), 8).unwrap();
    let binding = runtime
        .topology()
        .bind_parent(path("child"), path("parent"))
        .unwrap();
    let read = backend("read", "global");
    global
        .register_tool(&tools, read.definition.clone(), read.clone())
        .unwrap();
    let write = backend("write", "global-write");
    global
        .register_tool(&tools, write.definition.clone(), write.clone())
        .unwrap();
    let filter = parent
        .restrict_tools(
            &tools,
            ToolRestriction::try_new(None, Some(vec!["read".into()])).unwrap(),
        )
        .unwrap();
    let local = backend("read", "parent");
    parent
        .register_tool(&tools, local.definition.clone(), local.clone())
        .unwrap();
    assert_eq!(
        names(&tools.view(&parent).unwrap()).await,
        ["write", "read"]
    );
    let view = tools.view(&child).unwrap();
    assert_eq!(names(&view).await, ["write"]);
    // Hidden inherited names remain valid restriction targets.
    let allow = child
        .restrict_tools(
            &tools,
            ToolRestriction::try_new(Some(vec!["read".into()]), None).unwrap(),
        )
        .unwrap();
    assert!(names(&view).await.is_empty());
    let own = backend("read", "child");
    let receipt = child
        .register_tool(&tools, own.definition.clone(), own.clone())
        .unwrap();
    assert_eq!(names(&view).await, ["read"]);
    let call = ToolCall::try_new(kirin_core::ToolCallData {
        id: "1".into(),
        name: "read".into(),
        arguments: json!({}),
    })
    .unwrap();
    assert_eq!(
        view.execute_checked(&own.definition, &call, CancellationToken::new())
            .await
            .unwrap()
            .text_content(),
        "child"
    );
    assert!(receipt.dispose().unwrap());
    assert!(matches!(
        view.execute_checked(&own.definition, &call, CancellationToken::new())
            .await,
        Err(Error::ToolDefinitionChanged)
    ));
    assert_eq!(own.calls.load(Ordering::SeqCst), 1);
    assert!(filter.dispose().unwrap());
    assert_eq!(names(&view).await, ["read"]);
    let epoch = view.cache_epoch().unwrap();
    binding.rebind(path("")).unwrap();
    assert!(view.cache_epoch().unwrap() > epoch);
    assert!(matches!(
        view.check_definition(&local.definition).await,
        Err(Error::ToolDefinitionChanged)
    ));
    assert!(allow.dispose().unwrap());
    parent.dispose().await.unwrap();
    assert_eq!(names(&view).await, ["read", "write"]);
}

#[tokio::test]
async fn invalid_restrictions_are_atomic_and_controls_use_the_same_filters() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let tools = runtime.try_tool_registry(4).unwrap();
    let global = runtime.try_scope(layer(""), 4).unwrap();
    let owner = runtime.try_scope(layer("a"), 4).unwrap();
    let own = backend("local", "local");
    owner
        .register_tool(&tools, own.definition.clone(), own)
        .unwrap();
    let epoch = runtime.topology().revision().unwrap();
    for who in [&global, &owner] {
        assert!(
            who.restrict_tools(
                &tools,
                ToolRestriction::try_new(None, Some(vec!["local".into()])).unwrap()
            )
            .is_err()
        );
    }
    assert_eq!(runtime.topology().revision().unwrap(), epoch);
    assert!(ToolRestriction::try_new(None, None).is_err());
    assert!(ToolRestriction::try_new(None, Some(vec!["run_code".into()])).is_err());
    assert!(ToolRestriction::try_new(None, Some(vec!["bad name".into()])).is_err());
    let restriction = ToolRestriction::try_new(Some(vec![]), Some(vec![])).unwrap();
    let receipt = owner.restrict_tools(&tools, restriction).unwrap();
    let view = tools.view(&owner).unwrap();
    assert!(!view.control_visible(HarnessControl::ActivateSkill));
    assert_eq!(names(&view).await, ["local"]);
    receipt.dispose().unwrap();
    assert!(view.control_visible(HarnessControl::ActivateSkill));
    assert!(
        owner
            .register_tool(
                &tools,
                spec("activate_skill", "reserved"),
                backend("read", "unused")
            )
            .is_err()
    );
    owner.dispose().await.unwrap();
    assert!(names(&view).await.is_empty());
    assert!(matches!(
        owner.restrict_tools(
            &tools,
            ToolRestriction::try_new(None, Some(vec![])).unwrap()
        ),
        Err(Error::Cancelled)
    ));
}

#[tokio::test]
async fn shared_actual_tool_runtime_histories() {
    use std::collections::BTreeMap;
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_restrictions.json")).unwrap();
    assert_eq!(
        fixture["reference_commit"],
        "687f282e8625c6b8d11ff58211a90524be2e4317"
    );
    for history in fixture["histories"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(64).unwrap();
        let owners = ["", "a", "b", "child"].map(|n| runtime.try_scope(layer(n), 64).unwrap());
        let views = owners.each_ref().map(|o| registry.view(o).unwrap());
        let binding = runtime
            .topology()
            .bind_parent(path("child"), path("a"))
            .unwrap();
        let mut receipts = BTreeMap::<String, kirin_runtime::ScopeRegistration>::new();
        let mut backends = Vec::new();
        for (step, action) in history["actions"].as_array().unwrap().iter().enumerate() {
            let index = action["scope"].as_u64().unwrap_or(0) as usize;
            let label = format!("{} action {step}", history["name"]);
            match action["op"].as_str().unwrap() {
                "register" => {
                    let source = backend(
                        action["name"].as_str().unwrap(),
                        action["label"].as_str().unwrap(),
                    );
                    let receipt = owners[index]
                        .register_tool(&registry, source.definition.clone(), source.clone())
                        .unwrap();
                    backends.push(source);
                    receipts.insert(action["id"].as_str().unwrap().into(), receipt);
                }
                "restrict" => {
                    let list = |key: &str| {
                        action.get(key).map(|v| {
                            v.as_array()
                                .unwrap()
                                .iter()
                                .map(|n| n.as_str().unwrap().into())
                                .collect()
                        })
                    };
                    let epoch = runtime.topology().revision().unwrap();
                    let result = ToolRestriction::try_new(list("allow"), list("deny"))
                        .and_then(|r| owners[index].restrict_tools(&registry, r));
                    if action["reject"] == true {
                        assert!(matches!(result, Err(Error::Invalid(_))), "{label}");
                        assert_eq!(runtime.topology().revision().unwrap(), epoch, "{label}");
                    } else {
                        receipts.insert(action["id"].as_str().unwrap().into(), result.unwrap());
                    }
                }
                "dispose" => {
                    receipts[action["id"].as_str().unwrap()].dispose().unwrap();
                }
                "rebind" => {
                    binding
                        .rebind(path(if action["parent"] == 1 { "a" } else { "b" }))
                        .unwrap();
                }
                "snapshot" => {
                    let catalog = views[index].catalog().await.unwrap();
                    let observed = catalog
                        .iter()
                        .map(|t| format!("{}:{}", t.name, t.description))
                        .collect::<Vec<_>>();
                    assert_eq!(
                        serde_json::to_value(observed).unwrap(),
                        action["expected"],
                        "{label}"
                    );
                    for name in ["read", "write", "own"] {
                        let expected = catalog.iter().find(|t| t.name == name);
                        let before = backends
                            .iter()
                            .map(|b| b.calls.load(Ordering::SeqCst))
                            .sum::<usize>();
                        let call = ToolCall::try_call("probe", name, json!({})).unwrap();
                        let result = views[index].execute(&call, CancellationToken::new()).await;
                        if let Some(expected) = expected {
                            assert_eq!(
                                result.unwrap().text_content(),
                                expected.description,
                                "{label}"
                            );
                        } else {
                            assert!(
                                matches!(result, Err(Error::ToolDefinitionChanged)),
                                "{label}"
                            );
                        }
                        let after = backends
                            .iter()
                            .map(|b| b.calls.load(Ordering::SeqCst))
                            .sum::<usize>();
                        assert_eq!(after - before, usize::from(expected.is_some()), "{label}");
                    }
                }
                op => panic!("unexpected fixture operation: {op}"),
            }
        }
    }
}

#[test]
fn restriction_deserialization_cannot_bypass_validation() {
    for value in [
        json!({}),
        json!({"allow":["bad name"]}),
        json!({"deny":["run_code"]}),
        json!({"deny":[],"typo":true}),
        json!({"allow":vec!["read";257]}),
    ] {
        assert!(serde_json::from_value::<ToolRestriction>(value).is_err());
    }
    let filter = ToolRestriction::try_new(
        Some(vec!["write".into(), "read".into(), "read".into()]),
        Some(vec![]),
    )
    .unwrap();
    let encoded = serde_json::to_value(&filter).unwrap();
    assert_eq!(encoded, json!({"allow":["read","write"],"deny":[]}));
    assert_eq!(
        serde_json::from_value::<ToolRestriction>(encoded).unwrap(),
        filter
    );
}

#[tokio::test]
async fn foreign_registries_capacity_and_owner_budget_reject_without_publication() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    assert!(runtime.try_tool_registry(0).is_err());
    assert!(runtime.try_tool_registry(257).is_err());
    let registry = runtime.try_tool_registry(2).unwrap();
    let global = runtime.try_scope(layer(""), 4).unwrap();
    let owner = runtime.try_scope(layer("a"), 1).unwrap();
    let source = backend("read", "global");
    global
        .register_tool(&registry, source.definition.clone(), source.clone())
        .unwrap();
    let receipt = owner
        .restrict_tools(
            &registry,
            ToolRestriction::try_new(None, Some(vec![])).unwrap(),
        )
        .unwrap();
    let epoch = runtime.topology().revision().unwrap();
    assert!(
        owner
            .register_tool(&registry, source.definition.clone(), source.clone())
            .is_err()
    );
    assert!(
        global
            .register_tool(&registry, spec("second", "full"), source.clone())
            .is_err()
    );
    assert_eq!(runtime.topology().revision().unwrap(), epoch);
    receipt.dispose().unwrap();
    owner
        .register_tool(&registry, source.definition.clone(), source.clone())
        .unwrap();
    let foreign = ScopedRuntime::try_new(1, 0)
        .unwrap()
        .try_tool_registry(1)
        .unwrap();
    assert!(foreign.view(&owner).is_err());
    assert!(
        global
            .register_tool(&foreign, source.definition.clone(), source)
            .is_err()
    );
}

#[tokio::test]
async fn accepted_route_is_retained_across_restriction_and_replacement() {
    use tokio::sync::Notify;
    struct Held {
        definition: ToolSpec,
        entered: Notify,
        release: Notify,
    }
    #[async_trait]
    impl Toolbox for Held {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![self.definition.clone()])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.entered.notify_one();
            self.release.notified().await;
            Ok(ToolResult::text("original"))
        }
    }
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let global = runtime.try_scope(layer(""), 4).unwrap();
    let owner = runtime.try_scope(layer("a"), 4).unwrap();
    let held = Arc::new(Held {
        definition: spec("read", "same"),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let receipt = global
        .register_tool(&registry, held.definition.clone(), held.clone())
        .unwrap();
    let view = registry.view(&owner).unwrap();
    let worker = tokio::spawn({
        let view = view.clone();
        async move {
            view.execute(
                &ToolCall::try_call("held", "read", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await
        }
    });
    held.entered.notified().await;
    receipt.dispose().unwrap();
    let replacement = backend("read", "same");
    global
        .register_tool(
            &registry,
            replacement.definition.clone(),
            replacement.clone(),
        )
        .unwrap();
    owner
        .restrict_tools(
            &registry,
            ToolRestriction::try_new(None, Some(vec!["read".into()])).unwrap(),
        )
        .unwrap();
    assert!(matches!(
        view.execute(
            &ToolCall::try_call("late", "read", json!({})).unwrap(),
            CancellationToken::new()
        )
        .await,
        Err(Error::ToolDefinitionChanged)
    ));
    held.release.notify_one();
    assert_eq!(worker.await.unwrap().unwrap().text_content(), "original");
    assert_eq!(replacement.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn adapter_epochs_guidance_and_full_definition_checks_survive_route_changes() {
    struct MutableBackend {
        definitions: std::sync::Mutex<Vec<ToolSpec>>,
        epoch: AtomicUsize,
        calls: AtomicUsize,
    }
    #[async_trait]
    impl Toolbox for MutableBackend {
        fn cache_epoch(&self) -> Result<u64> {
            Ok(self.epoch.load(Ordering::SeqCst) as u64)
        }
        fn instructions(&self) -> Result<String> {
            Ok(format!("guide-{}", self.epoch.load(Ordering::SeqCst)))
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(self.definitions.lock().unwrap().clone())
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(ToolResult::text("ok"))
        }
    }
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let global = runtime.try_scope(layer(""), 8).unwrap();
    let child = runtime.try_scope(layer("child"), 8).unwrap();
    let source = Arc::new(MutableBackend {
        definitions: std::sync::Mutex::new(vec![spec("read", "read"), spec("list", "list")]),
        epoch: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
    });
    let definitions = source.definitions.lock().unwrap().clone();
    let read = global
        .register_tool(&registry, definitions[0].clone(), source.clone())
        .unwrap();
    global
        .register_tool(&registry, definitions[1].clone(), source.clone())
        .unwrap();
    let view = registry.view(&child).unwrap();
    let clone = view.clone();
    let first = view.cache_epoch().unwrap();
    assert_eq!(clone.cache_epoch().unwrap(), first);
    assert_eq!(view.instructions().unwrap(), "guide-0"); // one contribution per backend
    source.epoch.store(1, Ordering::SeqCst);
    let second = clone.cache_epoch().unwrap();
    assert!(second > first);
    assert_eq!(view.cache_epoch().unwrap(), second);
    assert_eq!(view.instructions().unwrap(), "guide-1");
    let hidden = child
        .restrict_tools(
            &registry,
            ToolRestriction::try_new(Some(vec![]), None).unwrap(),
        )
        .unwrap();
    assert_eq!(view.instructions().unwrap(), "");
    let third = view.cache_epoch().unwrap();
    assert!(third > second);
    hidden.dispose().unwrap();
    assert!(view.cache_epoch().unwrap() > third);
    // Identical public schema, but a new registration/body must not reuse read results.
    let before = view.cache_epoch().unwrap();
    read.dispose().unwrap();
    global
        .register_tool(&registry, definitions[0].clone(), source.clone())
        .unwrap();
    assert!(view.cache_epoch().unwrap() > before);
    // A backend policy change is checked even while the published schema is retained.
    source.definitions.lock().unwrap()[0] = spec("read", "changed policy");
    let call = ToolCall::try_call("stale", "read", json!({})).unwrap();
    assert!(matches!(
        view.check_definition(&definitions[0]).await,
        Err(Error::ToolDefinitionChanged)
    ));
    assert!(matches!(
        view.execute_checked(&definitions[0], &call, CancellationToken::new())
            .await,
        Err(Error::ToolDefinitionChanged)
    ));
    assert_eq!(source.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn adapter_callbacks_can_mutate_shared_topology_without_registry_locks() {
    struct Reentrant(kirin_core::ScopeTopology);
    #[async_trait]
    impl Toolbox for Reentrant {
        fn cache_epoch(&self) -> Result<u64> {
            self.0.write()?.advance()
        }
        fn instructions(&self) -> Result<String> {
            self.0.write()?.advance()?;
            Ok("reentrant".into())
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![spec("read", "read")])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.0.write()?.advance()?;
            Ok(ToolResult::text("done"))
        }
    }
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(1).unwrap();
    let owner = runtime.try_scope(layer(""), 1).unwrap();
    let definition = spec("read", "read");
    owner
        .register_tool(
            &registry,
            definition.clone(),
            Arc::new(Reentrant(runtime.topology().clone())),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    assert!(view.cache_epoch().unwrap() > 0);
    assert_eq!(view.instructions().unwrap(), "reentrant");
    assert_eq!(
        view.execute_checked(
            &definition,
            &ToolCall::try_call("call", "read", json!({})).unwrap(),
            CancellationToken::new()
        )
        .await
        .unwrap()
        .text_content(),
        "done"
    );
}

#[tokio::test]
async fn monotonic_guards_follow_ancestry_and_cannot_be_bypassed_by_own_tools() {
    use kirin_core::ToolDenial;
    use std::sync::Mutex;
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(16).unwrap();
    let global = runtime.try_scope(layer(""), 8).unwrap();
    let a = runtime.try_scope(layer("a"), 8).unwrap();
    let b = runtime.try_scope(layer("b"), 8).unwrap();
    let child = runtime.try_scope(layer("child"), 8).unwrap();
    let binding = runtime
        .topology()
        .bind_parent(path("child"), path("a"))
        .unwrap();
    let body = backend("read", "own");
    child
        .register_tool(&registry, body.definition.clone(), body.clone())
        .unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut receipts = Vec::new();
    for (owner, label, deny) in [
        (&global, "global", false),
        (&a, "a", true),
        (&b, "b", false),
        (&child, "child", false),
    ] {
        let calls = calls.clone();
        receipts.push(
            owner
                .guard_tools(
                    &registry,
                    Arc::new(move |_: &ToolCall| {
                        calls.lock().unwrap().push(label);
                        deny.then(|| ToolDenial::try_new(label).unwrap())
                    }),
                )
                .unwrap(),
        );
    }
    let view = registry.view(&child).unwrap();
    let call = ToolCall::try_call("guarded", "read", json!({})).unwrap();
    assert!(
        matches!(view.execute(&call, CancellationToken::new()).await, Err(Error::ToolDenied(d)) if d.reason() == "a")
    );
    assert_eq!(*calls.lock().unwrap(), ["global", "a"]);
    assert_eq!(body.calls.load(Ordering::SeqCst), 0);
    assert_eq!(names(&view).await, ["read"]); // guard does not alter presentation
    calls.lock().unwrap().clear();
    binding.rebind(path("b")).unwrap();
    view.execute_checked(&body.definition, &call, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(*calls.lock().unwrap(), ["global", "b", "child"]);
    calls.lock().unwrap().clear();
    assert!(receipts[2].dispose().unwrap());
    assert!(!receipts[2].dispose().unwrap());
    b.guard_tools(
        &registry,
        Arc::new(|_: &ToolCall| Some(ToolDenial::try_new("later").unwrap())),
    )
    .unwrap();
    assert!(matches!(view.check_call(&call), Err(Error::ToolDenied(d)) if d.reason() == "later"));
    b.dispose().await.unwrap();
    calls.lock().unwrap().clear();
    view.check_call(&call).unwrap();
    assert_eq!(*calls.lock().unwrap(), ["global", "child"]);
    assert_eq!(body.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn guards_fail_closed_and_recheck_cancellation_without_holding_registry_locks() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime.try_scope(layer(""), 8).unwrap();
    let body = backend("read", "body");
    owner
        .register_tool(&registry, body.definition.clone(), body.clone())
        .unwrap();
    let view = registry.view(&owner).unwrap();
    let call = ToolCall::try_call("guarded", "read", json!({})).unwrap();
    let panic = owner
        .guard_tools(
            &registry,
            Arc::new(|_: &ToolCall| -> Option<kirin_core::ToolDenial> {
                panic!("private panic details")
            }),
        )
        .unwrap();
    assert!(
        matches!(view.execute(&call, CancellationToken::new()).await, Err(Error::ToolDenied(d)) if d.reason() == "tool guard failed")
    );
    panic.dispose().unwrap();
    let token = CancellationToken::new();
    let cancel = token.clone();
    let topology = runtime.topology().clone();
    owner
        .guard_tools(
            &registry,
            Arc::new(move |_: &ToolCall| {
                // Reentrant topology mutation must not deadlock.
                let binding = topology
                    .bind_parent(path("nested"), path("parent"))
                    .unwrap();
                binding.rebind(path("")).unwrap();
                cancel.cancel();
                None
            }),
        )
        .unwrap();
    assert!(matches!(
        view.execute_checked(&body.definition, &call, token).await,
        Err(Error::ToolCancelledBeforeDispatch)
    ));
    assert_eq!(body.calls.load(Ordering::SeqCst), 0);
    let foreign = ScopedRuntime::try_new(1, 0)
        .unwrap()
        .try_scope(layer(""), 1)
        .unwrap();
    assert!(matches!(
        foreign.guard_tools(&registry, Arc::new(|_: &ToolCall| None)),
        Err(Error::Invalid(_))
    ));
    let full = runtime.try_tool_registry(1).unwrap();
    owner
        .guard_tools(&full, Arc::new(|_: &ToolCall| None))
        .unwrap();
    let before = runtime.topology().revision().unwrap();
    assert!(matches!(
        owner.guard_tools(&full, Arc::new(|_: &ToolCall| None)),
        Err(Error::Invalid(_))
    ));
    assert_eq!(runtime.topology().revision().unwrap(), before);
}

#[tokio::test]
async fn shared_actual_tool_runtime_guard_histories() {
    use std::{collections::BTreeMap, sync::Mutex};
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_guards.json")).unwrap();
    for history in fixture["histories"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(32).unwrap();
        let owners =
            ["", "a", "b", "child"].map(|name| runtime.try_scope(layer(name), 32).unwrap());
        let views = owners.each_ref().map(|owner| registry.view(owner).unwrap());
        let binding = runtime
            .topology()
            .bind_parent(path("child"), path("a"))
            .unwrap();
        let trace = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut receipts = BTreeMap::<String, kirin_runtime::ScopeRegistration>::new();
        let mut bodies = Vec::new();
        for (step, action) in history["actions"].as_array().unwrap().iter().enumerate() {
            let label = format!("{} action {step}", history["name"]);
            let index = action["scope"].as_u64().unwrap_or(0) as usize;
            match action["op"].as_str().unwrap() {
                "tool" => {
                    let body = backend(
                        action["name"].as_str().unwrap(),
                        action["label"].as_str().unwrap(),
                    );
                    owners[index]
                        .register_tool(&registry, body.definition.clone(), body.clone())
                        .unwrap();
                    bodies.push(body);
                }
                "guard" => {
                    let id = action["id"].as_str().unwrap().to_owned();
                    let recorded = id.clone();
                    let reason = action["reason"].as_str().map(str::to_owned);
                    let name = action["name"].as_str().map(str::to_owned);
                    let flag = action["when_flag"].as_bool().unwrap_or(false);
                    let trace = trace.clone();
                    let receipt = owners[index]
                        .guard_tools(
                            &registry,
                            Arc::new(move |call: &ToolCall| {
                                trace.lock().unwrap().push(recorded.clone());
                                if name.as_ref().is_none_or(|n| n == &call.name)
                                    && (!flag || call.arguments["block"] == json!(true))
                                {
                                    reason.as_ref().map(|reason| {
                                        kirin_core::ToolDenial::try_new(reason.clone()).unwrap()
                                    })
                                } else {
                                    None
                                }
                            }),
                        )
                        .unwrap();
                    receipts.insert(id, receipt);
                }
                "remove" => {
                    receipts[action["id"].as_str().unwrap()].dispose().unwrap();
                }
                "close" => {
                    owners[index].dispose().await.unwrap();
                }
                "rebind" => {
                    binding
                        .rebind(path(if action["parent"] == json!(1) {
                            "a"
                        } else {
                            "b"
                        }))
                        .unwrap();
                }
                "call" => {
                    trace.lock().unwrap().clear();
                    let before: usize = bodies.iter().map(|b| b.calls.load(Ordering::SeqCst)).sum();
                    let call = ToolCall::try_call(
                        "fixture",
                        action["name"].as_str().unwrap_or("read"),
                        action.get("arguments").cloned().unwrap_or(json!({})),
                    )
                    .unwrap();
                    let result = views[index].execute(&call, CancellationToken::new()).await;
                    let denial = action["denial"].as_str();
                    match denial {
                        Some(reason) => assert!(
                            matches!(result,Err(Error::ToolDenied(d)) if d.reason() == reason),
                            "{label}"
                        ),
                        None => {
                            let result = result.unwrap();
                            assert!(!result.is_error, "{label}");
                            assert_eq!(
                                result.text_content(),
                                action["value"].as_str().unwrap(),
                                "{label}"
                            );
                        }
                    }
                    let after: usize = bodies.iter().map(|b| b.calls.load(Ordering::SeqCst)).sum();
                    assert_eq!(after, before + usize::from(denial.is_none()), "{label}");
                    assert_eq!(
                        serde_json::to_value(&*trace.lock().unwrap()).unwrap(),
                        action["trace"],
                        "{label}"
                    );
                }
                _ => panic!("unknown fixture action"),
            }
        }
    }
}

#[tokio::test]
async fn exact_guard_snapshot_survives_reentrant_removal_until_next_admission() {
    use std::sync::Mutex;
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_tool_registry(8).unwrap();
    let owner = runtime.try_scope(layer(""), 8).unwrap();
    let body = backend("read", "body");
    owner
        .register_tool(&registry, body.definition.clone(), body.clone())
        .unwrap();
    let removal = Arc::new(Mutex::new(None::<kirin_runtime::ScopeRegistration>));
    let receipt = removal.clone();
    owner
        .guard_tools(
            &registry,
            Arc::new(move |_: &ToolCall| {
                if let Some(receipt) = receipt.lock().unwrap().take() {
                    receipt.dispose().unwrap();
                }
                None
            }),
        )
        .unwrap();
    *removal.lock().unwrap() = Some(
        owner
            .guard_tools(
                &registry,
                Arc::new(|_: &ToolCall| {
                    Some(kirin_core::ToolDenial::try_new("retained guard").unwrap())
                }),
            )
            .unwrap(),
    );
    let view = registry.view(&owner).unwrap();
    let call = ToolCall::try_call("retained", "read", json!({})).unwrap();
    assert!(
        matches!(view.execute(&call,CancellationToken::new()).await,Err(Error::ToolDenied(d)) if d.reason() == "retained guard")
    );
    assert_eq!(body.calls.load(Ordering::SeqCst), 0);
    view.execute(&call, CancellationToken::new()).await.unwrap();
    assert_eq!(body.calls.load(Ordering::SeqCst), 1);
}
