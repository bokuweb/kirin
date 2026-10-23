use kirin_core::{Error, ScopePath};
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use std::sync::Arc;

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

#[tokio::test]
async fn ordered_shadows_follow_shared_ancestry_but_retain_exact_ownership() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_registry::<String>(8).unwrap();
    let global = runtime.try_scope(layer(""), 8).unwrap();
    let a = runtime.try_scope(layer("a"), 8).unwrap();
    let b = runtime.try_scope(layer("b"), 8).unwrap();
    let child = a.try_child(layer("child"), 8).unwrap();
    let binding = runtime
        .topology()
        .write()
        .unwrap()
        .bind_parent(path("child"), path("a"))
        .unwrap();
    global
        .register_value(&registry, "shared", Arc::new("global".into()))
        .unwrap();
    global
        .register_value(&registry, "last", Arc::new("tail".into()))
        .unwrap();
    a.register_value(&registry, "shared", Arc::new("a".into()))
        .unwrap();
    b.register_value(&registry, "shared", Arc::new("b".into()))
        .unwrap();
    let old = child
        .register_value(&registry, "shared", Arc::new("child".into()))
        .unwrap();
    child
        .register_value(&registry, "new", Arc::new("extra".into()))
        .unwrap();
    let view = registry.view(&child).unwrap();
    let snapshot = view.snapshot().unwrap();
    assert_eq!(
        snapshot
            .entries()
            .map(|(n, v)| (n, v.as_str()))
            .collect::<Vec<_>>(),
        [("shared", "child"), ("last", "tail"), ("new", "extra")]
    );
    assert_eq!(snapshot.revision(), runtime.topology().revision().unwrap());
    assert!(old.dispose().unwrap());
    assert!(!old.dispose().unwrap());
    assert_eq!(
        view.get("shared").unwrap().as_deref().map(String::as_str),
        Some("a")
    );
    binding.rebind(path("b")).unwrap();
    assert_eq!(
        view.get("shared").unwrap().as_deref().map(String::as_str),
        Some("b")
    );
    child
        .register_value(&registry, "shared", Arc::new("replacement".into()))
        .unwrap();
    assert!(!old.dispose().unwrap());
    // Routing changed, but the original lifetime parent still closes the child.
    a.dispose().await.unwrap();
    assert_eq!(
        view.get("shared").unwrap().as_deref().map(String::as_str),
        Some("b")
    );
    assert_eq!(snapshot.get("shared").map(|v| v.as_str()), Some("child"));
    assert!(matches!(
        child.register_value(&registry, "late", Arc::new("late".into())),
        Err(Error::Cancelled)
    ));
    b.dispose().await.unwrap();
    assert_eq!(
        view.get("shared").unwrap().as_deref().map(String::as_str),
        Some("global")
    );
}

#[tokio::test]
async fn validation_capacity_and_foreign_runtime_reject_without_publication() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    assert!(runtime.try_registry::<String>(0).is_err());
    assert!(runtime.try_registry::<String>(257).is_err());
    let registry = runtime.try_registry::<String>(1).unwrap();
    let owner = runtime.try_scope(layer("a"), 2).unwrap();
    let view = registry.view(&owner).unwrap();
    let foreign = ScopedRuntime::try_new(1, 0)
        .unwrap()
        .try_scope(layer("a"), 2)
        .unwrap();
    assert!(matches!(registry.view(&foreign), Err(Error::Invalid(_))));
    assert!(matches!(
        foreign.register_value(&registry, "x", Arc::new("x".into())),
        Err(Error::Invalid(_))
    ));
    for name in ["", "  ", "bad\nname", &"x".repeat(129)] {
        assert!(matches!(
            owner.register_value(&registry, name, Arc::new("x".into())),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(view.get(name), Err(Error::Invalid(_))));
    }
    assert_eq!(runtime.topology().revision().unwrap(), 0);
    let first = owner
        .register_value(&registry, "x", Arc::new("first".into()))
        .unwrap();
    assert!(
        owner
            .register_value(&registry, "x", Arc::new("duplicate".into()))
            .is_err()
    );
    assert!(
        owner
            .register_value(&registry, "y", Arc::new("full".into()))
            .is_err()
    );
    assert_eq!(runtime.topology().revision().unwrap(), 1);
    assert!(first.dispose().unwrap());
    owner
        .register_value(&registry, "x", Arc::new("second".into()))
        .unwrap();
    assert!(!first.dispose().unwrap());
    drop(owner);
    assert!(view.snapshot().unwrap().is_empty());
    assert_eq!(runtime.topology().revision().unwrap(), 4);
}

#[path = "support/values_state_machine.rs"]
mod state_machine;

#[test]
fn trait_object_values_are_supported() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime
        .try_registry::<dyn std::fmt::Display + Send + Sync>(1)
        .unwrap();
    let owner = runtime.try_scope(layer("a"), 1).unwrap();
    owner
        .register_value(&registry, "formatter", Arc::new(42))
        .unwrap();
    assert_eq!(
        registry
            .view(&owner)
            .unwrap()
            .get("formatter")
            .unwrap()
            .unwrap()
            .to_string(),
        "42"
    );
}

struct OnDrop(Box<dyn Fn() + Send + Sync>);
impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0();
    }
}

#[tokio::test]
async fn reentrant_and_panicking_destructors_release_locks_and_continue_older_cleanup() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_registry::<OnDrop>(3).unwrap();
    let owner = runtime.try_scope(layer("a"), 3).unwrap();
    let events = Arc::new(std::sync::Mutex::new(vec![]));
    let log = events.clone();
    owner
        .register_value(
            &registry,
            "older",
            Arc::new(OnDrop(Box::new(move || {
                log.lock().unwrap().push("older");
            }))),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    let log = events.clone();
    owner
        .register_value(
            &registry,
            "newer",
            Arc::new(OnDrop(Box::new(move || {
                assert!(view.get("newer").unwrap().is_none());
                log.lock().unwrap().push("newer");
                panic!("destructor failure");
            }))),
        )
        .unwrap();
    assert!(matches!(owner.dispose().await, Err(Error::Integrity)));
    assert!(matches!(owner.dispose().await, Err(Error::Integrity)));
    assert_eq!(*events.lock().unwrap(), ["newer", "older"]);
    assert!(
        registry
            .view(&owner)
            .unwrap()
            .snapshot()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn owner_close_joins_an_individually_claimed_value_destructor() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_registry::<OnDrop>(1).unwrap();
    let owner = runtime.try_scope(layer("a"), 1).unwrap();
    let (started, entered) = tokio::sync::oneshot::channel();
    let started = std::sync::Mutex::new(Some(started));
    let (release, gate) = std::sync::mpsc::channel();
    let gate = std::sync::Mutex::new(gate);
    let registration = owner
        .register_value(
            &registry,
            "held",
            Arc::new(OnDrop(Box::new(move || {
                started.lock().unwrap().take().unwrap().send(()).unwrap();
                gate.lock().unwrap().recv().unwrap();
            }))),
        )
        .unwrap();
    let worker = std::thread::spawn(move || registration.dispose());
    entered.await.unwrap();
    let mut waiting = Box::pin(owner.dispose());
    let pending = tokio::select! {
        _ = &mut waiting => false,
        _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => true,
    };
    release.send(()).unwrap();
    assert!(worker.join().unwrap().unwrap());
    assert!(pending, "owner closure detached an accepted destructor");
    // Discard the first waiter; both subsequent callers join the same result.
    drop(waiting);
    let (first, second) = tokio::join!(owner.dispose(), owner.dispose());
    first.unwrap();
    second.unwrap();
    assert!(
        registry
            .view(&owner)
            .unwrap()
            .snapshot()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn registration_racing_close_cannot_leave_a_published_value() {
    for _ in 0..64 {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_registry::<usize>(1).unwrap();
        let owner = runtime.try_scope(layer("a"), 1).unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let registering = owner.clone();
        let values = registry.clone();
        let start = barrier.clone();
        let registration = std::thread::spawn(move || {
            start.wait();
            registering.register_value(&values, "race", Arc::new(1))
        });
        let closing = owner.clone();
        let start = barrier.clone();
        let shutdown = std::thread::spawn(move || {
            let executor = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            start.wait();
            executor.block_on(closing.dispose())
        });
        barrier.wait();
        let result = registration.join().unwrap();
        assert!(result.is_ok() || matches!(result, Err(Error::Cancelled)));
        shutdown.join().unwrap().unwrap();
        assert!(
            registry
                .view(&owner)
                .unwrap()
                .snapshot()
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            owner.register_value(&registry, "late", Arc::new(2)),
            Err(Error::Cancelled)
        ));
        assert!(matches!(runtime.topology().revision().unwrap(), 0 | 2));
    }
}

#[tokio::test]
async fn shared_actual_scoped_layers_histories() {
    use serde_json::Value;
    use std::collections::BTreeMap;
    let cases: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_scoped_values.json")).unwrap();
    for test in cases.as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_registry::<String>(16).unwrap();
        let names = ["", "a", "b", "child"];
        let mut owners: Vec<_> = names
            .iter()
            .map(|n| runtime.try_scope(layer(n), 16).unwrap())
            .collect();
        let mut bindings = BTreeMap::new();
        let mut handles: BTreeMap<String, ScopeRegistration> = BTreeMap::new();
        let mut snapshots = BTreeMap::new();
        for (step, command) in test["commands"].as_array().unwrap().iter().enumerate() {
            let context = format!("{}, step {step}: {command}", test["name"]);
            let node = command["scope"].as_u64().unwrap_or(0) as usize;
            let id = command["id"].as_str().unwrap_or("");
            match command["op"].as_str().unwrap() {
                "register" => {
                    let result = owners[node].register_value(
                        &registry,
                        command["name"].as_str().unwrap(),
                        Arc::new(command["value"].as_str().unwrap().into()),
                    );
                    match command["error"].as_str() {
                        Some("invalid") => {
                            assert!(matches!(result, Err(Error::Invalid(_))), "{context}")
                        }
                        Some("cancelled") => {
                            assert!(matches!(result, Err(Error::Cancelled)), "{context}")
                        }
                        None => {
                            handles.insert(id.into(), result.unwrap());
                        }
                        error => panic!("unrecognized fixture error {error:?}"),
                    }
                }
                "dispose" => {
                    handles[id].dispose().unwrap();
                }
                "forget" => {
                    handles.remove(id);
                }
                "close" => owners[node].dispose().await.unwrap(),
                "nest" => {
                    owners[node] = owners[command["parent"].as_u64().unwrap() as usize]
                        .try_child(layer(names[node]), 16)
                        .unwrap()
                }
                "bind" => {
                    bindings.insert(
                        node,
                        runtime
                            .topology()
                            .write()
                            .unwrap()
                            .bind_parent(
                                path(names[node]),
                                path(names[command["parent"].as_u64().unwrap() as usize]),
                            )
                            .unwrap(),
                    );
                }
                "rebind" => {
                    bindings[&node]
                        .rebind(path(names[command["parent"].as_u64().unwrap() as usize]))
                        .unwrap();
                }
                "capture" => {
                    snapshots.insert(
                        id.to_owned(),
                        registry.view(&owners[node]).unwrap().snapshot().unwrap(),
                    );
                }
                "check" | "check_capture" => {
                    let fresh;
                    let snapshot = if command["op"] == "check" {
                        fresh = registry.view(&owners[node]).unwrap().snapshot().unwrap();
                        &fresh
                    } else {
                        &snapshots[id]
                    };
                    let actual: Vec<_> = snapshot.entries().map(|(n, v)| (n, v.as_str())).collect();
                    assert_eq!(
                        serde_json::to_value(actual).unwrap(),
                        command["expected"],
                        "{context}"
                    );
                }
                operation => panic!("unrecognized fixture operation {operation}"),
            }
        }
        for owner in &owners {
            owner.dispose().await.unwrap();
        }
        for owner in &owners {
            assert!(registry.view(owner).unwrap().snapshot().unwrap().is_empty());
        }
    }
}
