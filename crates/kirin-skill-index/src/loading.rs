use super::*;
use std::time::Duration;

#[derive(Clone)]
pub struct CachedIndex {
    observed_at: u64,
    catalog: Arc<IndexCatalog>,
}
impl CachedIndex {
    pub fn try_new(observed_at: u64, catalog: Arc<IndexCatalog>) -> Result<Self> {
        if observed_at > i64::MAX as u64 {
            return Err(invalid());
        }
        Ok(Self {
            observed_at,
            catalog,
        })
    }
    pub fn observed_at(&self) -> u64 {
        self.observed_at
    }
    pub fn catalog(&self) -> &Arc<IndexCatalog> {
        &self.catalog
    }
}

#[async_trait]
pub trait IndexCache: Send + Sync {
    async fn load(&self) -> Result<Option<CachedIndex>>;
    async fn store(&self, value: &CachedIndex) -> Result<()>;
}
#[async_trait]
pub trait IndexTransport: Send + Sync {
    async fn fetch(&self, cancel: CancellationToken) -> Result<IndexCatalog>;
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexOrigin {
    Remote,
    FreshCache,
    StaleCache,
}
#[derive(Debug, Clone, Serialize)]
pub struct IndexLoadObservation {
    origin: IndexOrigin,
    accepted_entries: usize,
    rejected_entries: usize,
    cache_read_failed: bool,
    cache_write_failed: bool,
}
impl IndexLoadObservation {
    pub fn origin(&self) -> IndexOrigin {
        self.origin
    }
}
pub struct LoadedIndex {
    catalog: Arc<IndexCatalog>,
    observation: IndexLoadObservation,
}
impl LoadedIndex {
    fn new(
        catalog: Arc<IndexCatalog>,
        origin: IndexOrigin,
        read_failed: bool,
        write_failed: bool,
    ) -> Self {
        let observation = IndexLoadObservation {
            origin,
            accepted_entries: catalog.entries().len(),
            rejected_entries: catalog.rejected_entries(),
            cache_read_failed: read_failed,
            cache_write_failed: write_failed,
        };
        Self {
            catalog,
            observation,
        }
    }
    pub fn catalog(&self) -> &Arc<IndexCatalog> {
        &self.catalog
    }
    pub fn observation(&self) -> &IndexLoadObservation {
        &self.observation
    }
}

/// Freshness is inclusive; failed refreshes may reuse nonfuture stale metadata.
/// Cancellation always wins over fallback. Cache failures never grant authority.
pub struct IndexLoader {
    transport: Arc<dyn IndexTransport>,
    cache: Option<Arc<dyn IndexCache>>,
    ttl_seconds: u64,
}
impl IndexLoader {
    pub fn try_new(
        transport: Arc<dyn IndexTransport>,
        cache: Option<Arc<dyn IndexCache>>,
        ttl: Duration,
    ) -> Result<Self> {
        if ttl.subsec_nanos() != 0 || !(1..=86_400).contains(&ttl.as_secs()) {
            return Err(invalid());
        }
        Ok(Self {
            transport,
            cache,
            ttl_seconds: ttl.as_secs(),
        })
    }
    pub async fn load_at(&self, now: u64, cancel: CancellationToken) -> Result<LoadedIndex> {
        if now > i64::MAX as u64 {
            return Err(invalid());
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut read_failed = false;
        let cached = if let Some(cache) = &self.cache {
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                value = cache.load() => value,
            };
            match result {
                Ok(value) => value.filter(|c| c.observed_at <= now),
                Err(_) => {
                    read_failed = true;
                    None
                }
            }
        } else {
            None
        };
        if let Some(cached) = &cached
            && now - cached.observed_at <= self.ttl_seconds
        {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            return Ok(LoadedIndex::new(
                cached.catalog.clone(),
                IndexOrigin::FreshCache,
                read_failed,
                false,
            ));
        }
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            value = self.transport.fetch(cancel.child_token()) => value,
        };
        if cancel.is_cancelled() || matches!(result, Err(Error::Cancelled)) {
            return Err(Error::Cancelled);
        }
        match result {
            Ok(catalog) => {
                let catalog = Arc::new(catalog);
                let value = CachedIndex::try_new(now, catalog.clone())?;
                let write_failed = if let Some(cache) = &self.cache {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(Error::Cancelled),
                        result = cache.store(&value) => result.is_err(),
                    }
                } else {
                    false
                };
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                Ok(LoadedIndex::new(
                    catalog,
                    IndexOrigin::Remote,
                    read_failed,
                    write_failed,
                ))
            }
            Err(_) => cached
                .map(|c| LoadedIndex::new(c.catalog, IndexOrigin::StaleCache, read_failed, false))
                .ok_or_else(|| Error::Adapter("central skill index unavailable".into())),
        }
    }
}
