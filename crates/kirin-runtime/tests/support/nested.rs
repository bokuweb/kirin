use super::*;

#[tokio::test]
async fn ownership_tree_closes_descendants_without_changing_routing() {
    let runtime = ScopedRuntime::try_new(16, 4).unwrap();
    let parent = runtime.try_scope(layer("a"), 3).unwrap();
    let child = parent.try_child(layer("child"), 3).unwrap();
    let leaf = child.try_child(layer("leaf"), 2).unwrap();
    let peer = runtime.try_scope(layer("b"), 2).unwrap();
    let _handles = [
        pair(&child, "child"),
        pair(&leaf, "leaf"),
        pair(&peer, "peer"),
    ];
    let binding = runtime
        .topology()
        .bind_parent(path("child"), path("a"))
        .unwrap();
    binding.rebind(path("b")).unwrap();
    let _leaf_binding = runtime
        .topology()
        .bind_parent(path("leaf"), path("child"))
        .unwrap();
    observe(&leaf, Some("leaf")).await;
    parent.dispose().await.unwrap();
    observe(&child, Some("peer")).await;
    observe(&leaf, Some("peer")).await;
    observe(&peer, Some("peer")).await;
    for owner in [&parent, &child, &leaf] {
        assert!(matches!(
            owner.register_resource("late", Arc::new(Provider("late"))),
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            owner.try_child(layer("late"), 1),
            Err(Error::Cancelled)
        ));
        owner.dispose().await.unwrap();
    }
}

#[tokio::test]
async fn parent_retains_children_and_final_parent_drop_closes_retained_descendants() {
    let runtime = ScopedRuntime::try_new(8, 0).unwrap();
    let parent = runtime.try_scope(layer("a"), 2).unwrap();
    let retained_parent = parent.clone();
    let child = parent.try_child(layer("child"), 3).unwrap();
    let leaf = child.try_child(layer("leaf"), 2).unwrap();
    let handles = pair(&leaf, "leaf");
    drop(child);
    drop(parent);
    observe(&leaf, Some("leaf")).await;
    drop(retained_parent);
    observe(&leaf, None).await;
    assert!(!handles.0.dispose().unwrap());
    assert!(!handles.1.dispose().unwrap());
    assert!(matches!(
        leaf.register_resource("late", Arc::new(Provider("late"))),
        Err(Error::Cancelled)
    ));
    leaf.dispose().await.unwrap();
}

#[tokio::test]
async fn child_completion_releases_exact_parent_budget_without_harming_replacement() {
    let runtime = ScopedRuntime::try_new(4, 0).unwrap();
    let parent = runtime.try_scope(layer("a"), 1).unwrap();
    assert!(parent.try_child(layer("child"), 0).is_err());
    assert!(parent.try_child(layer("child"), 257).is_err());
    let child = parent.try_child(layer("child"), 2).unwrap();
    let stale = pair(&child, "first");
    assert!(matches!(
        parent.try_child(layer("other"), 1),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        parent.register_resource("docs", Arc::new(Provider("full"))),
        Err(Error::Invalid(_))
    ));
    child.dispose().await.unwrap();
    let replacement = parent.try_child(layer("child"), 2).unwrap();
    let _handles = pair(&replacement, "second");
    child.dispose().await.unwrap();
    assert!(!stale.0.dispose().unwrap());
    observe(&replacement, Some("second")).await;
    parent.dispose().await.unwrap();
    observe(&replacement, None).await;
}

#[tokio::test]
async fn checked_ownership_depth_cannot_exhaust_the_cleanup_stack() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let root = runtime.try_scope(layer("root"), 1).unwrap();
    let mut leaf = root.clone();
    for _ in 0..64 {
        leaf = leaf.try_child(layer("same"), 1).unwrap();
    }
    assert!(matches!(
        leaf.try_child(layer("same"), 1),
        Err(Error::Invalid(_))
    ));
    let _handle = leaf
        .register_resource("docs", Arc::new(Provider("leaf")))
        .unwrap();
    root.dispose().await.unwrap();
    observe(&leaf, None).await;
}

#[tokio::test]
async fn ancestor_joins_claimed_descendant_removal_even_if_a_waiter_is_cancelled() {
    use std::time::Duration;
    let runtime = ScopedRuntime::try_new(4, 0).unwrap();
    let parent = runtime.try_scope(layer("a"), 1).unwrap();
    let child = parent.try_child(layer("child"), 1).unwrap();
    let leaf = child.try_child(layer("leaf"), 1).unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let (release, receiver) = std::sync::mpsc::channel();
    let registration = leaf
        .register_resource(
            "docs",
            Arc::new(DropProvider {
                id: "leaf",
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
    let mut child_close = tokio::spawn({
        let child = child.clone();
        async move { child.dispose().await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut child_close)
            .await
            .is_err()
    );
    let mut parent_close = tokio::spawn({
        let parent = parent.clone();
        async move { parent.dispose().await }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut parent_close)
            .await
            .is_err()
    );
    parent_close.abort();
    assert!(parent_close.await.unwrap_err().is_cancelled());
    child_close.abort();
    assert!(child_close.await.unwrap_err().is_cancelled());
    assert!(matches!(
        parent.try_child(layer("late"), 1),
        Err(Error::Cancelled)
    ));
    let parent_close = tokio::spawn({
        let parent = parent.clone();
        async move { parent.dispose().await }
    });
    release.send(()).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), individual)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(5), child.dispose())
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), parent_close)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    observe(&leaf, None).await;
}

#[tokio::test]
async fn child_cleanup_keeps_reverse_effect_order_and_reenters_ancestor_without_locks() {
    let runtime = ScopedRuntime::try_new(8, 0).unwrap();
    let root = runtime.try_scope(layer("root"), 3).unwrap();
    let log = Arc::new(std::sync::Mutex::new(vec![]));
    let provider = |id, reenter| {
        Arc::new(DropProvider {
            id,
            log: log.clone(),
            reenter,
            gate: None,
        })
    };
    let first = root
        .register_resource("first", provider("root-first", None))
        .unwrap();
    let child = root.try_child(layer("child"), 3).unwrap();
    root.register_resource("last", provider("root-last", None))
        .unwrap();
    child
        .register_resource("first", provider("child-first", None))
        .unwrap();
    let leaf = child.try_child(layer("leaf"), 1).unwrap();
    child
        .register_resource("last", provider("child-last", Some(first)))
        .unwrap();
    leaf.register_resource("leaf", provider("leaf", None))
        .unwrap();
    root.dispose().await.unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            "root-last",
            "child-last",
            "leaf",
            "child-first",
            "root-first"
        ]
    );
}

#[tokio::test]
async fn descendant_admission_racing_ancestor_close_cannot_escape_ownership() {
    for child_admission in [false, true] {
        for resource in [false, true] {
            for _ in 0..16 {
                let runtime = ScopedRuntime::try_new(1, 0).unwrap();
                let root = runtime.try_scope(layer("root"), 1).unwrap();
                let child = root.try_child(layer("child"), 1).unwrap();
                let gate = std::sync::Barrier::new(2);
                let executor = tokio::runtime::Handle::current();
                let admitted = std::thread::scope(|threads| {
                    let registering = threads.spawn(|| {
                        gate.wait();
                        if child_admission {
                            child.try_child(layer("leaf"), 1).map(Some)
                        } else if resource {
                            child
                                .register_resource("docs", Arc::new(Provider("first")))
                                .map(|_| None)
                        } else {
                            child
                                .register_skill_provider("shared", Arc::new(Provider("first")))
                                .map(|_| None)
                        }
                    });
                    let closing = threads.spawn(|| {
                        gate.wait();
                        executor.block_on(root.dispose())
                    });
                    let result = registering.join().unwrap();
                    closing.join().unwrap().unwrap();
                    result
                });
                match admitted {
                    Ok(Some(leaf)) => {
                        assert!(matches!(
                            leaf.register_resource("late", Arc::new(Provider("late"))),
                            Err(Error::Cancelled)
                        ));
                        leaf.dispose().await.unwrap();
                    }
                    Ok(None) => (),
                    Err(error) => assert!(matches!(error, Error::Cancelled)),
                }
                observe(&child, None).await;
                let replacement = runtime.try_scope(layer("child"), 2).unwrap();
                let _handles = pair(&replacement, "second");
                observe(&replacement, Some("second")).await;
            }
        }
    }
}
