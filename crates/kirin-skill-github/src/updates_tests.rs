use super::*;
use crate::UpdateStatus;

fn package(version: u8) -> SkillPackage {
    SkillPackage::try_new_at_revision(
        address(version).source().unwrap(),
        content(version),
        address(version).commit(),
    )
    .unwrap()
}
fn install(store: &SkillStore, version: u8, revision: u64) -> u64 {
    let package = package(version);
    store
        .install(
            &ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap(),
            revision,
        )
        .unwrap()
}

#[tokio::test]
async fn checks_use_recorded_origin_and_pin_every_byte_to_the_observed_head() {
    let fixture = Fixture::start().await;
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("store")).unwrap();
    install(&store, 0, 0);
    let before = std::fs::read(root.path().join("store").join("manifest.json")).unwrap();
    for (version, status, requests) in [
        (0, UpdateStatus::UpToDate, 1),
        (2, UpdateStatus::UpToDate, 5),
        (1, UpdateStatus::UpdateAvailable, 5),
    ] {
        {
            let mut data = fixture.data.lock().unwrap();
            data.requests.clear();
            data.head = Some(json!([{"sha":address(version).commit()}]));
            data.advance_head = true;
        }
        let report = fixture
            .source
            .check_updates(&store, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(report.store_revision(), 1);
        assert_eq!(report.updates().len(), 1);
        let row = &report.updates()[0];
        assert_eq!(row.status(), status);
        assert_eq!(row.name(), "research");
        assert_eq!(row.source(), package(0).source());
        assert_eq!(row.current_digest(), package(0).digest());
        assert_eq!(row.latest_revision(), Some(address(version).commit()));
        assert_eq!(
            row.latest_digest(),
            Some(package(version).digest().as_str())
        );
        if status == UpdateStatus::UpdateAvailable {
            assert_eq!(row.bundle().unwrap().files(), &content(version));
        } else {
            assert!(row.bundle().is_none());
        }
        let data = fixture.data.lock().unwrap();
        assert_eq!(data.requests.len(), requests);
        assert_eq!(data.requests[0].0, "/repos/owner/repo/commits?per_page=1");
        if version != 0 {
            assert_eq!(
                data.requests[1].0,
                format!(
                    "/repos/owner/repo/git/trees/{}?recursive=1",
                    address(version).commit()
                )
            );
        }
        assert_eq!(
            std::fs::read(root.path().join("store").join("manifest.json")).unwrap(),
            before
        );
        assert_eq!(store.packages().unwrap().1[0].digest(), package(0).digest());
    }
}

#[tokio::test]
async fn unsupported_or_ambiguous_origins_never_fall_back_to_github() {
    let fixture = Fixture::start().await;
    for source in [
        PackageSource::try_new("local", "owner/repo/skills/research").unwrap(),
        PackageSource::try_new("github", "Owner/Repo/skills/research").unwrap(),
        PackageSource::try_new("github", "owner/repo/../research").unwrap(),
        PackageSource::try_new("github", "owner/repo/skills/research?token=x").unwrap(),
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = SkillStore::try_new(root.path().join("store")).unwrap();
        let pkg = SkillPackage::try_new(source.clone(), content(0)).unwrap();
        store
            .install(
                &ReviewedPackage::try_new(pkg.clone(), &pkg.digest()).unwrap(),
                0,
            )
            .unwrap();
        let report = fixture
            .source
            .check_updates(&store, None, CancellationToken::new())
            .await
            .unwrap();
        let row = &report.updates()[0];
        assert_eq!(row.source(), &source);
        assert_eq!(row.status(), UpdateStatus::Unavailable);
        assert!(row.bundle().is_none());
        assert!(fixture.data.lock().unwrap().requests.is_empty());
    }
}

#[tokio::test]
async fn malformed_probes_and_incomplete_candidates_are_unavailable_without_store_writes() {
    let fixture = Fixture::start().await;
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("store")).unwrap();
    install(&store, 0, 0);
    let before = std::fs::read(root.path().join("store").join("manifest.json")).unwrap();
    for head in [
        json!([]),
        json!({"sha":address(1).commit()}),
        json!([{"sha":"main"}]),
        json!([{"sha":address(1).commit()}, {"sha":address(2).commit()}]),
    ] {
        fixture.data.lock().unwrap().head = Some(head);
        let report = fixture
            .source
            .check_updates(&store, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(report.updates()[0].status(), UpdateStatus::Unavailable);
    }
    for mode in 0..3 {
        {
            let mut data = fixture.data.lock().unwrap();
            data.head = Some(json!([{"sha":address(1).commit()}]));
            data.missing = mode == 0;
            data.corrupt = mode == 1;
            if mode == 2 {
                data.trees.insert(
                    address(1).commit().into(),
                    json!({"sha":"c".repeat(40),"truncated":true,"tree":[]}),
                );
            }
        }
        let report = fixture
            .source
            .check_updates(&store, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(report.updates()[0].status(), UpdateStatus::Unavailable);
        assert!(report.updates()[0].bundle().is_none());
    }
    assert_eq!(
        std::fs::read(root.path().join("store").join("manifest.json")).unwrap(),
        before
    );
    assert_eq!(
        std::fs::read_dir(root.path().join("store").join("objects"))
            .unwrap()
            .count(),
        1
    );
}

#[tokio::test]
async fn cancellation_deadline_and_corrupt_installs_do_not_produce_partial_reports() {
    let mut fixture = Fixture::start().await;
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("store")).unwrap();
    install(&store, 0, 0);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        fixture.source.check_updates(&store, None, cancelled).await,
        Err(Error::Cancelled)
    ));
    assert!(fixture.data.lock().unwrap().requests.is_empty());
    fixture.data.lock().unwrap().delay = true;
    let cancel = CancellationToken::new();
    let child = cancel.clone();
    let data = fixture.data.clone();
    let trigger = tokio::spawn(async move {
        loop {
            if !data.lock().unwrap().requests.is_empty() {
                child.cancel();
                break;
            }
            tokio::task::yield_now().await;
        }
    });
    assert!(matches!(
        fixture.source.check_updates(&store, None, cancel).await,
        Err(Error::Cancelled)
    ));
    trigger.await.unwrap();
    fixture.source.deadline = Duration::from_millis(20);
    assert!(
        fixture
            .source
            .check_updates(&store, None, CancellationToken::new())
            .await
            .unwrap_err()
            .to_string()
            .contains("deadline")
    );
    fixture.data.lock().unwrap().requests.clear();
    std::fs::remove_dir_all(root.path().join("store").join("objects")).unwrap();
    assert!(
        fixture
            .source
            .check_updates(&store, None, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(fixture.data.lock().unwrap().requests.is_empty());
}

#[derive(serde::Deserialize)]
struct ReferenceCase {
    id: String,
    current: u8,
    latest: u8,
    recorded_revision: bool,
    provider: String,
    fetch_failure: bool,
    status: String,
    fetches: usize,
}

#[tokio::test]
async fn shared_hermes_update_decisions_run_against_real_http_and_storage() {
    let cases: Vec<ReferenceCase> =
        serde_json::from_str(include_str!("../tests/fixtures/hermes_skill_updates.json")).unwrap();
    let fixture = Fixture::start().await;
    for case in cases {
        let root = tempfile::tempdir().unwrap();
        let store = SkillStore::try_new(root.path().join("store")).unwrap();
        let source = PackageSource::try_new(&case.provider, "owner/repo/skills/research").unwrap();
        let current = if case.recorded_revision {
            SkillPackage::try_new_at_revision(
                source,
                content(case.current),
                address(case.current).commit(),
            )
            .unwrap()
        } else {
            SkillPackage::try_new(source, content(case.current)).unwrap()
        };
        store
            .install(
                &ReviewedPackage::try_new(current.clone(), &current.digest()).unwrap(),
                0,
            )
            .unwrap();
        {
            let mut data = fixture.data.lock().unwrap();
            data.requests.clear();
            data.head = Some(json!([{"sha":address(case.latest).commit()}]));
            data.missing = case.fetch_failure;
        }
        let report = fixture
            .source
            .check_updates(&store, None, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(report.updates()[0].status()).unwrap(),
            case.status,
            "{}",
            case.id
        );
        let data = fixture.data.lock().unwrap();
        // An unrecorded install also probes once, to bind all bytes to one commit.
        assert_eq!(
            data.requests
                .iter()
                .filter(|r| r.0.contains("/commits?"))
                .count(),
            usize::from(case.provider == "github"),
            "{}",
            case.id
        );
        assert_eq!(
            data.requests
                .iter()
                .filter(|r| r.0.contains("/git/trees/"))
                .count(),
            case.fetches,
            "{}",
            case.id
        );
        assert_eq!(store.packages().unwrap().1[0].digest(), current.digest());
    }
}

#[derive(Debug, Clone)]
enum UpdateCommand {
    Install {
        version: u8,
        foreign: bool,
        stale: bool,
    },
    Remove {
        stale: bool,
    },
    Remote {
        version: u8,
        fault: u8,
    },
    Check {
        unknown: bool,
    },
    Reopen,
}
fn update_commands() -> impl Strategy<Value = Vec<UpdateCommand>> {
    prop::collection::vec(
        prop_oneof![
            4 => (0u8..3, any::<bool>(), any::<bool>()).prop_map(|(version,foreign,stale)| UpdateCommand::Install{version,foreign,stale}),
            2 => any::<bool>().prop_map(|stale| UpdateCommand::Remove{stale}),
            3 => (0u8..3, 0u8..3).prop_map(|(version,fault)| UpdateCommand::Remote{version,fault}),
            5 => any::<bool>().prop_map(|unknown| UpdateCommand::Check{unknown}),
            1 => Just(UpdateCommand::Reopen),
        ],
        1..=20,
    )
}
fn history_package(version: u8, foreign: bool) -> SkillPackage {
    if foreign {
        SkillPackage::try_new_at_revision(
            PackageSource::try_new("local", "owner/repo/skills/research").unwrap(),
            content(version),
            address(version).commit(),
        )
        .unwrap()
    } else {
        package(version)
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn generated_update_histories_preserve_exact_installed_state(commands in update_commands()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let fixture = Fixture::start().await;
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("store");
            let mut store = SkillStore::try_new(&path).unwrap();
            // Independent model: active version/origin, effective transition count,
            // and remote state. Version 2 has version 0's bytes but another commit.
            let mut active: Option<(u8, bool)> = None;
            let mut revision = 0u64;
            let mut remote = (0u8, 0u8);
            for (step, command) in commands.iter().enumerate() {
                let before = std::fs::read(path.join("manifest.json")).unwrap();
                let objects = std::fs::read_dir(path.join("objects")).unwrap().count();
                let old_revision = revision;
                match *command {
                    UpdateCommand::Install { version, foreign, stale } => {
                        let pkg = history_package(version, foreign);
                        let result = store.install(&ReviewedPackage::try_new(pkg.clone(), &pkg.digest()).unwrap(), if stale { revision + 1 } else { revision });
                        if stale {
                            assert!(matches!(result, Err(Error::Conflict)), "step {step} {command:?}: {result:?}");
                        } else if active.is_some_and(|(_, old_foreign)| old_foreign != foreign) {
                            assert!(matches!(result, Err(Error::Invalid(_))), "step {step} {command:?}: {result:?}");
                        } else {
                            if active != Some((version, foreign)) { revision += 1; }
                            active = Some((version, foreign));
                            assert_eq!(result.unwrap(), revision, "step {step} {command:?}");
                        }
                    }
                    UpdateCommand::Remove { stale } => {
                        let result = store.uninstall("research", if stale { revision + 1 } else { revision });
                        if stale {
                            assert!(matches!(result, Err(Error::Conflict)), "step {step} {command:?}: {result:?}");
                        } else {
                            if active.take().is_some() { revision += 1; }
                            assert_eq!(result.unwrap(), revision);
                        }
                    }
                    UpdateCommand::Remote { version, fault } => { remote = (version, fault); }
                    UpdateCommand::Check { unknown } => {
                        {
                            let mut data = fixture.data.lock().unwrap();
                            data.requests.clear();
                            data.head = Some(json!([{"sha":address(remote.0).commit()}]));
                            data.head_status = (remote.1 == 1).then_some(503);
                            data.missing = remote.1 == 2;
                        }
                        let report = fixture.source.check_updates(&store, unknown.then_some("unknown"), CancellationToken::new()).await.unwrap();
                        assert_eq!(report.store_revision(), revision);
                        if let Some((version, foreign)) = active.filter(|_| !unknown) {
                            assert_eq!(report.updates().len(), 1);
                            let row = &report.updates()[0];
                            let unavailable = foreign || remote.1 == 1 || (version != remote.0 && remote.1 == 2);
                            let expected = if unavailable { UpdateStatus::Unavailable }
                                else if (version == 1) == (remote.0 == 1) { UpdateStatus::UpToDate }
                                else { UpdateStatus::UpdateAvailable };
                            assert_eq!(row.status(), expected, "step {step} {command:?}, active {active:?}, remote {remote:?}");
                            let pkg = history_package(version, foreign);
                            assert_eq!(row.current_digest(), pkg.digest());
                            assert_eq!(row.source(), pkg.source());
                            assert_eq!(row.bundle().is_some(), expected == UpdateStatus::UpdateAvailable);
                            if let Some(bundle) = row.bundle() { assert_eq!(bundle.files(), &content(remote.0)); }
                            let data = fixture.data.lock().unwrap();
                            let probes = if foreign { 0 } else if remote.1 == 1 { 3 } else { 1 };
                            assert_eq!(data.requests.iter().filter(|r| r.0.contains("/commits?")).count(), probes);
                            assert_eq!(data.requests.iter().filter(|r| r.0.contains("/git/trees/")).count(), usize::from(!foreign && remote.1 != 1 && version != remote.0));
                        } else {
                            assert!(report.updates().is_empty());
                            assert!(fixture.data.lock().unwrap().requests.is_empty());
                        }
                    }
                    UpdateCommand::Reopen => { store = SkillStore::try_open(&path).unwrap(); }
                }
                if revision == old_revision {
                    assert_eq!(std::fs::read(path.join("manifest.json")).unwrap(), before, "step {step} {command:?}");
                    assert_eq!(std::fs::read_dir(path.join("objects")).unwrap().count(), objects, "step {step} {command:?}");
                }
                let reloaded = SkillStore::try_open(&path).unwrap();
                let (actual_revision, packages) = reloaded.packages().unwrap();
                assert_eq!(actual_revision, revision, "step {step} {command:?}");
                if let Some((version, foreign)) = active {
                    assert_eq!(packages.len(), 1);
                    let expected = history_package(version, foreign);
                    assert_eq!(packages[0].digest(), expected.digest());
                    assert_eq!(packages[0].source(), expected.source());
                    assert_eq!(packages[0].revision(), expected.revision());
                    assert_eq!(packages[0].files(), &content(version));
                } else { assert!(packages.is_empty()); }
            }
        });
    }
}

#[tokio::test]
async fn repository_probe_is_shared_and_one_failed_candidate_preserves_other_rows() {
    let fixture = Fixture::start().await;
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("store")).unwrap();
    install(&store, 1, 0);
    let mut files = content(0);
    files.insert(
        "SKILL.md".into(),
        b"---\nname: other\ndescription: Other\n---\nOther".to_vec(),
    );
    let other = SkillPackage::try_new_at_revision(
        PackageSource::try_new("github", "owner/repo/skills/other").unwrap(),
        files,
        address(0).commit(),
    )
    .unwrap();
    store
        .install(
            &ReviewedPackage::try_new(other.clone(), &other.digest()).unwrap(),
            1,
        )
        .unwrap();
    fixture.data.lock().unwrap().missing = true;
    let report = fixture
        .source
        .check_updates(&store, None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.store_revision(), 2);
    assert_eq!(
        report
            .updates()
            .iter()
            .map(|r| (r.name(), r.status()))
            .collect::<Vec<_>>(),
        vec![
            ("other", UpdateStatus::UpToDate),
            ("research", UpdateStatus::Unavailable)
        ]
    );
    assert_eq!(
        fixture
            .data
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r.0.contains("/commits?"))
            .count(),
        1
    );
}

#[tokio::test]
async fn differently_named_candidate_cannot_replace_the_installed_skill() {
    let fixture = Fixture::start().await;
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("store")).unwrap();
    let mut files = content(0);
    files.insert(
        "SKILL.md".into(),
        b"---\nname: renamed\ndescription: Renamed\n---\nRenamed".to_vec(),
    );
    let current = SkillPackage::try_new(address(0).source().unwrap(), files).unwrap();
    store
        .install(
            &ReviewedPackage::try_new(current.clone(), &current.digest()).unwrap(),
            0,
        )
        .unwrap();
    let report = fixture
        .source
        .check_updates(&store, None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.updates()[0].name(), "renamed");
    assert_eq!(report.updates()[0].status(), UpdateStatus::Unavailable);
    assert!(report.updates()[0].bundle().is_none());
    assert_eq!(store.packages().unwrap().1[0].digest(), current.digest());
}

#[tokio::test]
async fn delayed_check_releases_store_lock_and_reports_its_original_revision() {
    let fixture = Fixture::start().await;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("store");
    let store = SkillStore::try_new(&path).unwrap();
    install(&store, 0, 0);
    let gate = Arc::new(tokio::sync::Notify::new());
    {
        let mut data = fixture.data.lock().unwrap();
        data.head = Some(json!([{"sha":address(1).commit()}]));
        data.head_gate = Some(gate.clone());
    }
    let check = fixture
        .source
        .check_updates(&store, None, CancellationToken::new());
    tokio::pin!(check);
    tokio::select! {
        result = &mut check => panic!("check completed before probe release: {result:?}"),
        _ = tokio::time::timeout(Duration::from_secs(1), async {
            while fixture.data.lock().unwrap().requests.is_empty() { tokio::task::yield_now().await; }
        }) => (),
    }
    assert!(!fixture.data.lock().unwrap().requests.is_empty());
    // Check explicitly that the filesystem lock is free before invoking a writer.
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path.join(".lock"))
        .unwrap();
    lock.try_lock().unwrap();
    lock.unlock().unwrap();
    install(&store, 2, 1);
    gate.notify_one();
    let report = check.await.unwrap();
    assert_eq!(report.store_revision(), 1);
    let row = &report.updates()[0];
    assert_eq!(row.current_digest(), package(0).digest());
    assert_eq!(row.status(), UpdateStatus::UpdateAvailable);
    let candidate = row.bundle().unwrap();
    let reviewed = ReviewedPackage::try_new(candidate.clone(), &candidate.digest()).unwrap();
    assert!(matches!(
        store.install(&reviewed, report.store_revision()),
        Err(Error::Conflict)
    ));
    assert_eq!(store.packages().unwrap().1[0].digest(), package(2).digest());
}
