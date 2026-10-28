use super::*;
use kirin_skill_github::CatalogCacheKey;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Default)]
struct Cache {
    value: Mutex<Option<CachedClawHubCatalog>>,
    writes: AtomicUsize,
    fail: AtomicBool,
    slow: AtomicBool,
}
#[async_trait::async_trait]
impl ClawHubCatalogCache for Cache {
    async fn load(&self, _: &CatalogCacheKey) -> Result<Option<CachedClawHubCatalog>> {
        if self.fail.load(Ordering::Relaxed) {
            return Err(Error::Adapter("cache".into()));
        }
        Ok(self.value.lock().unwrap().clone())
    }
    async fn store(&self, _: &CatalogCacheKey, value: &CachedClawHubCatalog) -> Result<()> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        if self.fail.load(Ordering::Relaxed) {
            return Err(Error::Adapter("cache".into()));
        }
        if self.slow.load(Ordering::Relaxed) {
            tokio::time::pause();
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        *self.value.lock().unwrap() = Some(value.clone());
        Ok(())
    }
}
fn snapshot(at: u64) -> CachedClawHubCatalog {
    CachedClawHubCatalog::try_new(
        at,
        ClawHubCatalog::try_new(
            vec![
                ClawHubEntry::try_new(
                    ClawHubSkill::try_new("saved").unwrap(),
                    "Saved".into(),
                    String::new(),
                    vec![],
                )
                .unwrap(),
            ],
            ClawHubCatalogStop::Exhausted,
        )
        .unwrap(),
    )
    .unwrap()
}
fn epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

struct PendingCache {
    active: Arc<AtomicUsize>,
    entered: tokio::sync::Notify,
}
struct Active(Arc<AtomicUsize>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[async_trait::async_trait]
impl ClawHubCatalogCache for PendingCache {
    async fn load(&self, _: &CatalogCacheKey) -> Result<Option<CachedClawHubCatalog>> {
        self.active.fetch_add(1, Ordering::SeqCst);
        let _active = Active(self.active.clone());
        self.entered.notify_one();
        std::future::pending().await
    }
    async fn store(&self, _: &CatalogCacheKey, _: &CachedClawHubCatalog) -> Result<()> {
        unreachable!()
    }
}

#[tokio::test(start_paused = true)]
async fn persistent_reads_obey_deadline_and_cancellation_and_release_borrowed_work() {
    for cancelled in [false, true] {
        let cache = Arc::new(PendingCache {
            active: Arc::new(AtomicUsize::new(0)),
            entered: tokio::sync::Notify::new(),
        });
        let source = ClawHubSource::try_new(Duration::from_secs(1))
            .unwrap()
            .try_with_catalog_cache(cache.clone())
            .unwrap();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let task = tokio::spawn(async move { source.catalog(0, token).await });
        cache.entered.notified().await;
        if cancelled {
            cancel.cancel();
        } else {
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        let result = task.await.unwrap();
        if cancelled {
            assert!(matches!(result, Err(Error::Cancelled)));
        } else {
            assert!(matches!(result, Err(Error::Adapter(message)) if message.contains("deadline")));
        }
        assert_eq!(cache.active.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn cache_identity_includes_endpoint_and_checked_values_reject_partial_or_unknown_fields() {
    let mut source = ClawHubSource::try_new(Duration::from_secs(1)).unwrap();
    let key = source.catalog_cache_key().unwrap();
    source.base = Url::parse("https://another.example.org/api/v1/").unwrap();
    assert_ne!(source.catalog_cache_key().unwrap(), key);
    let value = serde_json::to_value(snapshot(epoch())).unwrap();
    let mut bad = value.clone();
    bad["catalog"]["stop"] = json!("limit");
    assert!(serde_json::from_value::<CachedClawHubCatalog>(bad).is_err());
    let mut bad = value;
    bad["extra"] = json!(true);
    assert!(serde_json::from_value::<CachedClawHubCatalog>(bad).is_err());
}

#[tokio::test]
async fn persisted_age_is_preserved_in_memory_instead_of_renewed() {
    let mut r = Registry::new().await;
    let cache = Arc::new(Cache::default());
    *cache.value.lock().unwrap() = Some(snapshot(epoch() - 21_590));
    let source = std::mem::replace(
        &mut r.source,
        ClawHubSource::try_new(Duration::from_secs(5)).unwrap(),
    );
    r.source = source.try_with_catalog_cache(cache.clone()).unwrap();
    let report = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    assert_eq!(report.entries()[0].address().slug(), "saved");
    assert!(r.calls().is_empty());
    *cache.value.lock().unwrap() = None;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();
    r.json("skills?limit=200", json!({"items":[{"slug":"remote"}]}));
    let report = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    assert_eq!(report.entries()[0].address().slug(), "remote");
    assert_eq!(r.calls().len(), 1);
}

#[tokio::test]
async fn slow_persistence_does_not_renew_the_memory_snapshot() {
    let mut r = Registry::new().await;
    let cache = Arc::new(Cache::default());
    cache.slow.store(true, Ordering::Relaxed);
    let source = std::mem::replace(
        &mut r.source,
        ClawHubSource::try_new(Duration::from_secs(5)).unwrap(),
    );
    r.source = source.try_with_catalog_cache(cache.clone()).unwrap();
    r.json("skills?limit=200", json!({"items":[{"slug":"remote"}]}));
    r.source.catalog(0, CancellationToken::new()).await.unwrap();
    *cache.value.lock().unwrap() = None;
    cache.slow.store(false, Ordering::Relaxed);
    tokio::time::advance(Duration::from_secs(21_599)).await;
    tokio::time::resume();
    r.json("skills?limit=200", json!({"items":[{"slug":"next"}]}));
    let report = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    assert_eq!(report.entries()[0].address().slug(), "next");
    assert_eq!(r.calls().len(), 2);
}

#[tokio::test]
async fn stale_future_failed_cache_reads_and_partial_walks_fall_back_safely() {
    for (at, failed) in [
        (epoch() - 21_601, false),
        (epoch() + 60, false),
        (epoch(), true),
    ] {
        let mut r = Registry::new().await;
        let cache = Arc::new(Cache::default());
        *cache.value.lock().unwrap() = Some(snapshot(at));
        cache.fail.store(failed, Ordering::Relaxed);
        let source = std::mem::replace(
            &mut r.source,
            ClawHubSource::try_new(Duration::from_secs(5)).unwrap(),
        );
        r.source = source.try_with_catalog_cache(cache.clone()).unwrap();
        r.json(
            "skills?limit=200",
            json!({"items":[{"slug":"remote"}],"nextCursor":"more"}),
        );
        let report = r.source.catalog(1, CancellationToken::new()).await.unwrap();
        assert_eq!(report.stop(), ClawHubCatalogStop::Limit);
        assert_eq!(cache.writes.load(Ordering::Relaxed), 0);
        assert_eq!(
            cache.value.lock().unwrap().as_ref().unwrap().observed_at(),
            at
        );
        r.json("skills?limit=200", json!({"items":[{"slug":"complete"}]}));
        let report = r.source.catalog(0, CancellationToken::new()).await.unwrap();
        assert_eq!(report.entries()[0].address().slug(), "complete");
        assert_eq!(cache.writes.load(Ordering::Relaxed), 1);
        assert_eq!(r.calls().len(), 2);
    }
}
