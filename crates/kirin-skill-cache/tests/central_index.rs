use async_trait::async_trait;
use kirin_core::{Error, Result};
use kirin_skill_cache::SqliteIndexCache;
use kirin_skill_index::{
    CachedIndex, IndexCache, IndexCatalog, IndexLoader, IndexOrigin, IndexTransport,
};
use proptest::prelude::*;
use std::{sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

fn catalog(name: &str) -> IndexCatalog {
    IndexCatalog::try_from_remote(
        &serde_json::to_vec(&serde_json::json!({"skills":[{"name":name,"identifier":name}]}))
            .unwrap(),
    )
    .unwrap()
}
struct Transport(bool);
#[async_trait]
impl IndexTransport for Transport {
    async fn fetch(&self, _: CancellationToken) -> Result<IndexCatalog> {
        if self.0 {
            Err(Error::Adapter("offline".into()))
        } else {
            Ok(catalog("remote"))
        }
    }
}
#[derive(Debug, Clone)]
enum Command {
    Store(u8, u16),
    Refresh(u16, bool),
    Reopen,
    Corrupt,
    InvalidTime,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![4 => (any::<u8>(), 0u16..200).prop_map(|(n,t)| Command::Store(n,t)),
        6 => (0u16..220, any::<bool>()).prop_map(|(t,f)| Command::Refresh(t,f)),
        2 => Just(Command::Reopen), 1 => Just(Command::Corrupt), 1 => Just(Command::InvalidTime)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn persisted_cache_histories_match_independent_freshness_model(commands in proptest::collection::vec(command(), 1..49)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("index.sqlite");
            let mut cache = Arc::new(SqliteIndexCache::try_new(&path).unwrap());
            let mut model: Option<(String,u64)> = None;
            for (step, command) in commands.iter().enumerate() {
                match command {
                    Command::Store(name, at) => {
                        let name = format!("skill-{name}");
                        cache.store(&CachedIndex::try_new(u64::from(*at), Arc::new(catalog(&name))).unwrap()).await.unwrap();
                        model = Some((name,u64::from(*at)));
                    }
                    Command::Reopen => { cache = Arc::new(SqliteIndexCache::try_new(&path).unwrap()); }
                    Command::Corrupt => {
                        rusqlite::Connection::open(&path).unwrap().execute("UPDATE central_index SET payload=x'7B'", []).unwrap();
                        model = None;
                    }
                    Command::InvalidTime => {
                        prop_assert!(CachedIndex::try_new(u64::MAX, Arc::new(catalog("invalid"))).is_err());
                    }
                    Command::Refresh(now, fail) => {
                        let now = u64::from(*now);
                        let usable = model.as_ref().filter(|(_,at)| *at <= now);
                        let expected = if usable.is_some_and(|(_,at)| now - at <= 20) {
                            Some(IndexOrigin::FreshCache)
                        } else if !fail {
                            Some(IndexOrigin::Remote)
                        } else if usable.is_some() { Some(IndexOrigin::StaleCache) } else { None };
                        let loader = IndexLoader::try_new(Arc::new(Transport(*fail)), Some(cache.clone()), Duration::from_secs(20)).unwrap();
                        let got = loader.load_at(now, CancellationToken::new()).await;
                        prop_assert_eq!(got.as_ref().ok().map(|v| v.observation().origin()), expected,
                            "step {} command {:?} model {:?}", step, command, model);
                        if expected == Some(IndexOrigin::Remote) { model = Some(("remote".into(),now)); }
                    }
                }
                let observed = cache.load().await.unwrap().map(|c| (c.catalog().entries()[0].metadata().name().to_owned(), c.observed_at()));
                prop_assert_eq!(&observed,&model,"step {} command {:?}",step,command);
            }
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn concurrent_writers_commit_whole_catalog_timestamp_pairs() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("index.sqlite");
    let a = SqliteIndexCache::try_new(&path).unwrap();
    let b = SqliteIndexCache::try_new(&path).unwrap();
    let first = CachedIndex::try_new(100, Arc::new(catalog("first"))).unwrap();
    let second = CachedIndex::try_new(200, Arc::new(catalog("second"))).unwrap();
    let (x, y) = tokio::join!(a.store(&first), b.store(&second));
    x.unwrap();
    y.unwrap();
    let cached = SqliteIndexCache::try_new(&path)
        .unwrap()
        .load()
        .await
        .unwrap()
        .unwrap();
    let pair = (
        cached.catalog().entries()[0].metadata().name(),
        cached.observed_at(),
    );
    assert!(pair == ("first", 100) || pair == ("second", 200));
}

#[tokio::test]
async fn corrupted_rows_are_misses_and_unrelated_databases_or_schema_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("index.sqlite");
    let cache = SqliteIndexCache::try_new(&path).unwrap();
    let good = CachedIndex::try_new(100, Arc::new(catalog("good"))).unwrap();
    for sql in [
        "UPDATE central_index SET observed_at=-1",
        "UPDATE central_index SET payload=x'7B'",
        "UPDATE central_index SET payload=CAST(replace(CAST(payload AS TEXT),'community','builtin') AS BLOB)",
    ] {
        cache.store(&good).await.unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(sql, [])
            .unwrap();
        assert!(cache.load().await.unwrap().is_none(), "{sql}");
    }
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("CREATE TABLE unexpected (x)", [])
        .unwrap();
    assert!(SqliteIndexCache::try_new(&path).is_err());
    let other = temp.path().join("unrelated.sqlite");
    rusqlite::Connection::open(&other)
        .unwrap()
        .execute("CREATE TABLE data (x)", [])
        .unwrap();
    assert!(SqliteIndexCache::try_new(&other).is_err());
}
