use kirin_core::{Error, SkillSource};
use kirin_skills::{SkillLayer, SkillLayers, SkillRegistry, SkillWatchOptions, SkillWatchStatus};
use std::{fs, path::Path, time::Duration};

fn write(root: &Path, body: &str) {
    fs::create_dir_all(root.join("research/references")).unwrap();
    fs::write(
        root.join("research/SKILL.md"),
        format!("---\nname: research\ndescription: Research\n---\n{body}"),
    )
    .unwrap();
}

#[test]
fn watch_options_and_runtime_are_admitted_before_registration() {
    for interval in [0, 1, 49, 60_001, u64::MAX] {
        assert!(SkillWatchOptions::try_new(interval).is_err());
    }
    for interval in [50, 500, 60_000] {
        assert_eq!(
            SkillWatchOptions::try_new(interval).unwrap().interval_ms(),
            interval
        );
    }
    let root = tempfile::tempdir().unwrap();
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::default();
    assert!(
        registry
            .register_watched(
                &layers,
                SkillLayer::default(),
                "local",
                100.,
                SkillWatchOptions::default()
            )
            .is_err()
    );
    assert_eq!(layers.revision().unwrap(), 0);
}

#[tokio::test]
async fn watched_changes_invalidate_shared_caches_and_preserve_last_good_on_failure() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "first");
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::try_new(8).unwrap();
    let watcher = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "local",
            100.,
            SkillWatchOptions::try_new(60_000).unwrap(),
        )
        .unwrap();
    watcher.rescan().await.unwrap();
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    let first = view.catalog();
    let revision = layers.revision().unwrap();

    write(root.path(), "second");
    assert_eq!(view.observe().unwrap().catalog(), first);
    assert!(view.activate("research").is_err());
    assert_eq!(
        watcher.rescan().await.unwrap(),
        SkillWatchStatus::Healthy {
            revision: registry.revision().unwrap()
        }
    );
    assert_eq!(layers.revision().unwrap(), revision + 1);
    assert!(view.activate("research").is_err());
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "second");

    let good = view.catalog();
    fs::write(root.path().join("research/SKILL.md"), "broken").unwrap();
    assert_eq!(
        watcher.rescan().await.unwrap(),
        SkillWatchStatus::Unavailable
    );
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), good);
    let failed_revision = layers.revision().unwrap();
    assert_eq!(
        watcher.rescan().await.unwrap(),
        SkillWatchStatus::Unavailable
    );
    assert_eq!(layers.revision().unwrap(), failed_revision);

    // Recovery must invalidate even if the repaired definition has the old digest.
    write(root.path(), "second");
    assert!(matches!(
        watcher.rescan().await.unwrap(),
        SkillWatchStatus::Healthy { .. }
    ));
    assert_eq!(layers.revision().unwrap(), failed_revision + 1);
    view.refresh().unwrap();
    assert_eq!(view.catalog(), good);
    fs::write(root.path().join("research/references/a.md"), "guide").unwrap();
    watcher.rescan().await.unwrap();
    view.refresh().unwrap();
    assert_ne!(view.catalog(), good);
    assert_eq!(
        view.reference("research", "references/a.md").unwrap(),
        "guide"
    );
    watcher.shutdown().await.unwrap();
}

#[tokio::test]
async fn interval_observes_root_removal_and_recreation_and_stops_after_disposal() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("skills");
    write(&root, "first");
    let registry = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
    let layers = SkillLayers::try_new(4).unwrap();
    let watcher = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "local",
            100.,
            SkillWatchOptions::try_new(50).unwrap(),
        )
        .unwrap();
    watcher.rescan().await.unwrap();
    let mut status = watcher.subscribe();
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    fs::remove_dir_all(&root).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            status.changed().await.unwrap();
            if *status.borrow_and_update() == SkillWatchStatus::Unavailable {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(view.refresh().is_err());
    write(&root, "recreated");
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            status.changed().await.unwrap();
            if matches!(
                *status.borrow_and_update(),
                SkillWatchStatus::Healthy { .. }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "recreated");
    watcher.registration().dispose().unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while status.changed().await.is_ok() {}
    })
    .await
    .unwrap();
    assert!(matches!(watcher.rescan().await, Err(Error::Cancelled)));
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
    watcher.shutdown().await.unwrap();
}

#[tokio::test]
async fn dropping_a_watcher_disposes_exact_registration_even_with_retained_handles() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), "first");
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::try_new(4).unwrap();
    let watcher = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "local",
            100.,
            SkillWatchOptions::default(),
        )
        .unwrap();
    let old = watcher.registration().clone();
    let mut status = watcher.subscribe();
    watcher.rescan().await.unwrap();
    drop(watcher);
    let replacement = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "local",
            100.,
            SkillWatchOptions::default(),
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while status.changed().await.is_ok() {}
    })
    .await
    .unwrap();
    assert!(!old.invalidate().unwrap());
    assert!(!old.dispose().unwrap());
    let revision = layers.revision().unwrap();
    replacement.rescan().await.unwrap();
    assert_eq!(layers.revision().unwrap(), revision);
    replacement.shutdown().await.unwrap();
}

#[tokio::test]
async fn disposal_releases_both_queued_and_backpressured_rescan_callers() {
    use std::{future::Future, task::Poll};
    let root = tempfile::tempdir().unwrap();
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::default();
    let watcher = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "local",
            100.,
            SkillWatchOptions::try_new(60_000).unwrap(),
        )
        .unwrap();
    let mut first = std::pin::pin!(watcher.rescan());
    let mut second = std::pin::pin!(watcher.rescan());
    // Poll before the observer runs on this current-thread runtime: the first
    // request fills the queue and the second waits for capacity.
    std::future::poll_fn(|cx| {
        assert!(first.as_mut().poll(cx).is_pending());
        assert!(second.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    watcher.registration().dispose().unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        assert!(matches!(first.await, Err(Error::Cancelled)));
        assert!(matches!(second.await, Err(Error::Cancelled)));
    })
    .await
    .unwrap();
    assert_eq!(layers.revision().unwrap(), 2);
}

#[tokio::test]
async fn invalid_watched_registrations_do_not_change_layers() {
    let root = tempfile::tempdir().unwrap();
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::default();
    for (name, rank) in [("Bad", 100.), ("local", f64::NAN), ("local", f64::INFINITY)] {
        assert!(
            registry
                .register_watched(
                    &layers,
                    SkillLayer::default(),
                    name,
                    rank,
                    SkillWatchOptions::default()
                )
                .is_err()
        );
        assert_eq!(layers.revision().unwrap(), 0);
    }
    let too_many = SkillRegistry::discover(&vec![root.path().into(); 65]).unwrap();
    assert!(
        too_many
            .register_watched(
                &layers,
                SkillLayer::default(),
                "local",
                100.,
                SkillWatchOptions::default()
            )
            .is_err()
    );
    assert_eq!(layers.revision().unwrap(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn replacing_a_watched_root_with_a_symlink_never_redirects_discovery() {
    use std::os::unix::fs::symlink;
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("skills");
    let outside = parent.path().join("outside");
    write(&root, "original");
    write(&outside, "outside instructions");
    let registry = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
    let layers = SkillLayers::try_new(4).unwrap();
    let watcher = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "local",
            100.,
            SkillWatchOptions::try_new(60_000).unwrap(),
        )
        .unwrap();
    watcher.rescan().await.unwrap();
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    let original = view.catalog();
    fs::remove_dir_all(&root).unwrap();
    symlink(&outside, &root).unwrap();
    assert_eq!(
        watcher.rescan().await.unwrap(),
        SkillWatchStatus::Unavailable
    );
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), original);
    assert_eq!(registry.catalog(), original);
    assert!(view.activate("research").is_err());
    watcher.shutdown().await.unwrap();
}
