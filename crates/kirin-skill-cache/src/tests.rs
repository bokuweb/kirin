use super::*;
use kirin_skill_github::{
    CatalogCache, CatalogCacheKey, GitHubCatalog, GitHubCatalogEntry, GitHubSkill,
};
use proptest::prelude::*;
use std::time::Duration;

fn key(i: u8) -> CatalogCacheKey {
    CatalogCacheKey::try_new(format!("{i:064x}")).unwrap()
}
fn catalog(version: u8) -> GitHubCatalog {
    let commit = format!("{version:040x}");
    let entry = GitHubCatalogEntry::try_new(
        GitHubSkill::try_new("owner/repo", "skills/research", &commit).unwrap(),
        "---\nname: research\ndescription: Research\n---\nInstructions",
    )
    .unwrap();
    GitHubCatalog::try_new(
        GitHubSkill::try_new("owner/repo", "skills", commit).unwrap(),
        vec![entry],
    )
    .unwrap()
}

#[tokio::test]
async fn cache_reopens_and_checks_expiry_clock_reversal_and_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.sqlite");
    let cache = SqliteCatalogCache::try_new(&path, Duration::from_secs(3600)).unwrap();
    cache.store(&key(0), &catalog(1), 100).await.unwrap();
    drop(cache);
    let cache = SqliteCatalogCache::try_new(&path, Duration::from_secs(3600)).unwrap();
    assert!(cache.load(&key(0), 99).await.unwrap().is_none());
    assert!(cache.load(&key(0), 3700).await.unwrap().is_some());
    assert!(cache.load(&key(0), 3701).await.unwrap().is_none());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE catalogs SET payload = ?1", [r#"{"address":false}"#])
        .unwrap();
    assert!(cache.load(&key(0), 100).await.unwrap().is_none());
}

#[test]
fn invalid_configuration_has_no_filesystem_effects_and_foreign_databases_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing/cache.sqlite");
    for ttl in [
        Duration::ZERO,
        Duration::from_millis(1500),
        Duration::from_secs(86401),
    ] {
        assert!(SqliteCatalogCache::try_new(&path, ttl).is_err());
        assert!(!path.parent().unwrap().exists());
    }
    let path = dir.path().join("foreign.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("CREATE TABLE unrelated (data TEXT)", [])
        .unwrap();
    assert!(SqliteCatalogCache::try_new(&path, Duration::from_secs(5)).is_err());
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='catalogs'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[tokio::test]
async fn bounded_storage_evicts_oldest_rows_and_independent_writers_commit_whole_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.sqlite");
    let a = SqliteCatalogCache::try_new(&path, Duration::from_secs(3600)).unwrap();
    let b = SqliteCatalogCache::try_new(&path, Duration::from_secs(3600)).unwrap();
    for i in 0..65 {
        a.store(&key(i), &catalog(1), i as u64).await.unwrap();
    }
    assert!(a.load(&key(0), 65).await.unwrap().is_none());
    assert!(a.load(&key(1), 65).await.unwrap().is_some());
    let first = catalog(2);
    let second = catalog(3);
    let shared_key = key(64);
    let (x, y) = tokio::join!(
        a.store(&shared_key, &first, 100),
        b.store(&shared_key, &second, 100)
    );
    x.unwrap();
    y.unwrap();
    let loaded = a.load(&key(64), 100).await.unwrap().unwrap();
    assert!(
        [first.address().commit(), second.address().commit()].contains(&loaded.address().commit())
    );
    assert_eq!(
        loaded.entries()[0].address().commit(),
        loaded.address().commit()
    );
}

#[test]
fn matching_database_identity_cannot_hide_changed_constraints_or_extra_objects() {
    let dir = tempfile::tempdir().unwrap();
    for (name, schema) in [
        (
            "nullable",
            "CREATE TABLE catalogs (key TEXT UNIQUE, observed_at INTEGER NOT NULL, payload TEXT NOT NULL)",
        ),
        (
            "trigger",
            "CREATE TABLE catalogs (key TEXT PRIMARY KEY NOT NULL, observed_at INTEGER NOT NULL, payload TEXT NOT NULL); CREATE TRIGGER ignore_insert BEFORE INSERT ON catalogs BEGIN SELECT RAISE(IGNORE); END",
        ),
    ] {
        let path = dir.path().join(name);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(schema).unwrap();
        db.pragma_update(None, "application_id", APPLICATION_ID)
            .unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        assert!(
            SqliteCatalogCache::try_new(&path, Duration::from_secs(5)).is_err(),
            "{name}"
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM catalogs", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[tokio::test]
async fn shared_upstream_ttl_cases_use_real_sqlite_and_checked_payloads() {
    let cases: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/ttl.json")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.sqlite");
    let cache = SqliteCatalogCache::try_new(&path, Duration::from_secs(3600)).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    for case in cases.as_array().unwrap() {
        let at = (10000 - case["age"].as_i64().unwrap()) as u64;
        cache.store(&key(0), &catalog(1), at).await.unwrap();
        match case["encoding"].as_str().unwrap() {
            "malformed" => {
                db.execute("UPDATE catalogs SET payload='broken'", [])
                    .unwrap();
            }
            "missing" => {
                db.execute("DELETE FROM catalogs", []).unwrap();
            }
            "bom" => {
                db.execute("UPDATE catalogs SET payload=char(65279)||payload", [])
                    .unwrap();
            }
            _ => (),
        }
        assert_eq!(
            cache.load(&key(0), 10000).await.unwrap().is_some(),
            case["kirin_hit"].as_bool().unwrap(),
            "{}",
            case["name"]
        );
    }
}

#[tokio::test]
async fn oversized_or_invalid_rows_are_misses_and_writes_enforce_total_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.sqlite");
    let cache = SqliteCatalogCache::try_new(&path, Duration::from_secs(3600)).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    for i in 0..5u8 {
        db.execute(
            "INSERT INTO catalogs VALUES (?1,0,zeroblob(?2))",
            params![key(i).as_str(), MAX_PAYLOAD as i64],
        )
        .unwrap();
    }
    db.execute(
        "UPDATE catalogs SET payload=zeroblob(?1) WHERE key=?2",
        params![MAX_PAYLOAD as i64 + 1, key(0).as_str()],
    )
    .unwrap();
    assert!(cache.load(&key(0), 0).await.unwrap().is_none());
    cache.store(&key(5), &catalog(1), 100).await.unwrap();
    let size: i64 = db
        .query_row(
            "SELECT sum(length(CAST(payload AS BLOB))) FROM catalogs",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(size <= MAX_BYTES);
    assert!(cache.store(&key(6), &catalog(1), u64::MAX).await.is_err());
    assert!(cache.load(&key(6), 100).await.unwrap().is_none());
}

#[derive(Debug, Clone)]
enum Op {
    Store(u8, u8),
    Clock(u16),
    Reopen,
    Corrupt(u8),
    Load,
}
fn op() -> impl Strategy<Value = Op> {
    prop_oneof![5 => (0u8..3, 1u8..4).prop_map(|(k,v)| Op::Store(k,v)),
        3 => (0u16..25).prop_map(Op::Clock), 1 => Just(Op::Reopen),
        1 => (0u8..3).prop_map(Op::Corrupt), 1 => Just(Op::Load)]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn persisted_histories_match_an_independent_time_and_value_model(ops in prop::collection::vec(op(), 1..25)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("cache.sqlite");
            let mut cache = SqliteCatalogCache::try_new(&path, Duration::from_secs(5)).unwrap();
            let mut model: [Option<(u8,u64)>; 3] = [None;3];
            let mut now = 10;
            let mut retained = Vec::new();
            for (step, command) in ops.iter().enumerate() {
                match *command {
                    Op::Store(k,v) => {
                        cache.store(&key(k), &catalog(v), now).await.unwrap();
                        model[k as usize] = Some((v, now));
                    }
                    Op::Clock(t) => now = t as u64,
                    Op::Reopen => { drop(cache); cache = SqliteCatalogCache::try_new(&path, Duration::from_secs(5)).unwrap(); }
                    Op::Corrupt(k) => {
                        rusqlite::Connection::open(&path).unwrap().execute("UPDATE catalogs SET payload='broken' WHERE key=?1", [key(k).as_str()]).unwrap();
                        model[k as usize] = None;
                    }
                    Op::Load => (),
                }
                for k in 0..3u8 {
                    let expected = model[k as usize].filter(|(_,at)| now >= *at && now - *at <= 5).map(|(v,_)| format!("{v:040x}"));
                    let actual = cache.load(&key(k), now).await.unwrap();
                    prop_assert_eq!(actual.as_ref().map(|c| c.address().commit().to_owned()), expected, "step {} {:?}", step, command);
                    if let Some(value) = actual {
                        retained.push((serde_json::to_value(&value).unwrap(), value));
                    }
                }
                for (snapshot, value) in &retained { prop_assert_eq!(&serde_json::to_value(value).unwrap(), snapshot); }
            }
            Ok(())
        })?;
    }
}
