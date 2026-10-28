use kirin_skill_cache::SqliteClawHubCache;
use kirin_skill_github::CatalogCacheKey;
use kirin_skill_http::{
    CachedClawHubCatalog, ClawHubCatalog, ClawHubCatalogCache, ClawHubCatalogStop, ClawHubEntry,
    ClawHubSkill,
};
use proptest::prelude::*;

fn key(n: u8) -> CatalogCacheKey {
    CatalogCacheKey::try_new(format!("{n:064x}")).unwrap()
}
fn snapshot(n: u8, at: u64) -> CachedClawHubCatalog {
    let entry = ClawHubEntry::try_new(
        ClawHubSkill::try_new(format!("skill-{n}")).unwrap(),
        format!("Skill {n}"),
        String::new(),
        vec![],
    )
    .unwrap();
    CachedClawHubCatalog::try_new(
        at,
        ClawHubCatalog::try_new(vec![entry], ClawHubCatalogStop::Exhausted).unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn catalog_survives_reopen_and_isolated_keys_and_rejects_corrupt_rows() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("catalog.sqlite");
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    cache.store(&key(0), &snapshot(3, 100)).await.unwrap();
    cache.store(&key(1), &snapshot(4, 101)).await.unwrap();
    drop(cache);
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    assert_eq!(
        cache.load(&key(0)).await.unwrap().unwrap().observed_at(),
        100
    );
    assert_eq!(
        cache
            .load(&key(1))
            .await
            .unwrap()
            .unwrap()
            .catalog()
            .entries()[0]
            .address()
            .slug(),
        "skill-4"
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    for payload in [
        b"broken".to_vec(),
        br#"{"observed_at":1,"catalog":{"entries":[],"stop":"limit"}}"#.to_vec(),
    ] {
        db.execute(
            "UPDATE clawhub_catalogs SET payload=?1 WHERE key=?2",
            rusqlite::params![payload, key(0).as_str()],
        )
        .unwrap();
        assert!(cache.load(&key(0)).await.unwrap().is_none());
    }
    assert!(cache.load(&key(1)).await.unwrap().is_some());
    for timestamp in [-1, 99, 102] {
        db.execute(
            "UPDATE clawhub_catalogs SET observed_at=?1 WHERE key=?2",
            rusqlite::params![timestamp, key(1).as_str()],
        )
        .unwrap();
        assert!(cache.load(&key(1)).await.unwrap().is_none());
    }
    assert!(
        CachedClawHubCatalog::try_new(
            0,
            ClawHubCatalog::try_new(vec![], ClawHubCatalogStop::Limit).unwrap()
        )
        .is_err()
    );
    assert!(
        CachedClawHubCatalog::try_new(
            u64::MAX,
            ClawHubCatalog::try_new(vec![], ClawHubCatalogStop::Exhausted).unwrap()
        )
        .is_err()
    );
}

#[tokio::test]
async fn schema_identity_and_row_bound_are_enforced() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("catalog.sqlite");
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    for n in 0..65u8 {
        cache
            .store(&key(n), &snapshot(n, u64::from(n)))
            .await
            .unwrap();
    }
    assert!(cache.load(&key(0)).await.unwrap().is_none());
    assert!(cache.load(&key(64)).await.unwrap().is_some());
    drop(cache);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER changed AFTER INSERT ON clawhub_catalogs BEGIN DELETE FROM clawhub_catalogs; END").unwrap();
    assert!(SqliteClawHubCache::try_new(&path).is_err());
    assert!(SqliteClawHubCache::try_new(root.path()).is_err());
}

#[tokio::test]
async fn serialized_byte_bounds_include_escaping_and_rejected_writes_preserve_old_values() {
    fn escaped_catalog(entries: usize, at: u64) -> CachedClawHubCatalog {
        let entries = (0..entries)
            .map(|n| {
                ClawHubEntry::try_new(
                    ClawHubSkill::try_new(format!("entry-{n}")).unwrap(),
                    "Entry".into(),
                    "\0".repeat(32_000),
                    vec![],
                )
                .unwrap()
            })
            .collect();
        CachedClawHubCatalog::try_new(
            at,
            ClawHubCatalog::try_new(entries, ClawHubCatalogStop::Exhausted).unwrap(),
        )
        .unwrap()
    }
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("catalog.sqlite");
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    // Each valid snapshot serializes to over half the total storage budget.
    cache
        .store(&key(0), &escaped_catalog(192, 1))
        .await
        .unwrap();
    cache
        .store(&key(1), &escaped_catalog(192, 2))
        .await
        .unwrap();
    assert!(cache.load(&key(0)).await.unwrap().is_none());
    assert_eq!(cache.load(&key(1)).await.unwrap().unwrap().observed_at(), 2);
    // Raw retained text is small enough, but JSON's six-byte NUL escaping is not.
    assert!(
        cache
            .store(&key(1), &escaped_catalog(352, 3))
            .await
            .is_err()
    );
    assert_eq!(cache.load(&key(1)).await.unwrap().unwrap().observed_at(), 2);
    let bytes: i64 = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT coalesce(sum(length(payload)),0) FROM clawhub_catalogs",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(bytes <= 64 * 1024 * 1024);
}

#[tokio::test]
async fn independent_connections_commit_whole_timestamp_catalog_pairs() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("catalog.sqlite");
    let a = SqliteClawHubCache::try_new(&path).unwrap();
    let b = SqliteClawHubCache::try_new(&path).unwrap();
    let reader = SqliteClawHubCache::try_new(&path).unwrap();
    a.store(&key(0), &snapshot(0, 100)).await.unwrap();
    let write = |cache: SqliteClawHubCache, start: u8| async move {
        for n in start..start + 16 {
            cache
                .store(&key(0), &snapshot(n, 100 + u64::from(n)))
                .await
                .unwrap();
        }
    };
    tokio::join!(write(a, 1), write(b, 32), async {
        for _ in 0..32 {
            let got = reader.load(&key(0)).await.unwrap().unwrap();
            assert_eq!(
                got.catalog().entries()[0].address().slug(),
                format!("skill-{}", got.observed_at() - 100)
            );
        }
    });
}

#[cfg(unix)]
#[test]
fn symlinked_parent_is_supported_but_final_symlink_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, root.path().join("alias")).unwrap();
    assert!(SqliteClawHubCache::try_new(root.path().join("alias/cache.sqlite")).is_ok());
    std::os::unix::fs::symlink(real.join("cache.sqlite"), root.path().join("linked.sqlite"))
        .unwrap();
    assert!(SqliteClawHubCache::try_new(root.path().join("linked.sqlite")).is_err());
}

#[derive(Clone, Debug)]
enum Command {
    Save(u8, u8, u16),
    Read(u8),
    Corrupt(u8),
    Reopen,
}
fn commands() -> impl Strategy<Value = Command> {
    prop_oneof![
        (0..4u8, any::<u8>(), any::<u16>()).prop_map(|(k, n, t)| Command::Save(k, n, t)),
        (0..4u8).prop_map(Command::Read),
        (0..4u8).prop_map(Command::Corrupt),
        Just(Command::Reopen),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn durable_catalog_history_matches_independent_model(history in prop::collection::vec(commands(), 1..25)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("catalog.sqlite");
            let mut cache = SqliteClawHubCache::try_new(&path).unwrap();
            let mut model = [None; 4];
            for command in &history {
                match *command {
                    Command::Save(k,n,t) => {
                        cache.store(&key(k), &snapshot(n, u64::from(t))).await.unwrap();
                        model[k as usize] = Some((n,t));
                    },
                    Command::Corrupt(k) => {
                        rusqlite::Connection::open(&path).unwrap().execute(
                            "UPDATE clawhub_catalogs SET payload=x'00' WHERE key=?1", [key(k).as_str()]).unwrap();
                        model[k as usize] = None;
                    },
                    Command::Reopen => { drop(cache); cache = SqliteClawHubCache::try_new(&path).unwrap(); },
                    Command::Read(_) => {},
                }
                // Check every key after every operation, including the selected read.
                for k in 0..4u8 {
                    let actual = cache.load(&key(k)).await.unwrap();
                    let observed = actual.as_ref().map(|v| (v.catalog().entries()[0].address().slug().to_owned(), v.observed_at()));
                    let expected = model[k as usize].map(|(n,t)| (format!("skill-{n}"), u64::from(t)));
                    prop_assert_eq!(observed, expected, "history {:?}, command {:?}", history, command);
                }
                if let Command::Read(k) = *command { prop_assert_eq!(cache.load(&key(k)).await.unwrap().is_some(), model[k as usize].is_some()); }
            }
            Ok(())
        })?;
    }
}
