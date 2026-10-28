use kirin_skill_cache::SqliteClawHubCache;
use kirin_skill_github::CatalogCacheKey;
use kirin_skill_http::{
    CachedClawHubCatalog, CachedClawHubSearch, ClawHubCatalog, ClawHubCatalogCache,
    ClawHubCatalogStop, ClawHubEntry, ClawHubSkill,
};
use proptest::prelude::*;

fn key(n: u8) -> CatalogCacheKey {
    CatalogCacheKey::try_new(format!("{n:064x}")).unwrap()
}
fn entry(n: u8) -> ClawHubEntry {
    ClawHubEntry::try_new(
        ClawHubSkill::try_new(format!("skill-{n}")).unwrap(),
        format!("Skill {n}"),
        String::new(),
        vec![],
    )
    .unwrap()
}
fn search(n: u8, at: u64) -> CachedClawHubSearch {
    CachedClawHubSearch::try_new(at, vec![entry(n)]).unwrap()
}
fn catalog(n: u8, at: u64) -> CachedClawHubCatalog {
    CachedClawHubCatalog::try_new(
        at,
        ClawHubCatalog::try_new(vec![entry(n)], ClawHubCatalogStop::Exhausted).unwrap(),
    )
    .unwrap()
}
const V1: &str = "CREATE TABLE clawhub_catalogs (key TEXT PRIMARY KEY NOT NULL, observed_at INTEGER NOT NULL, payload BLOB NOT NULL)";

#[tokio::test]
async fn version_one_upgrades_atomically_and_preserves_catalogs_across_reopen() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(V1).unwrap();
    db.pragma_update(None, "application_id", 0x4b534333i64)
        .unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    db.execute(
        "INSERT INTO clawhub_catalogs VALUES (?1,?2,?3)",
        rusqlite::params![
            key(0).as_str(),
            10,
            serde_json::to_vec(&catalog(4, 10)).unwrap()
        ],
    )
    .unwrap();
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    cache.store_search(&key(0), &search(5, 20)).await.unwrap();
    drop(cache);
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    assert_eq!(
        cache
            .load(&key(0))
            .await
            .unwrap()
            .unwrap()
            .catalog()
            .entries()[0]
            .address()
            .slug(),
        "skill-4"
    );
    assert_eq!(
        cache.load_search(&key(0)).await.unwrap().unwrap().entries()[0]
            .address()
            .slug(),
        "skill-5"
    );
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn rejected_legacy_schema_is_not_partially_migrated() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(V1).unwrap();
    db.execute_batch("CREATE TRIGGER changed AFTER INSERT ON clawhub_catalogs BEGIN DELETE FROM clawhub_catalogs; END").unwrap();
    db.pragma_update(None, "application_id", 0x4b534333i64)
        .unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    assert!(SqliteClawHubCache::try_new(&path).is_err());
    assert_eq!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='clawhub_searches'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[tokio::test]
async fn catalogs_and_searches_share_row_budget_without_colliding_keys() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.sqlite");
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    cache.store(&key(0), &catalog(4, 10)).await.unwrap();
    for n in 0..64u8 {
        cache
            .store_search(&key(n), &search(n, 20 + u64::from(n)))
            .await
            .unwrap();
    }
    assert!(cache.load(&key(0)).await.unwrap().is_none());
    assert_eq!(
        cache.load_search(&key(0)).await.unwrap().unwrap().entries()[0]
            .address()
            .slug(),
        "skill-0"
    );
    cache.store(&key(0), &catalog(9, 100)).await.unwrap();
    assert!(cache.load_search(&key(0)).await.unwrap().is_none());
    assert_eq!(
        cache.load(&key(0)).await.unwrap().unwrap().observed_at(),
        100
    );
    let db = rusqlite::Connection::open(path).unwrap();
    assert_eq!(db.query_row("SELECT (SELECT count(*) FROM clawhub_catalogs)+(SELECT count(*) FROM clawhub_searches)", [], |r| r.get::<_,i64>(0)).unwrap(), 64);
}

#[derive(Clone, Debug)]
enum Command {
    Save(bool, u8, u8, u16),
    Corrupt(bool, u8),
    Reopen,
    Read,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        (any::<bool>(), 0..4u8, any::<u8>(), any::<u16>())
            .prop_map(|(s, k, n, t)| Command::Save(s, k, n, t)),
        (any::<bool>(), 0..4u8).prop_map(|(s, k)| Command::Corrupt(s, k)),
        Just(Command::Reopen),
        Just(Command::Read),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn mixed_search_and_catalog_history_matches_model(history in prop::collection::vec(command(),1..25)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("cache.sqlite");
            let mut cache = SqliteClawHubCache::try_new(&path).unwrap();
            let mut model = [[None;4];2];
            for (step, command) in history.iter().enumerate() {
                match *command {
                    Command::Save(s,k,n,t) => {
                        if s { cache.store_search(&key(k), &search(n,u64::from(t))).await.unwrap(); }
                        else { cache.store(&key(k), &catalog(n,u64::from(t))).await.unwrap(); }
                        model[usize::from(s)][k as usize] = Some((n,t));
                    }
                    Command::Corrupt(s,k) => {
                        let table = if s { "clawhub_searches" } else { "clawhub_catalogs" };
                        rusqlite::Connection::open(&path).unwrap().execute(&format!("UPDATE {table} SET payload=x'00' WHERE key=?1"), [key(k).as_str()]).unwrap();
                        model[usize::from(s)][k as usize] = None;
                    }
                    Command::Reopen => { drop(cache); cache = SqliteClawHubCache::try_new(&path).unwrap(); }
                    Command::Read => {}
                }
                for k in 0..4u8 {
                    let catalog = cache.load(&key(k)).await.unwrap().map(|v| (v.catalog().entries()[0].address().slug().to_owned(),v.observed_at()));
                    let search = cache.load_search(&key(k)).await.unwrap().map(|v| (v.entries()[0].address().slug().to_owned(),v.observed_at()));
                    for (s,actual) in [(false,catalog),(true,search)] {
                        let expected = model[usize::from(s)][k as usize].map(|(n,t)| (format!("skill-{n}"),u64::from(t)));
                        assert_eq!(actual,expected,"step {step}: {command:?}, search={s}, key={k}");
                    }
                }
            }
        });
    }
}

#[tokio::test]
async fn malformed_search_rows_are_misses_and_cannot_invalidate_catalogs() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.sqlite");
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    cache.store(&key(0), &catalog(7, 1)).await.unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    for mutation in [
        "payload=x'00'",
        "observed_at=-1",
        "observed_at=2",
        "observed_at='invalid'",
        "payload=CAST(payload AS TEXT)",
        "payload=CAST('{\"observed_at\":1,\"entries\":[],\"extra\":1}' AS BLOB)",
        "payload=CAST('{\"observed_at\":18446744073709551615,\"entries\":[]}' AS BLOB)",
    ] {
        cache.store_search(&key(0), &search(1, 1)).await.unwrap();
        db.execute(&format!("UPDATE clawhub_searches SET {mutation}"), [])
            .unwrap();
        assert!(
            cache.load_search(&key(0)).await.unwrap().is_none(),
            "{mutation}"
        );
        assert_eq!(
            cache
                .load(&key(0))
                .await
                .unwrap()
                .unwrap()
                .catalog()
                .entries()[0]
                .address()
                .slug(),
            "skill-7"
        );
    }
}

#[tokio::test]
async fn mixed_payloads_share_serialized_byte_budget_including_json_escaping() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.sqlite");
    let cache = SqliteClawHubCache::try_new(&path).unwrap();
    let entries: Vec<_> = (0..192)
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
    cache
        .store(
            &key(0),
            &CachedClawHubCatalog::try_new(
                1,
                ClawHubCatalog::try_new(entries.clone(), ClawHubCatalogStop::Exhausted).unwrap(),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    for n in 1..=2 {
        cache
            .store_search(
                &key(n),
                &CachedClawHubSearch::try_new(u64::from(n + 1), entries[..100].to_vec()).unwrap(),
            )
            .await
            .unwrap();
    }
    // The third payload pushes the combined size beyond 64 MiB. Neither
    // individual table exceeds the cap, so per-table accounting would fail.
    assert!(cache.load(&key(0)).await.unwrap().is_none());
    for n in 1..=2 {
        assert!(cache.load_search(&key(n)).await.unwrap().is_some());
    }
    let bytes: i64 = rusqlite::Connection::open(path).unwrap().query_row(
        "SELECT sum(length(payload)) FROM (SELECT payload FROM clawhub_catalogs UNION ALL SELECT payload FROM clawhub_searches)", [], |r| r.get(0)).unwrap();
    assert!(bytes <= 64 * 1024 * 1024);
}

#[tokio::test]
async fn independent_connections_preserve_cross_table_identity_and_atomic_pairs() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cache.sqlite");
    let a = SqliteClawHubCache::try_new(&path).unwrap();
    let b = SqliteClawHubCache::try_new(&path).unwrap();
    let reader = SqliteClawHubCache::try_new(&path).unwrap();
    let ((), (), ()) = tokio::join!(
        async {
            for n in 0..16 {
                a.store(&key(0), &catalog(n, u64::from(n))).await.unwrap();
            }
        },
        async {
            for n in 16..32 {
                b.store_search(&key(0), &search(n, u64::from(n)))
                    .await
                    .unwrap();
            }
        },
        async {
            for _ in 0..32 {
                if let Some(v) = reader.load(&key(0)).await.unwrap() {
                    assert_eq!(
                        v.catalog().entries()[0].address().slug(),
                        format!("skill-{}", v.observed_at())
                    );
                }
                if let Some(v) = reader.load_search(&key(0)).await.unwrap() {
                    assert_eq!(
                        v.entries()[0].address().slug(),
                        format!("skill-{}", v.observed_at())
                    );
                }
            }
        }
    );
    assert_eq!(
        reader.load(&key(0)).await.unwrap().unwrap().observed_at(),
        15
    );
    assert_eq!(
        reader
            .load_search(&key(0))
            .await
            .unwrap()
            .unwrap()
            .observed_at(),
        31
    );
}
