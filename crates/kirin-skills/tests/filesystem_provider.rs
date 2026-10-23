use kirin_core::{Error, SkillOrigin, SkillSource};
use kirin_skills::*;
use std::{fs, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

fn data(cwd: &Path) -> SkillDiscoveryData {
    SkillDiscoveryData {
        cwd: cwd.into(),
        required_roots: vec![],
        optional_roots: vec![],
        include_default_roots: true,
        kirin_home: None,
        agents_home: None,
        bundled_root: None,
    }
}
fn write(root: &Path, body: &str) {
    fs::create_dir_all(root.join("research/references")).unwrap();
    fs::write(
        root.join("research/SKILL.md"),
        format!("---\nname: research\ndescription: Research\n---\n{body}"),
    )
    .unwrap();
    fs::write(
        root.join("research/references/guide.txt"),
        format!("Reference {body}"),
    )
    .unwrap();
}
fn project(root: &Path, name: &str) -> std::path::PathBuf {
    let path = root.join(name);
    fs::create_dir_all(path.join("nested")).unwrap();
    fs::write(path.join(".git"), "gitdir: elsewhere").unwrap();
    write(&path.join(".kirin/skills"), name);
    path
}
fn lookup(path: &Path) -> SkillLookup {
    SkillLookup::try_new(path.into()).unwrap()
}
fn token() -> CancellationToken {
    CancellationToken::new()
}

#[tokio::test]
async fn cwd_mounts_are_bounded_and_evicted_candidates_remain_bound_to_their_context() {
    let temp = tempfile::tempdir().unwrap();
    let a = project(temp.path(), "a");
    let b = project(temp.path(), "b");
    let provider = SkillFilesystem::try_new(data(&a), 1, None).unwrap();
    let ca = lookup(&a.join("nested"));
    let cb = lookup(&b);
    let first = provider.list(&ca, token()).await.unwrap();
    let candidate = &first.candidates()[0];
    assert_eq!(
        provider
            .get(candidate, &ca, token())
            .await
            .unwrap()
            .instructions,
        "a"
    );
    assert_eq!(
        provider
            .reference(candidate, "references/guide.txt", &ca, token())
            .await
            .unwrap(),
        "Reference a"
    );
    provider.list(&cb, token()).await.unwrap();
    assert_eq!(
        provider.mounted_projects().unwrap(),
        vec![fs::canonicalize(&b).unwrap()]
    );
    assert!(matches!(
        provider.get(candidate, &cb, token()).await,
        Err(Error::Integrity)
    ));
    assert!(matches!(
        provider
            .reference(candidate, "references/guide.txt", &cb, token())
            .await,
        Err(Error::Integrity)
    ));
    // Eviction only releases observation; existing candidates never get rebound
    // to another project's same-named package.
    assert_eq!(
        provider
            .get(candidate, &ca, token())
            .await
            .unwrap()
            .instructions,
        "a"
    );
    provider.list(&ca, token()).await.unwrap();
    assert_eq!(
        provider.mounted_projects().unwrap(),
        vec![fs::canonicalize(&a).unwrap()]
    );
}

#[tokio::test]
async fn project_markers_are_resolved_again_and_fixed_custom_roots_do_not_follow_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let a = project(temp.path(), "a");
    let nested = a.join("nested");
    write(&nested.join(".kirin/skills"), "nested");
    write(&a.join("custom"), "custom");
    let mut config = data(&a);
    config.required_roots.push("custom".into());
    let provider = SkillFilesystem::try_new(config, 2, None).unwrap();
    let context = lookup(&nested);
    let first = provider.list(&context, token()).await.unwrap();
    let old = first
        .candidates()
        .iter()
        .find(|c| c.locator()["source"] == "project-kirin")
        .unwrap();
    assert_eq!(
        provider
            .get(old, &context, token())
            .await
            .unwrap()
            .instructions,
        "a"
    );
    fs::write(nested.join(".git"), "gitdir: elsewhere").unwrap();
    assert!(matches!(
        provider.get(old, &context, token()).await,
        Err(Error::Integrity)
    ));
    let second = provider.list(&context, token()).await.unwrap();
    let new = second
        .candidates()
        .iter()
        .find(|c| c.locator()["source"] == "project-kirin")
        .unwrap();
    assert_eq!(
        provider
            .get(new, &context, token())
            .await
            .unwrap()
            .instructions,
        "nested"
    );
    let custom = second
        .candidates()
        .iter()
        .find(|c| c.locator()["source"] == "custom")
        .unwrap();
    assert_eq!(
        provider
            .get(custom, &context, token())
            .await
            .unwrap()
            .instructions,
        "custom"
    );
    fs::remove_file(nested.join(".git")).unwrap();
    let third = provider.list(&context, token()).await.unwrap();
    assert_eq!(
        provider
            .get(&third.candidates()[0], &context, token())
            .await
            .unwrap()
            .instructions,
        "a"
    );
}

#[tokio::test]
async fn async_composition_preserves_last_complete_catalog_and_digest_checks() {
    let temp = tempfile::tempdir().unwrap();
    let a = project(temp.path(), "a");
    let b = project(temp.path(), "b");
    let provider = SkillFilesystem::try_new(data(&a), 1, None).unwrap();
    let layers = SkillLayers::try_new(0).unwrap();
    let guard = provider
        .register(&layers, SkillLayer::default(), "filesystem")
        .unwrap();
    let va = layers.view_in(SkillLayer::default(), lookup(&a));
    let vb = layers.view_in(SkillLayer::default(), lookup(&b));
    va.refresh_async(token()).await.unwrap();
    vb.refresh_async(token()).await.unwrap();
    va.refresh_async(token()).await.unwrap();
    let before = va.catalog();
    fs::write(a.join(".kirin/skills/research/SKILL.md"), "invalid").unwrap();
    assert!(va.refresh_async(token()).await.is_err());
    assert_eq!(va.catalog(), before);
    assert!(
        va.activate_for_async("research", SkillOrigin::User, token())
            .await
            .is_err()
    );
    write(&a.join(".kirin/skills"), "repaired");
    va.refresh_async(token()).await.unwrap();
    let digest = va.catalog()[0].digest.clone();
    fs::write(
        a.join(".kirin/skills/research/references/guide.txt"),
        "changed",
    )
    .unwrap();
    assert!(
        va.reference_at_async("research", "references/guide.txt", &digest, token())
            .await
            .is_err()
    );
    va.refresh_async(token()).await.unwrap();
    drop(guard);
    va.refresh_async(token()).await.unwrap();
    assert!(va.catalog().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_changes_invalidate_outer_cache_and_guard_disposal_stops_observation() {
    let temp = tempfile::tempdir().unwrap();
    let a = project(temp.path(), "a");
    let b = project(temp.path(), "b");
    let layers = SkillLayers::try_new(8).unwrap();
    let provider = SkillFilesystem::try_new(
        data(&a),
        1,
        Some(SkillWatchOptions::try_native(50).unwrap()),
    )
    .unwrap();
    let guard = provider
        .register(&layers, SkillLayer::default(), "filesystem")
        .unwrap();
    let view = layers.view_in(SkillLayer::default(), lookup(&a));
    view.refresh_async(token()).await.unwrap();
    write(&a.join(".kirin/skills"), "changed");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if view.refresh_async(token()).await.is_ok()
                && view
                    .activate_for_async("research", SkillOrigin::User, token())
                    .await
                    .is_ok_and(|s| s.instructions == "changed")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let vb = layers.view_in(SkillLayer::default(), lookup(&b));
    vb.refresh_async(token()).await.unwrap();
    assert_eq!(
        guard.mounted_projects().unwrap(),
        vec![fs::canonicalize(&b).unwrap()]
    );
    drop(guard);
    tokio::task::yield_now().await;
    let revision = layers.revision().unwrap();
    write(&b.join(".kirin/skills"), "after drop");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(layers.revision().unwrap(), revision);
    view.refresh_async(token()).await.unwrap();
    assert!(view.catalog().is_empty());
}

#[tokio::test]
async fn cancelled_or_failed_discovery_does_not_replace_the_mount_set() {
    let temp = tempfile::tempdir().unwrap();
    let a = project(temp.path(), "a");
    let b = project(temp.path(), "b");
    let provider = SkillFilesystem::try_new(data(&a), 1, None).unwrap();
    let before = provider.mounted_projects().unwrap();
    let cancelled = token();
    cancelled.cancel();
    assert!(matches!(
        provider.list(&lookup(&b), cancelled).await,
        Err(Error::Cancelled)
    ));
    fs::write(b.join(".kirin/skills/research/SKILL.md"), "invalid").unwrap();
    assert!(provider.list(&lookup(&b), token()).await.is_err());
    assert_eq!(provider.mounted_projects().unwrap(), before);
    assert!(
        provider
            .list(&lookup(&temp.path().join("missing")), token())
            .await
            .is_err()
    );
    assert_eq!(provider.mounted_projects().unwrap(), before);
}

#[test]
fn construction_rejects_invalid_capacity_paths_and_unavailable_watch_runtime() {
    let temp = tempfile::tempdir().unwrap();
    assert!(SkillFilesystem::try_new(data(temp.path()), 0, None).is_err());
    assert!(SkillFilesystem::try_new(data(temp.path()), 65, None).is_err());
    let mut invalid = data(temp.path());
    invalid.optional_roots.push("../escape".into());
    assert!(SkillFilesystem::try_new(invalid, 1, None).is_err());
    assert!(
        SkillFilesystem::try_new(data(temp.path()), 1, Some(SkillWatchOptions::default())).is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_project_mounts_never_exchange_bodies_or_references() {
    let temp = tempfile::tempdir().unwrap();
    let a = project(temp.path(), "a");
    let b = project(temp.path(), "b");
    let provider = std::sync::Arc::new(SkillFilesystem::try_new(data(&a), 1, None).unwrap());
    let tasks = [a, b].map(|path| {
        let provider = provider.clone();
        tokio::spawn(async move {
            let context = lookup(&path);
            let body = path.file_name().unwrap().to_str().unwrap();
            for _ in 0..12 {
                let observation = provider.list(&context, token()).await.unwrap();
                let candidate = &observation.candidates()[0];
                assert_eq!(
                    provider
                        .get(candidate, &context, token())
                        .await
                        .unwrap()
                        .instructions,
                    body
                );
                assert_eq!(
                    provider
                        .reference(candidate, "references/guide.txt", &context, token())
                        .await
                        .unwrap(),
                    format!("Reference {body}")
                );
                assert!(provider.mounted_projects().unwrap().len() <= 1);
            }
        })
    });
    for task in tasks {
        task.await.unwrap();
    }
}

#[test]
fn cancellation_returns_while_filesystem_work_is_queued_and_prevents_late_mounting() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        use std::{future::Future, task::Poll};
        let temp = tempfile::tempdir().unwrap();
        let a = project(temp.path(), "a");
        let b = project(temp.path(), "b");
        let provider = std::sync::Arc::new(SkillFilesystem::try_new(data(&a), 1, None).unwrap());
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let _ = entered.send(());
            blocked.recv().unwrap();
        });
        ready.await.unwrap();
        let cancel = token();
        let (pending, queued) = tokio::sync::oneshot::channel();
        let task = {
            let provider = provider.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let context = lookup(&b);
                let future = provider.list(&context, cancel);
                tokio::pin!(future);
                let mut pending = Some(pending);
                std::future::poll_fn(|cx| match future.as_mut().poll(cx) {
                    Poll::Pending => {
                        if let Some(pending) = pending.take() {
                            let _ = pending.send(());
                        }
                        Poll::Pending
                    }
                    Poll::Ready(result) => Poll::Ready(result),
                })
                .await
            })
        };
        queued.await.unwrap();
        cancel.cancel();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap(),
            Err(Error::Cancelled)
        ));
        assert_eq!(
            provider.mounted_projects().unwrap(),
            vec![fs::canonicalize(&a).unwrap()]
        );
        let mut shutdown = Box::pin(provider.shutdown());
        assert!(
            tokio::time::timeout(Duration::from_millis(20), &mut shutdown)
                .await
                .is_err()
        );
        drop(shutdown);
        assert!(matches!(
            provider.list(&lookup(&a), token()).await,
            Err(Error::Cancelled)
        ));
        assert!(provider.mounted_projects().unwrap().is_empty());
        release.send(()).unwrap();
        worker.await.unwrap();
        let (first, second) = tokio::join!(provider.shutdown(), provider.shutdown());
        first.unwrap();
        second.unwrap();
        assert!(provider.mounted_projects().unwrap().is_empty());
    });
}

#[tokio::test]
async fn filesystem_registration_owns_custom_provider_name_and_external_disposal() {
    let temp = tempfile::tempdir().unwrap();
    let a = project(temp.path(), "a");
    let layers = SkillLayers::try_new(0).unwrap();
    let guard =
        SkillFilesystem::try_new(data(&a), 1, Some(SkillWatchOptions::try_new(50).unwrap()))
            .unwrap()
            .register(&layers, SkillLayer::default(), "local-files")
            .unwrap();
    let view = layers.view_in(SkillLayer::default(), lookup(&a));
    let snapshot = view.observe_async(token()).await.unwrap();
    assert_eq!(snapshot.provider("research"), Some("local-files"));
    guard.registration().dispose().unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while !guard.mounted_projects().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let revision = layers.revision().unwrap();
    write(&a.join(".kirin/skills"), "after disposal");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(layers.revision().unwrap(), revision);
    guard.shutdown().await.unwrap();
    guard.shutdown().await.unwrap();
}
