use kirin_core::{Error, digest};
use kirin_skill_store::{PackageSource, ReviewedPackage, SkillPackage, SkillStore};
use kirin_skills::SkillProvider;
use proptest::prelude::*;
use std::{collections::BTreeMap, fs, sync::Arc};

fn package(version: u8, origin: &str) -> SkillPackage {
    SkillPackage::try_new(
        PackageSource::try_new("local", origin).unwrap(),
        BTreeMap::from([
            (
                "SKILL.md".into(),
                format!("---\nname: research\ndescription: Research\n---\nVersion {version}")
                    .into_bytes(),
            ),
            (
                "references/guide.txt".into(),
                format!("Guide {version}").into_bytes(),
            ),
            ("scripts/example.bin".into(), vec![0, version, 255]),
        ]),
    )
    .unwrap()
}
fn reviewed(package: SkillPackage) -> ReviewedPackage {
    let hash = package.digest();
    ReviewedPackage::try_new(package, &hash).unwrap()
}
fn assert_version(store: &SkillStore, expected: Option<u8>) {
    let observed = store.list().unwrap();
    assert_eq!(observed.candidates().len(), usize::from(expected.is_some()));
    if let Some(version) = expected {
        let candidate = &observed.candidates()[0];
        assert_eq!(
            store.get(candidate).unwrap().instructions,
            format!("Version {version}")
        );
        assert_eq!(
            store.reference(candidate, "references/guide.txt").unwrap(),
            format!("Guide {version}")
        );
    }
}

#[test]
fn admission_rejects_invalid_paths_collisions_sizes_and_spoofed_metadata() {
    let valid = package(1, "publisher/research");
    for path in [
        "../escape",
        "/absolute",
        "a/../../escape",
        "a\\b",
        "a:b",
        "a//b",
        "a/./b",
        "a/../b",
        "a/b.",
        "CON",
        "nul.txt",
        "a/COM1.py",
        "a/",
        "a\0b",
    ] {
        let mut data = serde_json::to_value(&valid).unwrap();
        data["files"][path] = serde_json::json!([1]);
        assert!(
            serde_json::from_value::<SkillPackage>(data).is_err(),
            "{path}"
        );
    }
    for (path, bytes) in [
        ("skill.md", vec![1]),
        ("SKILL.md/child", vec![1]),
        ("references/guide.txt/nested", vec![1]),
        ("references/binary", vec![255]),
        ("references/large", vec![b'x'; 32_001]),
        ("assets/large", vec![0; 1_000_001]),
    ] {
        let mut data = serde_json::to_value(&valid).unwrap();
        data["files"][path] = serde_json::to_value(bytes).unwrap();
        assert!(
            serde_json::from_value::<SkillPackage>(data).is_err(),
            "{path}"
        );
    }
    let mut data = serde_json::to_value(&valid).unwrap();
    data["source"]["provider"] = serde_json::json!("../trusted");
    assert!(serde_json::from_value::<SkillPackage>(data).is_err());
    assert!(ReviewedPackage::try_new(valid.clone(), &digest("unreviewed")).is_err());
    assert!(
        serde_json::from_value::<SkillPackage>(
            serde_json::json!({"source": {"provider":"local","identifier":" "}, "files": {}})
        )
        .is_err()
    );
}

#[test]
fn install_update_remove_reopen_and_stale_candidates_are_integrity_bound() {
    let dir = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    assert_eq!(
        store
            .install(&reviewed(package(1, "publisher/research")), 0)
            .unwrap(),
        1
    );
    let first = store.list().unwrap().candidates()[0].clone();
    assert_eq!(
        store
            .install(&reviewed(package(1, "publisher/research")), 1)
            .unwrap(),
        1
    );
    assert!(matches!(
        store.install(&reviewed(package(2, "other/research")), 1),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        store
            .install(&reviewed(package(2, "publisher/research")), 1)
            .unwrap(),
        2
    );
    assert!(matches!(store.get(&first), Err(Error::Integrity)));
    assert!(matches!(
        store.reference(&first, "references/guide.txt"),
        Err(Error::Integrity)
    ));
    let reopened = SkillStore::try_new(dir.path()).unwrap();
    assert_version(&reopened, Some(2));
    let snapshot = reopened.snapshot().unwrap();
    let entry = &snapshot.packages()["research"];
    assert_eq!(entry.source().identifier(), "publisher/research");
    assert_eq!(entry.digest(), package(2, "publisher/research").digest());
    assert_eq!(reopened.uninstall("research", 2).unwrap(), 3);
    assert_eq!(reopened.uninstall("research", 3).unwrap(), 3);
    assert_version(&SkillStore::try_new(dir.path()).unwrap(), None);
}

#[test]
fn modified_files_and_corrupt_manifest_never_publish_or_overwrite_a_version() {
    let dir = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    store
        .install(&reviewed(package(1, "publisher/research")), 0)
        .unwrap();
    let candidate = store.list().unwrap().candidates()[0].clone();
    let active = store.get(&candidate).unwrap();
    let base = std::path::PathBuf::from(active.resource_directory.as_ref().unwrap());
    fs::write(base.join("scripts/example.bin"), [0, 2, 255]).unwrap();
    let before = fs::read(dir.path().join("manifest.json")).unwrap();
    assert!(matches!(store.get(&candidate), Err(Error::Integrity)));
    assert!(
        store
            .install(&reviewed(package(2, "publisher/research")), 1)
            .is_err()
    );
    assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), before);
    fs::write(base.join("scripts/example.bin"), [0, 1, 255]).unwrap();
    fs::write(dir.path().join("manifest.json"), b"{").unwrap();
    assert!(SkillStore::try_new(dir.path()).is_err());
    assert!(store.uninstall("research", 1).is_err());
    assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), b"{");
}

#[test]
fn concurrent_writers_have_exactly_one_cas_winner() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SkillStore::try_new(dir.path()).unwrap());
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let workers: Vec<_> = (1..=2)
        .map(|version| {
            let store = store.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                store
                    .install(&reviewed(package(version, "publisher/research")), 0)
                    .map(|_| version)
            })
        })
        .collect();
    barrier.wait();
    let outcomes: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
    assert_eq!(outcomes.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(
        outcomes
            .iter()
            .filter(|r| matches!(r, Err(Error::Conflict)))
            .count(),
        1
    );
    assert_version(
        &SkillStore::try_new(dir.path()).unwrap(),
        outcomes.into_iter().find_map(Result::ok),
    );
}

#[test]
fn rejected_object_publication_and_restart_after_staging_keep_the_previous_head() {
    let dir = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    store
        .install(&reviewed(package(1, "publisher/research")), 0)
        .unwrap();
    let previous = fs::read(dir.path().join("manifest.json")).unwrap();
    let next = reviewed(package(2, "publisher/research"));
    let object = dir.path().join("objects").join(next.package().digest());
    fs::write(&object, b"not an object directory").unwrap();
    assert!(store.install(&next, 1).is_err());
    assert_eq!(
        fs::read(dir.path().join("manifest.json")).unwrap(),
        previous
    );
    assert_version(&store, Some(1));
    fs::remove_file(&object).unwrap();
    store.install(&next, 1).unwrap();
    // Reproduce the durable cut after the complete object is written, before
    // manifest replacement. An orphan must not become active at restart.
    fs::write(dir.path().join("manifest.json"), &previous).unwrap();
    let reopened = SkillStore::try_new(dir.path()).unwrap();
    assert_version(&reopened, Some(1));
    assert_eq!(reopened.install(&next, 1).unwrap(), 2);
    assert_version(&reopened, Some(2));
}

#[test]
fn directory_packaging_and_json_admission_preserve_bytes_and_reject_duplicate_keys() {
    let dir = tempfile::tempdir().unwrap();
    let original = package(1, "publisher/research");
    for (path, bytes) in original.files() {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let imported = SkillPackage::read_directory(original.source().clone(), dir.path()).unwrap();
    assert_eq!(original.digest(), imported.digest());
    let json = serde_json::to_string(&original).unwrap();
    let duplicate = json.replace("\"files\":{", "\"files\":{\"SKILL.md\":[1],");
    assert!(serde_json::from_str::<SkillPackage>(&duplicate).is_err());
    assert!(
        SkillStore::try_new(dir.path()).is_err(),
        "never initialize over unmanaged files"
    );
    assert!(!dir.path().join(".lock").exists());
}

#[test]
fn checked_persistence_rejects_unknown_versions_names_digests_and_missing_control_files() {
    let dir = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    store
        .install(&reviewed(package(1, "publisher/research")), 0)
        .unwrap();
    let valid = serde_json::to_value(store.snapshot().unwrap()).unwrap();
    for (pointer, replacement) in [
        ("/version", serde_json::json!(2)),
        ("/revision", serde_json::json!(0)),
        ("/packages/research/name", serde_json::json!("other")),
        ("/packages/research/digest", serde_json::json!("../escape")),
        (
            "/packages/research/source/identifier",
            serde_json::json!("bad\nsource"),
        ),
    ] {
        let mut data = valid.clone();
        *data.pointer_mut(pointer).unwrap() = replacement;
        fs::write(
            dir.path().join("manifest.json"),
            serde_json::to_vec(&data).unwrap(),
        )
        .unwrap();
        assert!(SkillStore::try_open(dir.path()).is_err(), "{pointer}");
        assert!(
            store
                .install(&reviewed(package(2, "publisher/research")), 1)
                .is_err(),
            "{pointer}"
        );
    }
    fs::write(
        dir.path().join("manifest.json"),
        serde_json::to_vec(&valid).unwrap(),
    )
    .unwrap();
    fs::remove_file(dir.path().join(".lock")).unwrap();
    assert!(store.snapshot().is_err());
    assert!(SkillStore::try_new(dir.path()).is_err());
    assert!(!dir.path().join(".lock").exists());
    let missing = dir.path().join("missing");
    assert!(SkillStore::try_open(&missing).is_err());
    assert!(!missing.exists());
}

#[test]
fn changes_to_one_package_preserve_other_packages_and_retired_versions() {
    let dir = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    let mut other_files = package(4, "publisher/other").files().clone();
    other_files.insert(
        "SKILL.md".into(),
        b"---\nname: other\ndescription: Other\n---\nOther instructions".to_vec(),
    );
    let other = SkillPackage::try_new(
        PackageSource::try_new("local", "publisher/other").unwrap(),
        other_files,
    )
    .unwrap();
    store
        .install(&reviewed(package(1, "publisher/research")), 0)
        .unwrap();
    store.install(&reviewed(other.clone()), 1).unwrap();
    let candidates = store.list().unwrap();
    let retired = store
        .get(
            candidates
                .candidates()
                .iter()
                .find(|c| c.info().name == "research")
                .unwrap(),
        )
        .unwrap();
    let other_candidate = candidates
        .candidates()
        .iter()
        .find(|c| c.info().name == "other")
        .unwrap();
    store
        .install(&reviewed(package(2, "publisher/research")), 2)
        .unwrap();
    store.uninstall("research", 3).unwrap();
    assert_eq!(
        store.get(other_candidate).unwrap().instructions,
        "Other instructions"
    );
    let before_bytes = fs::read(
        std::path::Path::new(retired.resource_directory.as_ref().unwrap()).join("SKILL.md"),
    )
    .unwrap();
    assert_eq!(
        before_bytes,
        package(1, "publisher/research").files()["SKILL.md"]
    );
    let snapshot = SkillStore::try_open(dir.path())
        .unwrap()
        .snapshot()
        .unwrap();
    assert_eq!(snapshot.packages().len(), 1);
    assert_eq!(snapshot.packages()["other"].digest(), other.digest());
}

#[cfg(unix)]
#[test]
fn symlinks_and_extra_files_are_rejected_before_copying_or_activation() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    store
        .install(&reviewed(package(1, "publisher/research")), 0)
        .unwrap();
    let candidate = store.list().unwrap().candidates()[0].clone();
    let active = store.get(&candidate).unwrap();
    let base = std::path::PathBuf::from(active.resource_directory.as_ref().unwrap());
    symlink(outside.path(), base.join("assets")).unwrap();
    assert!(store.list().is_err());
    assert!(
        SkillPackage::read_directory(PackageSource::try_new("local", "test").unwrap(), &base)
            .is_err()
    );
    fs::remove_file(base.join("assets")).unwrap();
    fs::write(base.join("unexpected.sh"), b"unexpected").unwrap();
    assert!(store.get(&candidate).is_err());
    fs::remove_file(base.join("unexpected.sh")).unwrap();
    let before = fs::read(dir.path().join("manifest.json")).unwrap();
    symlink(
        outside.path(),
        dir.path()
            .join("objects")
            .join(package(2, "publisher/research").digest()),
    )
    .unwrap();
    assert!(
        store
            .install(&reviewed(package(2, "publisher/research")), 1)
            .is_err()
    );
    assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), before);
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    assert_version(&store, Some(1));
}

#[derive(Debug, Clone)]
enum Command {
    Install(u8),
    Foreign(u8),
    Remove,
    Stale(u8),
    Reopen,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![4 => (0u8..4).prop_map(Command::Install), 1 => (0u8..4).prop_map(Command::Foreign), 2 => Just(Command::Remove), 1 => (0u8..4).prop_map(Command::Stale), 1 => Just(Command::Reopen)]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn public_histories_match_an_independent_model(commands in prop::collection::vec(command(), 1..32)) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SkillStore::try_new(dir.path()).unwrap();
        let mut revision = 0;
        let mut current: Option<(u8, bool)> = None;
        for (step, command) in commands.iter().enumerate() {
            let before = fs::read(dir.path().join("manifest.json")).unwrap();
            let result = match command {
                Command::Install(v) => store.install(&reviewed(package(*v, "publisher/research")), revision),
                Command::Foreign(v) => store.install(&reviewed(package(*v, "other/research")), revision),
                Command::Stale(v) => store.install(&reviewed(package(*v, "publisher/research")), revision + 1),
                Command::Remove => store.uninstall("research", revision),
                Command::Reopen => {store = SkillStore::try_new(dir.path()).unwrap(); Ok(revision)},
            };
            let expected_error = match command {
                Command::Stale(_) => Some("conflict"),
                Command::Install(_) if current.is_some_and(|(_, foreign)| foreign) => Some("origin"),
                Command::Foreign(_) if current.is_some_and(|(_, foreign)| !foreign) => Some("origin"),
                _ => None,
            };
            if let Some(error) = expected_error {
                prop_assert!(matches!((error, &result), ("conflict", Err(Error::Conflict)) | ("origin", Err(Error::Invalid(_)))), "step={step} command={command:?} result={result:?}");
                prop_assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), before);
            } else {
                let next = match command {
                    Command::Install(v) => Some((*v, false)), Command::Foreign(v) => Some((*v, true)),
                    Command::Remove => None, _ => current,
                };
                let changed = next != current;
                if changed {revision += 1; current = next;}
                prop_assert_eq!(result.unwrap(), revision, "step={} command={:?}", step, command);
                if !changed {
                    prop_assert_eq!(fs::read(dir.path().join("manifest.json")).unwrap(), before, "no-op changed state at step={}", step);
                }
            }
            let reloaded = SkillStore::try_new(dir.path()).unwrap();
            prop_assert_eq!(reloaded.snapshot().unwrap().revision(), revision);
            assert_version(&reloaded, current.map(|(v,_)|v));
            if let Some((v, foreign)) = current {
                let observed = reloaded.snapshot().unwrap();
                let installed = &observed.packages()["research"];
                let origin = if foreign {"other/research"} else {"publisher/research"};
                prop_assert_eq!(installed.digest(), package(v, origin).digest());
                prop_assert_eq!(installed.source().identifier(), origin);
            }
        }
    }
}

#[test]
fn source_revision_is_checked_bound_to_approval_and_persisted() {
    let old = package(1, "publisher/research");
    let pinned =
        SkillPackage::try_new_at_revision(old.source().clone(), old.files().clone(), "abc123")
            .unwrap();
    assert_eq!(pinned.revision(), Some("abc123"));
    assert_ne!(pinned.digest(), old.digest());
    assert!(ReviewedPackage::try_new(pinned.clone(), &old.digest()).is_err());
    let encoded = serde_json::to_value(&pinned).unwrap();
    assert_eq!(encoded["version"], 2);
    assert_eq!(
        serde_json::from_value::<SkillPackage>(encoded.clone())
            .unwrap()
            .digest(),
        pinned.digest()
    );
    for revision in ["", " ", "x/y", "x\nx", &"x".repeat(129)] {
        assert!(
            SkillPackage::try_new_at_revision(old.source().clone(), old.files().clone(), revision)
                .is_err()
        );
    }
    for (version, revision) in [
        (1, serde_json::json!("abc")),
        (2, serde_json::Value::Null),
        (3, serde_json::json!("abc")),
    ] {
        let mut invalid = encoded.clone();
        invalid["version"] = serde_json::json!(version);
        invalid["revision"] = revision;
        assert!(serde_json::from_value::<SkillPackage>(invalid).is_err());
    }
    let dir = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    store.install(&reviewed(old), 0).unwrap();
    store.install(&reviewed(pinned.clone()), 1).unwrap();
    let reopened = SkillStore::try_open(dir.path()).unwrap();
    assert_eq!(
        reopened.snapshot().unwrap().packages()["research"].digest(),
        pinned.digest()
    );
    let persisted = SkillPackage::read_json(
        dir.path()
            .join("objects")
            .join(pinned.digest())
            .join("package.json"),
    )
    .unwrap();
    assert_eq!(persisted.revision(), Some("abc123"));
}
