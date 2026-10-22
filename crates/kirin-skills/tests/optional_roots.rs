use kirin_core::SkillSource;
use kirin_skills::{SkillLayer, SkillLayers, SkillRegistry, SkillWatchOptions, SkillWatchStatus};
use proptest::prelude::*;
use std::{fs, path::Path, time::Duration};

fn write(root: &Path, name: &str, version: u8) {
    fs::create_dir_all(root.join(name)).unwrap();
    fs::write(
        root.join(name).join("SKILL.md"),
        format!("---\nname: {name}\ndescription: version {version}\n---\nbody {version}"),
    )
    .unwrap();
}

#[tokio::test]
async fn initially_absent_roots_are_observed_without_creating_directories() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("pending/nested/skills");
    assert!(SkillRegistry::discover(std::slice::from_ref(&root)).is_err());
    let registry = SkillRegistry::discover_with_optional(&[], std::slice::from_ref(&root)).unwrap();
    assert!(!parent.path().join("pending").exists());
    assert_eq!(registry.revision().unwrap(), 0);
    let layers = SkillLayers::try_new(2).unwrap();
    let watcher = registry
        .register_watched(
            &layers,
            SkillLayer::default(),
            "local",
            100.,
            SkillWatchOptions::try_new(50).unwrap(),
        )
        .unwrap();
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
    let mut status = watcher.subscribe();
    write(&root, "research", 1);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            status.changed().await.unwrap();
            if matches!(
                *status.borrow_and_update(),
                SkillWatchStatus::Healthy { revision: 1 }
            ) {
                break;
            }
        }
    })
    .await
    .unwrap();
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "body 1");
    fs::remove_dir_all(parent.path().join("pending")).unwrap();
    assert_eq!(
        watcher.rescan().await.unwrap(),
        SkillWatchStatus::Healthy { revision: 2 }
    );
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
    write(&root, "research", 2);
    watcher.rescan().await.unwrap();
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "body 2");
    watcher.shutdown().await.unwrap();
}

#[test]
fn optional_admission_rejects_invalid_paths_and_existing_broken_packages() {
    let parent = tempfile::tempdir().unwrap();
    let file = parent.path().join("file");
    fs::write(&file, "file").unwrap();
    for root in [
        Path::new("").to_owned(),
        parent.path().join("a/../b"),
        file.clone(),
        file.join("child"),
    ] {
        assert!(SkillRegistry::discover_with_optional(&[], &[root]).is_err());
    }
    let root = parent.path().join("skills");
    write(&root, "research", 1);
    fs::write(root.join("research/SKILL.md"), "broken").unwrap();
    assert!(SkillRegistry::discover_with_optional(&[], &[root]).is_err());
}

#[cfg(unix)]
#[test]
fn absent_roots_reject_redirected_or_dangling_ancestors_and_recover_in_place() {
    use std::os::unix::fs::symlink;
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("pending/skills");
    let registry = SkillRegistry::discover_with_optional(&[], std::slice::from_ref(&root)).unwrap();
    let outside = tempfile::tempdir().unwrap();
    // Even a redirection to a tree where the leaf is still absent is rejected.
    symlink(outside.path(), parent.path().join("pending")).unwrap();
    assert!(registry.reload().is_err());
    assert_eq!(registry.revision().unwrap(), 0);
    write(&outside.path().join("skills"), "research", 8);
    assert!(registry.reload().is_err());
    assert!(registry.catalog().is_empty());
    fs::remove_file(parent.path().join("pending")).unwrap();
    symlink(
        parent.path().join("nonexistent"),
        parent.path().join("pending"),
    )
    .unwrap();
    assert!(registry.reload().is_err());
    fs::remove_file(parent.path().join("pending")).unwrap();
    write(&root, "research", 1);
    assert_eq!(registry.reload().unwrap(), 1);
    assert_eq!(
        registry.activate("research").unwrap().instructions,
        "body 1"
    );
    fs::remove_dir_all(&root).unwrap();
    fs::write(&root, "not a directory").unwrap();
    assert!(registry.reload().is_err());
    assert_eq!(registry.revision().unwrap(), 1);
    assert_eq!(registry.catalog()[0].description, "version 1");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Disk {
    Absent,
    Empty,
    Body(u8),
    Invalid,
}
#[derive(Clone, Debug)]
enum Command {
    Set(usize, Disk),
    RemoveAncestor,
    Observe,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        6 => (0usize..2, prop_oneof![Just(Disk::Absent), Just(Disk::Empty), (0u8..4).prop_map(Disk::Body), Just(Disk::Invalid)]).prop_map(|(root,state)| Command::Set(root,state)),
        1 => Just(Command::RemoveAncestor),
        2 => Just(Command::Observe),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn optional_and_required_roots_follow_an_independent_publication_model(history in prop::collection::vec(command(), 1..40)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let parent = tempfile::tempdir().unwrap();
            let roots = [parent.path().join("required"), parent.path().join("pending/nested/skills")];
            let names = ["base", "research"];
            fs::create_dir(&roots[0]).unwrap();
            let registry = SkillRegistry::discover_with_optional(&roots[..1], &roots[1..]).unwrap();
            let layers = SkillLayers::try_new(2).unwrap();
            let watcher = registry.register_watched(&layers, SkillLayer::default(), "local", 100., SkillWatchOptions::try_new(60_000).unwrap()).unwrap();
            let view = layers.view(SkillLayer::default());
            view.refresh().unwrap();
            let mut disk = [Disk::Empty, Disk::Absent];
            let mut published = [None, None];
            let mut revision = 0;
            let mut layer_revision = 1;
            let mut healthy = true;
            for (step, command) in history.iter().enumerate() {
                match *command {
                    Command::Set(index, state) => {
                        if roots[index].exists() { fs::remove_dir_all(&roots[index]).unwrap(); }
                        match state {
                            Disk::Absent => {},
                            Disk::Empty => fs::create_dir_all(&roots[index]).unwrap(),
                            Disk::Body(version) => write(&roots[index], names[index], version),
                            Disk::Invalid => {
                                write(&roots[index], names[index], 0);
                                fs::write(roots[index].join(names[index]).join("SKILL.md"), "broken").unwrap();
                            },
                        }
                        disk[index] = state;
                    },
                    Command::RemoveAncestor => {
                        if parent.path().join("pending").exists() { fs::remove_dir_all(parent.path().join("pending")).unwrap(); }
                        disk[1] = Disk::Absent;
                    },
                    Command::Observe => {},
                }
                let valid = disk[0] != Disk::Absent && !disk.contains(&Disk::Invalid);
                let next = disk.map(|state| if let Disk::Body(version) = state { Some(version) } else { None });
                let changed = valid && next != published;
                if changed { revision += 1; published = next; }
                if changed || valid != healthy { layer_revision += 1; }
                healthy = valid;
                let actual = watcher.rescan().await.unwrap();
                let expected = if valid { SkillWatchStatus::Healthy { revision } } else { SkillWatchStatus::Unavailable };
                prop_assert_eq!(actual, expected, "step {} {:?}", step, command);
                prop_assert_eq!(registry.revision().unwrap(), revision, "step {} {:?}", step, command);
                prop_assert_eq!(layers.revision().unwrap(), layer_revision, "step {} {:?}", step, command);
                prop_assert_eq!(view.refresh().is_ok(), valid, "step {} {:?}", step, command);
                let expected_catalog: Vec<_> = published.iter().enumerate().filter_map(|(i, version)| version.map(|v| (names[i].to_owned(), format!("version {v}")))).collect();
                for catalog in [registry.catalog(), view.catalog()] {
                    let actual: Vec<_> = catalog.iter().map(|info| (info.name.clone(), info.description.clone())).collect();
                    prop_assert_eq!(&actual, &expected_catalog, "step {} {:?}", step, command);
                }
                for (i, version) in published.iter().enumerate() {
                    if let Some(version) = version {
                        let active = registry.activate(names[i]);
                        if disk[i] == Disk::Body(*version) {
                            let active = active.unwrap();
                            prop_assert_eq!(active.instructions.as_str(), format!("body {version}"), "step {} {:?}", step, command);
                        } else {
                            prop_assert!(active.is_err(), "step {} {:?}", step, command);
                        }
                    }
                }
            }
            watcher.shutdown().await.unwrap();
            Ok(())
        })?;
    }
}
