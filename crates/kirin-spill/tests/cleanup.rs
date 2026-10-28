#![cfg(unix)]
use kirin_core::{Error, Scope, ScopeData, ToolCall};
use kirin_spill::{LocalSpillOptions, LocalSpillStore, SpillCleanup, SpillRequest, SpillStore};
use proptest::prelude::*;
use std::{
    fs::{self, File, FileTimes},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
const DAY: u64 = 86400;
#[test]
fn cleanup_without_executor_returns_validation_error_and_disabled_cleanup_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalSpillStore::try_new(dir.path().join("spill")).unwrap();
    let disabled = SpillCleanup::try_new(0, at(100 * DAY)).unwrap();
    assert_eq!(
        futures::executor::block_on(store.cleanup(&disabled))
            .unwrap()
            .deleted_files(),
        0
    );
    let enabled = SpillCleanup::try_new(30, at(100 * DAY)).unwrap();
    assert!(matches!(
        futures::executor::block_on(store.cleanup(&enabled)),
        Err(Error::Invalid(_))
    ));
}
fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}
fn modified(path: &Path, time: SystemTime) {
    File::open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(time))
        .unwrap();
}
fn request(session: u8, text: &str) -> SpillRequest {
    SpillRequest::try_new(
        Scope::try_new(ScopeData {
            principal: "p".into(),
            tenant: "t".into(),
            session: format!("s{session}"),
        })
        .unwrap(),
        ToolCall::try_call("c", "fetch", serde_json::json!({})).unwrap(),
        text.into(),
    )
    .unwrap()
}
#[test]
fn checked_cleanup_and_wire_settings_reject_invalid_days() {
    assert!(SpillCleanup::try_new(u64::MAX, at(DAY)).is_err());
    assert!(
        SpillCleanup::try_new(0, at(DAY))
            .unwrap()
            .cutoff()
            .is_none()
    );
    assert_eq!(
        SpillCleanup::try_new(30, at(100 * DAY)).unwrap().cutoff(),
        Some(at(70 * DAY))
    );
    for days in [
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!(4294967296u64),
        serde_json::json!("30"),
    ] {
        assert!(serde_json::from_value::<LocalSpillOptions>(serde_json::json!({"directory":"spill","max_inline_bytes":640,"cleanup_period_days":days})).is_err());
    }
    let options: LocalSpillOptions =
        serde_json::from_value(serde_json::json!({"directory":"spill","max_inline_bytes":640}))
            .unwrap();
    assert_eq!(options.cleanup_period_days(), 30);
    assert!(
        options
            .clone()
            .try_with_cleanup_period_days(u64::MAX)
            .is_err()
    );
    for days in [0, 1, 30, 365] {
        let options = options.clone().try_with_cleanup_period_days(days).unwrap();
        let decoded: LocalSpillOptions =
            serde_json::from_value(serde_json::to_value(options).unwrap()).unwrap();
        assert_eq!(decoded.cleanup_period_days(), days as u32);
    }
}
#[tokio::test]
async fn expires_strictly_older_files_prunes_sessions_and_recreates_on_write() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalSpillStore::try_new(dir.path().join("spill")).unwrap();
    let mut refs = vec![];
    let cutoff = at(70 * DAY);
    for (i, time) in [
        cutoff - Duration::from_nanos(1),
        cutoff,
        cutoff + Duration::from_nanos(1),
    ]
    .into_iter()
    .enumerate()
    {
        let saved = store
            .save_text(&request(i as u8, "keep bytes 日🦀"))
            .await
            .unwrap();
        modified(Path::new(saved.locator()), time);
        refs.push(saved);
    }
    let first_session = Path::new(refs[0].locator()).parent().unwrap();
    let report = store
        .cleanup(&SpillCleanup::try_new(30, at(100 * DAY)).unwrap())
        .await
        .unwrap();
    assert_eq!(report.deleted_files(), 1);
    assert_eq!(report.pruned_sessions(), 1);
    assert_eq!(report.failures(), 0);
    assert!(!first_session.exists());
    for saved in &refs[1..] {
        assert_eq!(
            fs::read_to_string(saved.locator()).unwrap(),
            "keep bytes 日🦀"
        );
    }
    assert!(store.root().exists());
    let saved = store.save_text(&request(0, "new")).await.unwrap();
    assert_eq!(Path::new(saved.locator()).parent().unwrap(), first_session);
    assert_eq!(fs::read_to_string(saved.locator()).unwrap(), "new");
}
#[tokio::test]
async fn skips_foreign_names_links_special_entries_and_public_directories() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalSpillStore::try_new(dir.path().join("spill")).unwrap();
    let saved = store.save_text(&request(0, "hardlinked")).await.unwrap();
    let session = Path::new(saved.locator()).parent().unwrap();
    let target = dir.path().join("external");
    fs::write(&target, "untouched").unwrap();
    fs::hard_link(saved.locator(), dir.path().join("hardlink")).unwrap();
    let generated = |n: u8| session.join(format!("{n:032x}-fetch.txt"));
    symlink(&target, generated(1)).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(generated(2))
            .status()
            .unwrap()
            .success()
    );
    fs::create_dir(generated(3)).unwrap();
    fs::write(session.join("notes.txt"), "notes").unwrap();
    let unrelated = store.root().join("session-backup");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join("old"), "unrelated").unwrap();
    let public = store.save_text(&request(1, "public")).await.unwrap();
    let public_dir = Path::new(public.locator()).parent().unwrap();
    fs::set_permissions(public_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let linked_session = store.root().join(format!("session-{}", "f".repeat(64)));
    symlink(&unrelated, &linked_session).unwrap();
    let cleanup =
        SpillCleanup::try_new(1, SystemTime::now() + Duration::from_secs(10 * DAY)).unwrap();
    let report = store.cleanup(&cleanup).await.unwrap();
    assert_eq!(report.deleted_files(), 0);
    assert_eq!(report.pruned_sessions(), 0);
    assert!(report.skipped() >= 6);
    assert_eq!(fs::read_to_string(saved.locator()).unwrap(), "hardlinked");
    assert_eq!(fs::read_to_string(public.locator()).unwrap(), "public");
    assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
    assert_eq!(
        fs::read_to_string(session.join("notes.txt")).unwrap(),
        "notes"
    );
    assert!(fs::symlink_metadata(generated(1)).unwrap().is_symlink());
    assert!(fs::symlink_metadata(linked_session).unwrap().is_symlink());
}
#[tokio::test]
async fn disabled_cleanup_does_no_io_and_replaced_roots_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("spill");
    let store = LocalSpillStore::try_new(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let saved = store.save_text(&request(0, "old")).await.unwrap();
    fs::rename(&root, dir.path().join("moved")).unwrap();
    let replacement = LocalSpillStore::try_new(&root).unwrap();
    let other = replacement
        .save_text(&request(0, "replacement"))
        .await
        .unwrap();
    let report = store
        .cleanup(&SpillCleanup::try_new(0, at(DAY)).unwrap())
        .await
        .unwrap();
    assert_eq!(report.deleted_files(), 0);
    assert!(matches!(
        store
            .cleanup(&SpillCleanup::try_new(1, at(100 * DAY)).unwrap())
            .await,
        Err(Error::Integrity)
    ));
    assert_eq!(fs::read_to_string(other.locator()).unwrap(), "replacement");
    assert_eq!(
        fs::read_to_string(
            Path::new(saved.locator())
                .strip_prefix(&root)
                .map(|p| dir.path().join("moved").join(p))
                .unwrap()
        )
        .unwrap(),
        "old"
    );
}
#[tokio::test]
async fn startup_is_nonblocking_but_owner_disposal_joins_the_exact_sweep() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalSpillStore::try_new(dir.path().join("spill")).unwrap();
    let saved = store.save_text(&request(0, "expired")).await.unwrap();
    modified(Path::new(saved.locator()), at(0));
    let lock = File::open(store.root()).unwrap();
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).unwrap();
    let owner = kirin_runtime::ScopedRuntime::try_new(1, 0)
        .unwrap()
        .try_scope(kirin_skills::SkillLayer::default(), 1)
        .unwrap();
    let effect = store
        .try_start_cleanup(
            &owner,
            SpillCleanup::try_new(30, SystemTime::now()).unwrap(),
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), effect.ready())
        .await
        .unwrap()
        .unwrap();
    let mut disposal = Box::pin(owner.dispose());
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut disposal)
            .await
            .is_err()
    );
    drop(disposal);
    assert!(Path::new(saved.locator()).exists());
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::Unlock).unwrap();
    tokio::time::timeout(Duration::from_secs(2), owner.dispose())
        .await
        .unwrap()
        .unwrap();
    assert!(!Path::new(saved.locator()).exists());
    effect.dispose().await.unwrap();
}
#[tokio::test]
async fn startup_filesystem_failure_is_best_effort_and_keeps_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("spill");
    let store = LocalSpillStore::try_new(&root).unwrap();
    let saved = store
        .save_text(&request(0, "retain on failure"))
        .await
        .unwrap();
    modified(Path::new(saved.locator()), at(0));
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let owner = kirin_runtime::ScopedRuntime::try_new(1, 0)
        .unwrap()
        .try_scope(kirin_skills::SkillLayer::default(), 1)
        .unwrap();
    store
        .try_start_cleanup(
            &owner,
            SpillCleanup::try_new(30, SystemTime::now()).unwrap(),
        )
        .unwrap()
        .ready()
        .await
        .unwrap();
    owner.dispose().await.unwrap();
    assert_eq!(
        fs::read_to_string(saved.locator()).unwrap(),
        "retain on failure"
    );
    assert!(root.exists());
}
#[tokio::test]
async fn concurrent_cleanup_and_independent_writers_preserve_all_fresh_writes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("spill");
    let a = Arc::new(LocalSpillStore::try_new(&root).unwrap());
    let b = Arc::new(LocalSpillStore::try_new(&root).unwrap());
    let old = a.save_text(&request(0, "old")).await.unwrap();
    modified(Path::new(old.locator()), at(0));
    let mut writes = vec![];
    let mut sweeps = vec![];
    for i in 0..24 {
        let store = if i % 2 == 0 { a.clone() } else { b.clone() };
        writes.push(tokio::spawn(async move {
            store
                .save_text(&request(0, &format!("fresh {i}")))
                .await
                .unwrap()
        }));
        if i % 3 == 0 {
            let store = a.clone();
            sweeps.push(tokio::spawn(async move {
                store
                    .cleanup(&SpillCleanup::try_new(30, SystemTime::now()).unwrap())
                    .await
                    .unwrap()
            }));
        }
    }
    for write in writes {
        let saved = write.await.unwrap();
        assert!(
            fs::read_to_string(saved.locator())
                .unwrap()
                .starts_with("fresh ")
        );
    }
    for sweep in sweeps {
        assert_eq!(sweep.await.unwrap().failures(), 0);
    }
    assert!(!Path::new(old.locator()).exists());
    assert_eq!(
        fs::read_dir(Path::new(old.locator()).parent().unwrap())
            .unwrap()
            .count(),
        24
    );
}

#[derive(Clone, Debug)]
enum Op {
    Save(u8, String, u8),
    Touch(u8, u8),
    Sweep(u8, u8),
    Reopen,
    Public(bool),
}
fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..4, "[ab日🦀]{0,12}", 0u8..10).prop_map(|(s, t, d)| Op::Save(s, t, d)),
        (0u8..25, 0u8..10).prop_map(|(i, d)| Op::Touch(i, d)),
        (0u8..5, 0u8..12).prop_map(|(d, n)| Op::Sweep(d, n)),
        Just(Op::Reopen),
        any::<bool>().prop_map(Op::Public)
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn cleanup_histories_match_age_model(ops in proptest::collection::vec(op(),1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let dir=tempfile::tempdir().unwrap(); let root=dir.path().join("spill"); let mut store=LocalSpillStore::try_new(&root).unwrap();
            let root=root.canonicalize().unwrap();
            let mut public=false;
            let mut artifacts:Vec<(String,String,u64,bool)>=vec![];
            for command in ops {
                match command {
                    Op::Save(s,text,day)=> {
                        let result=store.save_text(&request(s,&text)).await;
                        if public {prop_assert!(matches!(result,Err(Error::Invalid(_))));}
                        else { let saved=result.unwrap();modified(Path::new(saved.locator()),at(u64::from(day)*DAY));artifacts.push((saved.locator().into(),text,u64::from(day),true)); }
                    }
                    Op::Touch(i, day) => {
                        if let Some((path, _, mtime, alive)) = artifacts.get_mut(usize::from(i))
                            && *alive
                        {
                            modified(Path::new(path), at(u64::from(day) * DAY));
                            *mtime = u64::from(day);
                        }
                    }
                    Op::Sweep(days,now)=> {
                        let result=store.cleanup(&SpillCleanup::try_new(days.into(),at(u64::from(now)*DAY)).unwrap()).await;
                        if public && days>0 {prop_assert!(matches!(result,Err(Error::Invalid(_))));}
                        else {
                            let report=result.unwrap();let mut deleted=0;
                            for (_,_,mtime,alive) in &mut artifacts {if *alive && days>0 && i64::try_from(*mtime).unwrap()<i64::from(now)-i64::from(days){*alive=false;deleted+=1;}}
                            prop_assert_eq!(report.deleted_files(),deleted);prop_assert_eq!(report.failures(),0);
                        }
                    }
                    Op::Reopen=> {let result=LocalSpillStore::try_new(&root);if public {prop_assert!(matches!(result,Err(Error::Invalid(_))));} else {store=result.unwrap();}}
                    Op::Public(value)=>{public=value;fs::set_permissions(&root,fs::Permissions::from_mode(if public{0o755}else{0o700})).unwrap();}
                }
                for (path,text,_,alive) in &artifacts {
                    prop_assert_eq!(Path::new(path).exists(),*alive);
                    if *alive {prop_assert_eq!(fs::read_to_string(path).unwrap(),text.as_str());}
                }
                let expected=artifacts.iter().filter(|(_,_,_,alive)|*alive).map(|(path,_,_,_)|Path::new(path).parent().unwrap().to_owned()).collect::<std::collections::BTreeSet<_>>();
                let actual=fs::read_dir(&root).unwrap().map(|e|e.unwrap().path()).collect::<std::collections::BTreeSet<_>>();
                prop_assert_eq!(actual,expected);
            }
            Ok(())
        })?;
    }
}
