use kirin_core::{SkillOrigin, SkillSource};
use kirin_skills::{
    SkillLayer, SkillLayers, SkillRegistry, SkillWatch, SkillWatchBackend, SkillWatchOptions,
    SkillWatchStatus,
};
use proptest::prelude::*;
use std::{fs, path::Path, time::Duration};

fn write(root: &Path, body: u8) {
    fs::create_dir_all(root.join("research/references")).unwrap();
    let temporary = root.join("research/.next");
    fs::write(
        &temporary,
        format!("---\nname: research\ndescription: Research\n---\nBody {body}"),
    )
    .unwrap();
    fs::rename(temporary, root.join("research/SKILL.md")).unwrap();
}
fn watch(registry: &SkillRegistry, layers: &SkillLayers) -> SkillWatch {
    registry
        .register_watched(
            layers,
            SkillLayer::default(),
            "native",
            100.,
            SkillWatchOptions::try_native(60_000).unwrap(),
        )
        .unwrap()
}
async fn observed(watch: &SkillWatch, expected: SkillWatchStatus) {
    let mut status = watch.subscribe();
    // Stay below the 60-second reconciliation interval so a periodic scan
    // cannot satisfy the assertion. Concurrent FSEvents stream registration and
    // rebinding can exceed five seconds on macOS; allow the backend to settle.
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if *status.borrow_and_update() == expected {
                return;
            }
            status.changed().await.unwrap();
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "native observation timed out: expected {expected:?}, actual {:?}",
            *status.borrow()
        )
    });
}

#[test]
fn native_options_validate_before_registration() {
    for interval in [0, 49, 60_001, u64::MAX] {
        assert!(SkillWatchOptions::try_native(interval).is_err());
    }
    let options = SkillWatchOptions::try_native(60_000).unwrap();
    assert_eq!(options.interval_ms(), 60_000);
    assert_eq!(options.backend(), SkillWatchBackend::Native);
    assert_eq!(
        SkillWatchOptions::default().backend(),
        SkillWatchBackend::Polling
    );
}

#[tokio::test]
async fn native_startup_reconciles_changes_between_discovery_and_registration() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), 0);
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    write(root.path(), 1);
    let layers = SkillLayers::try_new(8).unwrap();
    let watch = watch(&registry, &layers);
    observed(&watch, SkillWatchStatus::Healthy { revision: 2 }).await;
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "Body 1");
    watch.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_directory_limit_rejects_before_registering_source() {
    let root = tempfile::tempdir().unwrap();
    for index in 0..4097 {
        fs::create_dir(root.path().join(index.to_string())).unwrap();
    }
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::try_new(8).unwrap();
    assert!(
        registry
            .register_watched(
                &layers,
                SkillLayer::default(),
                "native",
                100.,
                SkillWatchOptions::try_native(60_000).unwrap(),
            )
            .is_err()
    );
    // Failed native admission must leave the registration name available.
    let watch = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "native",
            100.,
            SkillWatchOptions::try_new(60_000).unwrap(),
        )
        .unwrap();
    watch.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn native_root_rebinding_rejects_symlinks_and_recovers_without_following_them() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("skills");
    let outside = parent.path().join("outside");
    write(&root, 0);
    write(&outside, 9);
    let registry = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
    let layers = SkillLayers::try_new(8).unwrap();
    let watch = watch(&registry, &layers);
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    let original = view.catalog();
    fs::rename(&root, parent.path().join("retired")).unwrap();
    std::os::unix::fs::symlink(&outside, &root).unwrap();
    observed(&watch, SkillWatchStatus::Unavailable).await;
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), original);
    assert!(view.activate("research").is_err());
    fs::remove_file(&root).unwrap();
    write(&root, 1);
    observed(&watch, SkillWatchStatus::Healthy { revision: 2 }).await;
    write(&root, 2);
    observed(&watch, SkillWatchStatus::Healthy { revision: 3 }).await;
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "Body 2");
    watch.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_events_update_cached_skills_and_references_and_recover_invalid_edits() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), 0);
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::try_new(8).unwrap();
    let watch = watch(&registry, &layers);
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    let first = view.catalog();

    write(root.path(), 1);
    observed(&watch, SkillWatchStatus::Healthy { revision: 2 }).await;
    view.refresh().unwrap();
    assert_ne!(view.catalog(), first);
    assert_eq!(view.activate("research").unwrap().instructions, "Body 1");

    fs::write(root.path().join("research/references/a.md"), "guide").unwrap();
    observed(&watch, SkillWatchStatus::Healthy { revision: 3 }).await;
    view.refresh().unwrap();
    assert_eq!(
        view.reference("research", "references/a.md").unwrap(),
        "guide"
    );
    let good = view.catalog();
    fs::write(root.path().join("research/SKILL.md"), "broken").unwrap();
    observed(&watch, SkillWatchStatus::Unavailable).await;
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), good);

    write(root.path(), 1);
    observed(&watch, SkillWatchStatus::Healthy { revision: 3 }).await;
    view.refresh().unwrap();
    assert_eq!(view.catalog(), good);
    watch.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_events_follow_missing_roots_rename_replacement_and_later_edits() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("one/two/skills");
    let registry = SkillRegistry::discover_with_optional(&[], std::slice::from_ref(&root)).unwrap();
    let layers = SkillLayers::try_new(8).unwrap();
    let watch = watch(&registry, &layers);
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
    write(&root, 0);
    observed(&watch, SkillWatchStatus::Healthy { revision: 1 }).await;
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "Body 0");
    let retired = parent.path().join("old");
    fs::rename(parent.path().join("one"), &retired).unwrap();
    observed(&watch, SkillWatchStatus::Healthy { revision: 2 }).await;
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
    write(&root, 1);
    observed(&watch, SkillWatchStatus::Healthy { revision: 3 }).await;
    write(&root, 2);
    observed(&watch, SkillWatchStatus::Healthy { revision: 4 }).await;
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "Body 2");
    watch.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_disposal_and_drop_cannot_invalidate_replacement_registration() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), 0);
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::try_new(8).unwrap();
    let old = watch(&registry, &layers);
    let mut subscription = old.subscribe();
    old.registration().dispose().unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while subscription.changed().await.is_ok() {}
    })
    .await
    .unwrap();
    let replacement = layers
        .register_source(
            SkillLayer::default(),
            "native",
            100.,
            std::sync::Arc::new(registry),
        )
        .unwrap();
    let revision = layers.revision().unwrap();
    drop(old);
    write(root.path(), 1);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(layers.revision().unwrap(), revision);
    assert!(replacement.invalidate().unwrap());
}

// Pure independent disk/publication model. Each mutation is followed by native
// observation, never an explicit rescan or direct registry reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Disk {
    Missing,
    Invalid,
    Body(u8),
}
#[derive(Debug, Clone)]
enum Command {
    Write(u8),
    Corrupt,
    Remove,
    Observe,
}
proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn native_publication_follows_independent_disk_histories(commands in prop::collection::vec(
        prop_oneof![4 => (0u8..4).prop_map(Command::Write), 2 => Just(Command::Corrupt), 2 => Just(Command::Remove), 1 => Just(Command::Observe)],
        1..17,
    )) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let root = tempfile::tempdir().unwrap();
            write(root.path(), 0);
            let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
            let layers = SkillLayers::try_new(4).unwrap();
            let watch = watch(&registry, &layers);
            let view = layers.view(SkillLayer::default());
            view.refresh().unwrap();
            let mut disk = Disk::Body(0);
            let mut committed = Some(0);
            let mut revision = 1;
            let mut published = view.catalog();
            for (step, command) in commands.into_iter().enumerate() {
                match command {
                    Command::Write(body) => { write(root.path(), body); disk = Disk::Body(body); }
                    Command::Corrupt => { fs::write(root.path().join("research/SKILL.md"), "broken").unwrap(); disk = Disk::Invalid; }
                    Command::Remove => { let file = root.path().join("research/SKILL.md"); if file.exists() { fs::remove_file(file).unwrap(); } disk = Disk::Missing; }
                    Command::Observe => {}
                }
                let next = match disk { Disk::Missing => Some(None), Disk::Body(body) => Some(Some(body)), Disk::Invalid => None };
                if let Some(next) = next && committed != next {
                    committed = next; revision += 1;
                }
                let expected = if next.is_some() { SkillWatchStatus::Healthy {revision} } else { SkillWatchStatus::Unavailable };
                observed(&watch, expected).await;
                let refreshed = view.refresh();
                prop_assert_eq!(refreshed.is_ok(), next.is_some(), "step={}, command={:?}", step, command);
                if next.is_some() {
                    published = view.catalog();
                    prop_assert_eq!(published.len(), usize::from(committed.is_some()), "step={}, command={:?}", step, command);
                } else {
                    prop_assert_eq!(view.catalog(), published.clone(), "step={}, command={:?}", step, command);
                }
                prop_assert_eq!(registry.revision().unwrap(), revision, "step={}, command={:?}", step, command);
                if let Some(body) = committed.filter(|_| next.is_some()) {
                    for origin in [SkillOrigin::Model, SkillOrigin::User] {
                        let active = view.activate_for("research", origin).unwrap();
                        prop_assert_eq!(active.instructions.as_str(), format!("Body {body}"));
                    }
                }
            }
            watch.shutdown().await.unwrap();
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn native_flat_files_observe_nested_shared_references_and_locator_changes() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("one.md");
    let second = root.path().join("two.md");
    fs::write(
        &first,
        "---\nname: research\ndescription: Research\n---\nBody",
    )
    .unwrap();
    let reference = root.path().join("references/nested/deep/guide.txt");
    fs::create_dir_all(reference.parent().unwrap()).unwrap();
    fs::write(&reference, "Initial").unwrap();
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    assert_eq!(registry.catalog().len(), 1);
    let layers = SkillLayers::try_new(8).unwrap();
    let watch = watch(&registry, &layers);
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    let original = view.catalog();
    fs::write(&reference, "Changed").unwrap();
    observed(&watch, SkillWatchStatus::Healthy { revision: 2 }).await;
    view.refresh().unwrap();
    assert_ne!(view.catalog()[0].digest, original[0].digest);
    assert_eq!(
        view.reference("research", "references/nested/deep/guide.txt")
            .unwrap(),
        "Changed"
    );
    // A second deep edit cannot be covered by the queued startup scan.
    fs::write(&reference, "Changed again").unwrap();
    observed(&watch, SkillWatchStatus::Healthy { revision: 3 }).await;
    view.refresh().unwrap();
    assert_eq!(
        view.reference("research", "references/nested/deep/guide.txt")
            .unwrap(),
        "Changed again"
    );
    fs::rename(first, second).unwrap();
    observed(&watch, SkillWatchStatus::Healthy { revision: 4 }).await;
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "Body");
    watch.shutdown().await.unwrap();
}

#[tokio::test]
async fn stopping_one_native_watch_does_not_lose_another_sources_edits() {
    let root = tempfile::tempdir().unwrap();
    write(root.path(), 0);
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::try_new(8).unwrap();
    let active = watch(&registry, &layers);
    active.rescan().await.unwrap();
    // Each independent watcher can stop/restart its backend while the active
    // source has undelivered edits. Observe through notifications only after
    // writing, with a reconciliation interval longer than the test deadline.
    for body in 1..=4 {
        let other_root = tempfile::tempdir().unwrap();
        write(other_root.path(), 0);
        let other_registry = SkillRegistry::discover(&[other_root.path().into()]).unwrap();
        let other_layers = SkillLayers::try_new(8).unwrap();
        let other = watch(&other_registry, &other_layers);
        other.rescan().await.unwrap();
        write(root.path(), body);
        other.shutdown().await.unwrap();
        observed(
            &active,
            SkillWatchStatus::Healthy {
                revision: u64::from(body) + 1,
            },
        )
        .await;
        let view = layers.view(SkillLayer::default());
        view.refresh().unwrap();
        assert_eq!(
            view.activate("research").unwrap().instructions,
            format!("Body {body}")
        );
    }
    active.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_watches_share_root_replacement_and_survive_peer_shutdown() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("skills");
    write(&root, 0);
    let first_registry = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
    let second_registry = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
    let first_layers = SkillLayers::try_new(8).unwrap();
    let second_layers = SkillLayers::try_new(8).unwrap();
    let first = watch(&first_registry, &first_layers);
    let second = watch(&second_registry, &second_layers);
    first.rescan().await.unwrap();
    second.rescan().await.unwrap();

    // Both bindings must move off the retired inode. Reconfiguring either
    // observer must not discard the other observer's outstanding hints.
    fs::rename(&root, parent.path().join("retired")).unwrap();
    write(&root, 1);
    observed(&first, SkillWatchStatus::Healthy { revision: 2 }).await;
    observed(&second, SkillWatchStatus::Healthy { revision: 2 }).await;
    for layers in [&first_layers, &second_layers] {
        let view = layers.view(SkillLayer::default());
        view.refresh().unwrap();
        assert_eq!(view.activate("research").unwrap().instructions, "Body 1");
    }
    write(&root, 2);
    first.shutdown().await.unwrap();
    observed(&second, SkillWatchStatus::Healthy { revision: 3 }).await;
    let view = second_layers.view(SkillLayer::default());
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "Body 2");
    second.shutdown().await.unwrap();
}
