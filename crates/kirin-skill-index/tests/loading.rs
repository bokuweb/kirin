use async_trait::async_trait;
use kirin_core::{Error, Result};
use kirin_skill_index::{
    CachedIndex, IndexCache, IndexCatalog, IndexLoader, IndexOrigin, IndexTransport,
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn catalog() -> IndexCatalog {
    IndexCatalog::try_from_remote(br#"{"skills":[{"name":"safe","identifier":"safe"}]}"#).unwrap()
}
struct Transport {
    calls: AtomicUsize,
    fail: bool,
}
#[async_trait]
impl IndexTransport for Transport {
    async fn fetch(&self, _: CancellationToken) -> Result<IndexCatalog> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            Err(Error::Adapter("SECRET remote error".into()))
        } else {
            Ok(catalog())
        }
    }
}
#[derive(Default)]
struct Cache {
    value: Mutex<Option<CachedIndex>>,
    fail: bool,
}
#[async_trait]
impl IndexCache for Cache {
    async fn load(&self) -> Result<Option<CachedIndex>> {
        if self.fail {
            Err(Error::Integrity)
        } else {
            Ok(self.value.lock().unwrap().clone())
        }
    }
    async fn store(&self, value: &CachedIndex) -> Result<()> {
        if self.fail {
            Err(Error::Integrity)
        } else {
            *self.value.lock().unwrap() = Some(value.clone());
            Ok(())
        }
    }
}

#[tokio::test]
async fn cache_is_fresh_through_inclusive_ttl_and_stale_only_after_failed_refresh() {
    let cache = Arc::new(Cache::default());
    cache
        .store(&CachedIndex::try_new(10, Arc::new(catalog())).unwrap())
        .await
        .unwrap();
    let transport = Arc::new(Transport {
        calls: AtomicUsize::new(0),
        fail: true,
    });
    let loader =
        IndexLoader::try_new(transport.clone(), Some(cache), Duration::from_secs(20)).unwrap();
    let fresh = loader.load_at(30, CancellationToken::new()).await.unwrap();
    assert_eq!(fresh.observation().origin(), IndexOrigin::FreshCache);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    let stale = loader.load_at(31, CancellationToken::new()).await.unwrap();
    assert_eq!(stale.observation().origin(), IndexOrigin::StaleCache);
    assert_eq!(stale.catalog().entries().len(), 1);
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert!(
        !serde_json::to_string(stale.observation())
            .unwrap()
            .contains("SECRET")
    );
}

#[tokio::test]
async fn future_cache_is_ignored_and_cache_failures_are_observable_but_do_not_block_remote() {
    let cache = Arc::new(Cache::default());
    cache
        .store(&CachedIndex::try_new(100, Arc::new(catalog())).unwrap())
        .await
        .unwrap();
    let transport = Arc::new(Transport {
        calls: AtomicUsize::new(0),
        fail: true,
    });
    let loader = IndexLoader::try_new(transport, Some(cache), Duration::from_secs(20)).unwrap();
    assert!(loader.load_at(99, CancellationToken::new()).await.is_err());
    let transport = Arc::new(Transport {
        calls: AtomicUsize::new(0),
        fail: false,
    });
    let loader = IndexLoader::try_new(
        transport,
        Some(Arc::new(Cache {
            fail: true,
            ..Default::default()
        })),
        Duration::from_secs(20),
    )
    .unwrap();
    let loaded = loader.load_at(100, CancellationToken::new()).await.unwrap();
    let value = serde_json::to_value(loaded.observation()).unwrap();
    assert_eq!(value["origin"], "remote");
    assert_eq!(value["cache_read_failed"], true);
    assert_eq!(value["cache_write_failed"], true);
}

#[tokio::test]
async fn cancelled_load_never_uses_stale_cache_or_contacts_transport() {
    let transport = Arc::new(Transport {
        calls: AtomicUsize::new(0),
        fail: false,
    });
    let loader = IndexLoader::try_new(transport.clone(), None, Duration::from_secs(20)).unwrap();
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        loader.load_at(100, token).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    assert!(CachedIndex::try_new(u64::MAX, Arc::new(catalog())).is_err());
    assert!(IndexLoader::try_new(transport, None, Duration::ZERO).is_err());
}
