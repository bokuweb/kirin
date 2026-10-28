use kirin_core::Error;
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
fn observed(snapshot: &ScopedAnonymousSnapshot<usize>) -> Vec<usize> {
    snapshot.values().map(|value| **value).collect()
}

#[path = "support/anonymous_state_machine.rs"]
mod state_machine;

#[tokio::test]
async fn equal_values_keep_independent_order_and_ownership() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_anonymous_registry::<usize>(8).unwrap();
    let global = runtime.try_scope(layer(""), 4).unwrap();
    let a = runtime.try_scope(layer("a"), 4).unwrap();
    let child = a.try_child(layer("child"), 4).unwrap();
    let b = runtime.try_scope(layer("b"), 4).unwrap();
    let binding = runtime
        .topology()
        .write()
        .unwrap()
        .bind_parent(
            kirin_core::ScopePath::try_new(vec!["child".into()]).unwrap(),
            kirin_core::ScopePath::try_new(vec!["a".into()]).unwrap(),
        )
        .unwrap();
    global.append_value(&registry, Arc::new(0)).unwrap();
    let same = Arc::new(1);
    let first = a.append_value(&registry, same.clone()).unwrap();
    a.append_value(&registry, same).unwrap();
    b.append_value(&registry, Arc::new(2)).unwrap();
    child.append_value(&registry, Arc::new(3)).unwrap();
    let view = registry.view(&child).unwrap();
    let retained = view.snapshot().unwrap();
    assert_eq!(observed(&retained), [0, 1, 1, 3]);
    assert!(first.dispose().unwrap());
    assert!(!first.dispose().unwrap());
    assert_eq!(observed(&view.snapshot().unwrap()), [0, 1, 3]);
    a.append_value(&registry, Arc::new(4)).unwrap();
    assert!(!first.dispose().unwrap());
    assert_eq!(observed(&view.snapshot().unwrap()), [0, 1, 4, 3]);
    let publication_order = view.snapshot_registration_order().unwrap();
    assert_eq!(observed(&publication_order), [0, 1, 3, 4]);
    binding
        .rebind(kirin_core::ScopePath::try_new(vec!["b".into()]).unwrap())
        .unwrap();
    assert_eq!(observed(&view.snapshot().unwrap()), [0, 2, 3]);
    a.dispose().await.unwrap();
    assert_eq!(observed(&view.snapshot().unwrap()), [0, 2]);
    assert_eq!(observed(&retained), [0, 1, 1, 3]);
    assert_eq!(observed(&publication_order), [0, 1, 3, 4]);
    assert!(matches!(
        child.append_value(&registry, Arc::new(9)),
        Err(Error::Cancelled)
    ));
    b.dispose().await.unwrap();
    assert_eq!(observed(&view.snapshot().unwrap()), [0]);
    drop(global);
    assert!(view.snapshot().unwrap().is_empty());
}

#[test]
fn checked_capacity_foreign_owners_and_shared_budget_do_not_publish_on_rejection() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    assert!(runtime.try_anonymous_registry::<usize>(0).is_err());
    assert!(runtime.try_anonymous_registry::<usize>(257).is_err());
    let registry = runtime.try_anonymous_registry::<usize>(1).unwrap();
    let named = runtime.try_registry::<usize>(1).unwrap();
    let owner = runtime.try_scope(layer("a"), 1).unwrap();
    let foreign = ScopedRuntime::try_new(1, 0)
        .unwrap()
        .try_scope(layer("a"), 1)
        .unwrap();
    assert!(matches!(registry.view(&foreign), Err(Error::Invalid(_))));
    assert!(matches!(
        foreign.append_value(&registry, Arc::new(1)),
        Err(Error::Invalid(_))
    ));
    assert_eq!(runtime.topology().revision().unwrap(), 0);
    let first = owner.append_value(&registry, Arc::new(1)).unwrap();
    assert!(owner.register_value(&named, "x", Arc::new(2)).is_err());
    let other = runtime.try_scope(layer("b"), 1).unwrap();
    assert!(other.append_value(&registry, Arc::new(1)).is_err());
    assert_eq!(runtime.topology().revision().unwrap(), 1);
    assert!(first.dispose().unwrap());
    let last = other.append_value(&registry, Arc::new(1)).unwrap();
    assert!(!first.dispose().unwrap());
    assert_eq!(
        observed(&registry.view(&other).unwrap().snapshot().unwrap()),
        [1]
    );
    assert!(last.dispose().unwrap());
    assert_eq!(runtime.topology().revision().unwrap(), 4);
}

#[tokio::test]
async fn shared_actual_anonymous_layers_histories() {
    use serde_json::Value;
    use std::collections::BTreeMap;
    let cases: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_anonymous_values.json")).unwrap();
    for test in cases.as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_anonymous_registry::<usize>(16).unwrap();
        let names = ["", "a", "b", "child"];
        let mut owners: Vec<_> = names
            .iter()
            .map(|name| runtime.try_scope(layer(name), 16).unwrap())
            .collect();
        let path =
            |node| kirin_core::ScopePath::try_new(layer(names[node]).path().to_vec()).unwrap();
        let mut bindings = BTreeMap::new();
        let mut handles: BTreeMap<String, ScopeRegistration> = BTreeMap::new();
        let mut retained = BTreeMap::new();
        for (step, command) in test["commands"].as_array().unwrap().iter().enumerate() {
            let context = format!("{}, step {step}: {command}", test["name"]);
            let node = command["scope"].as_u64().unwrap_or(0) as usize;
            let id = command["id"].as_str().unwrap_or("");
            match command["op"].as_str().unwrap() {
                "append" => {
                    let result = owners[node].append_value(
                        &registry,
                        Arc::new(command["value"].as_u64().unwrap() as usize),
                    );
                    match command["error"].as_str() {
                        Some("cancelled") => {
                            assert!(matches!(result, Err(Error::Cancelled)), "{context}")
                        }
                        None => {
                            handles.insert(id.into(), result.unwrap());
                        }
                        error => panic!("unrecognized error {error:?}"),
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
                                path(node),
                                path(command["parent"].as_u64().unwrap() as usize),
                            )
                            .unwrap(),
                    );
                }
                "rebind" => {
                    bindings[&node]
                        .rebind(path(command["parent"].as_u64().unwrap() as usize))
                        .unwrap();
                }
                "capture" => {
                    retained.insert(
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
                        &retained[id]
                    };
                    assert_eq!(
                        serde_json::to_value(observed(snapshot)).unwrap(),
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

#[test]
fn trait_objects_and_panicking_reentrant_destructors_use_common_cleanup() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime
        .try_anonymous_registry::<dyn std::fmt::Display + Send + Sync>(1)
        .unwrap();
    let owner = runtime.try_scope(layer("a"), 1).unwrap();
    owner.append_value(&registry, Arc::new(42)).unwrap();
    assert_eq!(
        registry
            .view(&owner)
            .unwrap()
            .snapshot()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .to_string(),
        "42"
    );

    struct OnDrop(Box<dyn Fn() + Send + Sync>);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            self.0();
        }
    }
    let registry = runtime.try_anonymous_registry::<OnDrop>(2).unwrap();
    let owner = runtime.try_scope(layer("b"), 2).unwrap();
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = dropped.clone();
    owner
        .append_value(
            &registry,
            Arc::new(OnDrop(Box::new(move || {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }))),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    owner
        .append_value(
            &registry,
            Arc::new(OnDrop(Box::new(move || {
                assert_eq!(view.snapshot().unwrap().len(), 1);
                panic!("fixture destructor failure");
            }))),
        )
        .unwrap();
    assert!(matches!(
        futures::executor::block_on(owner.dispose()),
        Err(Error::Integrity)
    ));
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    assert!(matches!(
        futures::executor::block_on(owner.dispose()),
        Err(Error::Integrity)
    ));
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
fn concurrent_equal_appends_respect_capacity_and_exact_receipts() {
    for (registry_capacity, owner_capacity) in [(1, 2), (2, 2), (4, 4), (4, 2), (2, 4)] {
        let capacity = registry_capacity.min(owner_capacity);
        let worker_count = registry_capacity.max(owner_capacity);
        for attempt in 0..32 {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let registry = runtime
                .try_anonymous_registry::<usize>(registry_capacity)
                .unwrap();
            let owner = runtime.try_scope(layer("a"), owner_capacity).unwrap();
            let value = Arc::new(7);
            let barrier = Arc::new(std::sync::Barrier::new(worker_count + 1));
            let workers: Vec<_> = (0..worker_count)
                .map(|_| {
                    let values = registry.clone();
                    let owner = owner.clone();
                    let value = value.clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        barrier.wait();
                        owner.append_value(&values, value)
                    })
                })
                .collect();
            barrier.wait();
            let results: Vec<_> = workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect();
            assert_eq!(
                results.iter().filter(|result| result.is_ok()).count(),
                capacity,
                "registry={registry_capacity}, owner={owner_capacity}, attempt={attempt}"
            );
            assert!(
                results
                    .iter()
                    .all(|result| result.is_ok() || matches!(result, Err(Error::Invalid(_))))
            );
            let view = registry.view(&owner).unwrap();
            assert_eq!(observed(&view.snapshot().unwrap()), vec![7; capacity]);
            let mut remaining = capacity;
            for receipt in results.into_iter().filter_map(Result::ok) {
                assert!(receipt.dispose().unwrap());
                remaining -= 1;
                assert!(!receipt.dispose().unwrap());
                assert_eq!(view.snapshot().unwrap().len(), remaining);
            }
            assert_eq!(
                runtime.topology().revision().unwrap(),
                (capacity * 2) as u64
            );
            futures::executor::block_on(owner.dispose()).unwrap();
            assert!(view.snapshot().unwrap().is_empty());
        }
    }
}
