use async_trait::async_trait;
use kirin_core::*;
use kirin_mcp::*;
use kirin_runtime::*;
use kirin_skills::*;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[path = "support/effects.rs"]
mod effects;
#[path = "support/nested.rs"]
mod nested;
#[path = "support/nested_state_machine.rs"]
mod nested_state_machine;
#[path = "support/ownership_state_machine.rs"]
mod state_machine;

#[tokio::test]
async fn generic_values_share_provider_epochs_and_owner_budget() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let owner = runtime.try_scope(layer("a"), 3).unwrap();
    let registry = runtime.try_registry::<String>(2).unwrap();
    let view = registry.view(&owner).unwrap();
    let value = owner
        .register_value(&registry, "host", Arc::new("adapter".into()))
        .unwrap();
    let (skill, _resource) = pair(&owner, "a");
    assert_eq!(view.snapshot().unwrap().revision(), 3);
    assert!(matches!(
        owner.register_value(&registry, "overflow", Arc::new("full".into())),
        Err(Error::Invalid(_))
    ));
    skill.invalidate().unwrap();
    assert_eq!(view.snapshot().unwrap().revision(), 4);
    value.dispose().unwrap();
    assert_eq!(view.snapshot().unwrap().revision(), 5);
    owner
        .register_value(&registry, "host", Arc::new("replacement".into()))
        .unwrap();
    owner.dispose().await.unwrap();
    assert_eq!(view.snapshot().unwrap().revision(), 9);
    assert!(view.snapshot().unwrap().is_empty());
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
fn skill(body: &str) -> ActiveSkill {
    ActiveSkill::try_new(ActiveSkillData {
        resource_directory: None,
        info: SkillInfo::try_new(SkillInfoData {
            display_name: None,
            name: "research".into(),
            description: body.into(),
            digest: digest(body),
            model_invocable: true,
            user_invocable: true,
        })
        .unwrap(),
        instructions: body.into(),
        allowed_tools: vec![],
        references: vec![],
    })
    .unwrap()
}
struct Provider(&'static str);
impl SkillProvider for Provider {
    fn list(&self) -> Result<SkillObservation> {
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                skill(self.0).info.clone(),
                "shared".into(),
                0.0,
                Value::Null,
            )?],
            true,
        )
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        Ok(skill(self.0))
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        Ok(self.0.into())
    }
}
#[async_trait]
impl McpResourceProvider for Provider {
    async fn request(&self, _: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
        Ok(json!({"provider": self.0}))
    }
}
fn pair(owner: &RuntimeScope, id: &'static str) -> (ScopeRegistration, ScopeRegistration) {
    (
        owner
            .register_skill_provider("shared", Arc::new(Provider(id)))
            .unwrap(),
        owner
            .register_resource("docs", Arc::new(Provider(id)))
            .unwrap(),
    )
}
async fn observe(owner: &RuntimeScope, expected: Option<&str>) {
    let snapshot = owner.skills().observe().unwrap();
    assert_eq!(
        snapshot
            .catalog()
            .iter()
            .map(|c| c.description.clone())
            .collect::<Vec<_>>(),
        expected.into_iter().map(str::to_owned).collect::<Vec<_>>()
    );
    let view = owner.resources().unwrap();
    assert_eq!(view.catalog().await.unwrap().is_empty(), expected.is_none());
    if let Some(id) = expected {
        let call = ToolCall::try_call(
            "owned-call",
            "read_mcp_resource",
            json!({"server":"docs","uri":"docs://same"}),
        )
        .unwrap();
        assert_eq!(
            view.execute(&call, CancellationToken::new())
                .await
                .unwrap()
                .data(),
            json!({"provider":id})
        );
    }
}

#[tokio::test]
async fn ancestry_changes_do_not_transfer_registration_ownership() {
    let runtime = ScopedRuntime::try_new(16, 8).unwrap();
    let first = runtime.try_scope(layer("first"), 8).unwrap();
    let second = runtime.try_scope(layer("second"), 8).unwrap();
    let child = runtime.try_scope(layer("child"), 8).unwrap();
    let binding = runtime
        .topology()
        .bind_parent(path("child"), path("first"))
        .unwrap();
    let first_handles = pair(&first, "first");
    let _second_handles = pair(&second, "second");
    observe(&child, Some("first")).await;
    binding.rebind(path("second")).unwrap();
    first.dispose().await.unwrap();
    observe(&child, Some("second")).await;
    assert!(!first_handles.0.dispose().unwrap());
    assert!(!first_handles.1.dispose().unwrap());
    assert!(matches!(
        first.register_resource("other", Arc::new(Provider("late"))),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        first.register_skill_provider("other", Arc::new(Provider("late"))),
        Err(Error::Cancelled)
    ));
    second.dispose().await.unwrap();
    second.dispose().await.unwrap();
    observe(&child, None).await;
}

#[tokio::test]
async fn final_owner_drop_withdraws_both_adapters_and_stale_handles_cannot_remove_replacements() {
    let runtime = ScopedRuntime::try_new(16, 0).unwrap();
    let owner = runtime.try_scope(layer("child"), 2).unwrap();
    let retained = owner.clone();
    let handles = pair(&owner, "first");
    drop(owner);
    observe(&retained, Some("first")).await;
    drop(retained);
    let replacement = runtime.try_scope(layer("child"), 2).unwrap();
    observe(&replacement, None).await;
    let _replacement_handles = pair(&replacement, "second");
    assert!(!handles.0.dispose().unwrap());
    assert!(!handles.1.dispose().unwrap());
    observe(&replacement, Some("second")).await;
}

#[tokio::test]
async fn stale_capabilities_cannot_remove_replacements_within_the_same_owner() {
    let runtime = ScopedRuntime::try_new(4, 0).unwrap();
    let owner = runtime.try_scope(layer("a"), 2).unwrap();
    let stale = pair(&owner, "first");
    assert!(stale.0.dispose().unwrap());
    assert!(stale.1.dispose().unwrap());
    let _replacement = pair(&owner, "second");
    let epoch = runtime.topology().revision().unwrap();
    assert!(!stale.0.dispose().unwrap());
    assert!(!stale.1.dispose().unwrap());
    assert!(!stale.0.invalidate().unwrap());
    assert_eq!(runtime.topology().revision().unwrap(), epoch);
    observe(&owner, Some("second")).await;
}

#[tokio::test]
async fn checked_limits_and_failed_admissions_preserve_existing_providers() {
    assert!(ScopedRuntime::try_new(0, 0).is_err());
    assert!(ScopedRuntime::try_new(257, 0).is_err());
    assert!(ScopedRuntime::try_new(1, 1025).is_err());
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    assert!(runtime.try_scope(layer(""), 0).is_err());
    assert!(runtime.try_scope(layer(""), 257).is_err());
    let owner = runtime.try_scope(layer(""), 1).unwrap();
    let handle = owner
        .register_resource("docs", Arc::new(Provider("first")))
        .unwrap();
    let epoch = runtime.topology().revision().unwrap();
    assert!(matches!(
        owner.register_skill_provider("shared", Arc::new(Provider("second"))),
        Err(Error::Invalid(_))
    ));
    assert_eq!(runtime.topology().revision().unwrap(), epoch);
    assert!(handle.dispose().unwrap());
    assert!(!handle.dispose().unwrap());
    assert!(
        owner
            .register_skill_provider("INVALID", Arc::new(Provider("second")))
            .is_err()
    );
    let _handle = owner
        .register_skill_provider("shared", Arc::new(Provider("second")))
        .unwrap();
    assert_eq!(owner.skills().observe().unwrap().catalog().len(), 1);
}

#[tokio::test]
async fn owned_histories_match_actual_cordis_scope_teardown() {
    let mut cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_owned_scopes.json")).unwrap();
    cases.extend(
        serde_json::from_str::<Vec<Value>>(include_str!("fixtures/deepseek_nested_scopes.json"))
            .unwrap(),
    );
    let names = ["", "a", "b", "child", "leaf"];
    for case in cases {
        let runtime = ScopedRuntime::try_new(16, 8).unwrap();
        let mut scopes: Vec<_> = names
            .iter()
            .map(|name| runtime.try_scope(layer(name), 16).unwrap())
            .collect();
        let mut bindings = std::collections::BTreeMap::new();
        let mut handles =
            std::collections::BTreeMap::<String, (ScopeRegistration, ScopeRegistration)>::new();
        for (step, command) in case["commands"].as_array().unwrap().iter().enumerate() {
            let node = command["scope"].as_u64().unwrap_or(0) as usize;
            let parent = command["parent"].as_u64().unwrap_or(0) as usize;
            let id = command["id"].as_str().unwrap_or("");
            let result = match command["op"].as_str().unwrap() {
                "register" => {
                    // The checked fixture uses these immutable provider bodies.
                    let body = match id {
                        "global" => "global",
                        "first" => "first",
                        "second" => "second",
                        "child" => "child",
                        "late" => "late",
                        "replacement" => "replacement",
                        "leaf" => "leaf",
                        _ => panic!("fixture provider"),
                    };
                    scopes[node]
                        .register_skill_provider("shared", Arc::new(Provider(body)))
                        .and_then(|s| {
                            scopes[node]
                                .register_resource("docs", Arc::new(Provider(body)))
                                .map(|r| {
                                    handles.insert(id.into(), (s, r));
                                })
                        })
                }
                "dispose_scope" => scopes[node].dispose().await,
                "nest" => scopes[parent]
                    .try_child(layer(names[node]), 16)
                    .map(|child| scopes[node] = child),
                "dispose_skill" => handles[id].0.dispose().map(|_| ()),
                "dispose_resource" => handles[id].1.dispose().map(|_| ()),
                "forget_handles" => {
                    handles.remove(id);
                    Ok(())
                }
                "bind" => runtime
                    .topology()
                    .bind_parent(path(names[node]), path(names[parent]))
                    .map(|binding| {
                        bindings.insert(node, binding);
                    }),
                "rebind" => bindings[&node].rebind(path(names[parent])).map(|_| ()),
                "check" => {
                    for (i, scope) in scopes.iter().enumerate() {
                        assert_eq!(command["skills"][i], command["resources"][i]);
                        observe(scope, command["skills"][i].as_str()).await;
                    }
                    Ok(())
                }
                _ => panic!("fixture operation"),
            };
            if command["error"] == true {
                assert!(
                    matches!(result, Err(Error::Cancelled)),
                    "{} step {step}",
                    case["name"]
                );
            } else {
                result.unwrap_or_else(|error| panic!("{} step {step}: {error}", case["name"]));
            }
        }
    }
}

struct AsyncProvider {
    skill_entered: Arc<tokio::sync::Notify>,
    resource_entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}
#[async_trait]
impl AsyncSkillProvider for AsyncProvider {
    async fn list(&self, _: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
        Provider("first").list()
    }
    async fn get(
        &self,
        _: &SkillCandidate,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<ActiveSkill> {
        self.skill_entered.notify_one();
        self.release.notified().await;
        Ok(skill("first"))
    }
    async fn reference(
        &self,
        _: &SkillCandidate,
        _: &str,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<String> {
        Ok("first".into())
    }
}
#[async_trait]
impl McpResourceProvider for AsyncProvider {
    async fn request(&self, _: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
        self.resource_entered.notify_one();
        self.release.notified().await;
        Ok(json!({"provider":"first"}))
    }
}

#[tokio::test]
async fn closing_cancels_stale_skill_reads_but_preserves_accepted_mcp_request() {
    use std::time::Duration;
    let runtime = ScopedRuntime::try_new(8, 8).unwrap();
    let owner = runtime.try_scope(layer("a"), 2).unwrap();
    let provider = Arc::new(AsyncProvider {
        skill_entered: Arc::new(tokio::sync::Notify::new()),
        resource_entered: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
    });
    owner
        .register_async_skill_provider("shared", provider.clone())
        .unwrap();
    owner.register_resource("docs", provider.clone()).unwrap();
    let view = runtime.skill_layers().view_in(
        layer("a"),
        SkillLookup::try_new(std::env::temp_dir()).unwrap(),
    );
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let loading = tokio::spawn(async move {
        view.activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), provider.skill_entered.notified())
        .await
        .unwrap();
    let resource_view = owner.resources().unwrap();
    let reading = tokio::spawn(async move {
        let call = ToolCall::try_call(
            "owned-call",
            "read_mcp_resource",
            json!({"server":"docs","uri":"docs://same"}),
        )
        .unwrap();
        resource_view.execute(&call, CancellationToken::new()).await
    });
    tokio::time::timeout(Duration::from_secs(5), provider.resource_entered.notified())
        .await
        .unwrap();
    owner.dispose().await.unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), loading)
            .await
            .unwrap()
            .unwrap(),
        Err(Error::Integrity)
    ));
    assert!(!reading.is_finished());
    provider.release.notify_waiters();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), reading)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .data(),
        json!({"provider":"first"})
    );
    observe(&owner, None).await;
}

struct DropProvider {
    id: &'static str,
    log: Arc<std::sync::Mutex<Vec<&'static str>>>,
    reenter: Option<ScopeRegistration>,
    gate: Option<(
        Arc<tokio::sync::Notify>,
        std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    )>,
}
#[async_trait]
impl McpResourceProvider for DropProvider {
    async fn request(&self, _: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
        Ok(Value::Null)
    }
}
impl Drop for DropProvider {
    fn drop(&mut self) {
        self.log.lock().unwrap().push(self.id);
        if let Some(handle) = &self.reenter {
            assert!(!handle.dispose().unwrap());
            assert!(!handle.invalidate().unwrap());
        }
        if let Some((entered, release)) = &self.gate {
            entered.notify_one();
            release
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
        }
    }
}

#[tokio::test]
async fn concurrent_disposers_join_reentrant_teardown_in_reverse_order() {
    use std::time::Duration;
    let runtime = ScopedRuntime::try_new(8, 0).unwrap();
    let owner = runtime.try_scope(layer("a"), 3).unwrap();
    let log = Arc::new(std::sync::Mutex::new(vec![]));
    let first = owner
        .register_resource(
            "first",
            Arc::new(DropProvider {
                id: "first",
                log: log.clone(),
                reenter: None,
                gate: None,
            }),
        )
        .unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release, receiver) = std::sync::mpsc::channel();
    owner
        .register_resource(
            "middle",
            Arc::new(DropProvider {
                id: "middle",
                log: log.clone(),
                reenter: Some(first),
                gate: Some((entered.clone(), std::sync::Mutex::new(receiver))),
            }),
        )
        .unwrap();
    owner
        .register_resource(
            "last",
            Arc::new(DropProvider {
                id: "last",
                log: log.clone(),
                reenter: None,
                gate: None,
            }),
        )
        .unwrap();
    let first_disposal = tokio::task::spawn_blocking({
        let owner = owner.clone();
        let handle = tokio::runtime::Handle::current();
        move || handle.block_on(owner.dispose())
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    assert_eq!(*log.lock().unwrap(), vec!["last", "middle"]);
    let mut second_disposal = tokio::spawn({
        let owner = owner.clone();
        async move { owner.dispose().await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut second_disposal)
            .await
            .is_err()
    );
    assert!(matches!(
        owner.register_resource("late", Arc::new(Provider("late"))),
        Err(Error::Cancelled)
    ));
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), first_disposal)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), second_disposal)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(*log.lock().unwrap(), vec!["last", "middle", "first"]);
}

#[tokio::test]
async fn closing_joins_individual_disposal_already_in_progress() {
    use std::time::Duration;
    let runtime = ScopedRuntime::try_new(8, 0).unwrap();
    let owner = runtime.try_scope(layer("a"), 1).unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release, receiver) = std::sync::mpsc::channel();
    let registration = owner
        .register_resource(
            "docs",
            Arc::new(DropProvider {
                id: "only",
                log: Arc::default(),
                reenter: None,
                gate: Some((entered.clone(), std::sync::Mutex::new(receiver))),
            }),
        )
        .unwrap();
    let individual = tokio::task::spawn_blocking(move || registration.dispose());
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let mut closing = tokio::spawn({
        let owner = owner.clone();
        async move { owner.dispose().await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut closing)
            .await
            .is_err()
    );
    closing.abort();
    assert!(closing.await.unwrap_err().is_cancelled());
    // Cancelling one joiner cannot strand the close or reopen admission.
    assert!(matches!(
        owner.register_resource("late", Arc::new(Provider("late"))),
        Err(Error::Cancelled)
    ));
    let closing = tokio::spawn({
        let owner = owner.clone();
        async move { owner.dispose().await }
    });
    release.send(()).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), individual)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(5), closing)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn racing_registration_and_close_never_leaks_a_provider() {
    for resource in [false, true] {
        for _ in 0..32 {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let owner = runtime.try_scope(layer("a"), 1).unwrap();
            let gate = std::sync::Barrier::new(2);
            let executor = tokio::runtime::Handle::current();
            let registration = std::thread::scope(|threads| {
                let registering = threads.spawn(|| {
                    gate.wait();
                    if resource {
                        owner.register_resource("docs", Arc::new(Provider("first")))
                    } else {
                        owner.register_skill_provider("shared", Arc::new(Provider("first")))
                    }
                });
                let closing = threads.spawn(|| {
                    gate.wait();
                    executor.block_on(owner.dispose())
                });
                let result = registering.join().unwrap();
                closing.join().unwrap().unwrap();
                result
            });
            match registration {
                Ok(handle) => assert!(!handle.dispose().unwrap()),
                Err(error) => assert!(matches!(error, Error::Cancelled)),
            }
            observe(&owner, None).await;
            let replacement = runtime.try_scope(layer("a"), 2).unwrap();
            let _handles = pair(&replacement, "second");
            observe(&replacement, Some("second")).await;
        }
    }
}
