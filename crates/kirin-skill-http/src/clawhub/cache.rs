use super::*;
use kirin_skill_github::CatalogCacheKey;
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// A complete catalog and its original observation time. Partial walks cannot
/// enter persistence; loading a value never renews its age.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "CachedData")]
pub struct CachedClawHubCatalog {
    observed_at: u64,
    catalog: ClawHubCatalog,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedData {
    observed_at: u64,
    catalog: ClawHubCatalog,
}
impl TryFrom<CachedData> for CachedClawHubCatalog {
    type Error = Error;
    fn try_from(value: CachedData) -> Result<Self> {
        Self::try_new(value.observed_at, value.catalog)
    }
}
impl CachedClawHubCatalog {
    /// `observed_at` is the original observation time in Unix epoch seconds.
    pub fn try_new(observed_at: u64, catalog: ClawHubCatalog) -> Result<Self> {
        if observed_at > i64::MAX as u64 || catalog.stop() != ClawHubCatalogStop::Exhausted {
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
    pub fn catalog(&self) -> &ClawHubCatalog {
        &self.catalog
    }
}

/// Optional metadata persistence. Errors are cache misses; executable bundles
/// are always acquired and checked separately. TTL is enforced by the source.
#[async_trait::async_trait]
pub trait ClawHubCatalogCache: Send + Sync {
    async fn load(&self, key: &CatalogCacheKey) -> Result<Option<CachedClawHubCatalog>>;
    async fn store(&self, key: &CatalogCacheKey, value: &CachedClawHubCatalog) -> Result<()>;
    /// Adapters written before search persistence remain catalog-only.
    async fn load_search(&self, _: &CatalogCacheKey) -> Result<Option<CachedClawHubSearch>> {
        Ok(None)
    }
    async fn store_search(&self, _: &CatalogCacheKey, _: &CachedClawHubSearch) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClawHubSearchKind {
    Catalog,
    Listing,
}

/// Finalized, bounded discovery results, never executable bundle contents.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "SearchData")]
pub struct CachedClawHubSearch {
    observed_at: u64,
    entries: Vec<ClawHubEntry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchData {
    observed_at: u64,
    entries: Vec<ClawHubEntry>,
}
impl TryFrom<SearchData> for CachedClawHubSearch {
    type Error = Error;
    fn try_from(value: SearchData) -> Result<Self> {
        Self::try_new(value.observed_at, value.entries)
    }
}
impl CachedClawHubSearch {
    pub fn try_new(observed_at: u64, entries: Vec<ClawHubEntry>) -> Result<Self> {
        let mut seen = BTreeSet::new();
        if observed_at > i64::MAX as u64
            || entries.len() > 100
            || entries
                .iter()
                .any(|entry| !seen.insert(entry.address().slug().to_lowercase()))
        {
            return Err(invalid());
        }
        Ok(Self {
            observed_at,
            entries,
        })
    }
    pub fn observed_at(&self) -> u64 {
        self.observed_at
    }
    pub fn entries(&self) -> &[ClawHubEntry] {
        &self.entries
    }
}
impl ClawHubSource {
    pub(super) async fn persisted_search(
        &self,
        query: &str,
        limit: usize,
        kind: ClawHubSearchKind,
    ) -> Option<Vec<ClawHubEntry>> {
        let cache = self.persistent_catalog_cache.as_ref()?;
        let value = cache
            .load_search(&self.search_cache_key(query, limit, kind).ok()?)
            .await
            .ok()??;
        let age = now()?.checked_sub(value.observed_at())?;
        (age <= super::discovery::CATALOG_TTL.as_secs()).then_some(value.entries)
    }
    pub(super) async fn persist_search(
        &self,
        query: &str,
        limit: usize,
        kind: ClawHubSearchKind,
        entries: &[ClawHubEntry],
    ) {
        if let (Some(cache), Ok(key), Some(at)) = (
            &self.persistent_catalog_cache,
            self.search_cache_key(query, limit, kind),
            now(),
        ) && let Ok(value) = CachedClawHubSearch::try_new(at, entries.to_vec())
        {
            let _ = cache.store_search(&key, &value).await;
        }
    }
    pub fn search_cache_key(
        &self,
        query: &str,
        limit: usize,
        kind: ClawHubSearchKind,
    ) -> Result<CatalogCacheKey> {
        if query.len() > 1024 || query.chars().any(char::is_control) || !(1..=100).contains(&limit)
        {
            return Err(invalid());
        }
        CatalogCacheKey::try_new(kirin_core::digest(&serde_json::to_vec(
            &serde_json::json!([
                "kirin-clawhub-search-v1",
                self.base.as_str(),
                kind,
                query.trim(),
                limit
            ]),
        )?))
    }
    pub fn try_with_catalog_cache(mut self, cache: Arc<dyn ClawHubCatalogCache>) -> Result<Self> {
        self.persistent_catalog_cache = Some(cache);
        Ok(self)
    }
    /// Versioned digest scopes persisted data to this registry endpoint.
    pub fn catalog_cache_key(&self) -> Result<CatalogCacheKey> {
        CatalogCacheKey::try_new(kirin_core::digest(&serde_json::to_vec(
            &serde_json::json!(["kirin-clawhub-catalog-v1", self.base.as_str()]),
        )?))
    }
    pub(super) async fn persisted_catalog(&self) -> Option<(tokio::time::Instant, ClawHubCatalog)> {
        let cache = self.persistent_catalog_cache.as_ref()?;
        let value = cache.load(&self.catalog_cache_key().ok()?).await.ok()??;
        let age = now()?.checked_sub(value.observed_at())?;
        if age > super::discovery::CATALOG_TTL.as_secs() {
            return None;
        }
        let at = tokio::time::Instant::now().checked_sub(Duration::from_secs(age))?;
        Some((at, value.catalog))
    }
    pub(super) async fn persist_catalog(&self, report: &ClawHubCatalog) {
        if let (Some(cache), Ok(key), Some(at)) = (
            &self.persistent_catalog_cache,
            self.catalog_cache_key(),
            now(),
        ) && let Ok(value) = CachedClawHubCatalog::try_new(at, report.clone())
        {
            let _ = cache.store(&key, &value).await;
        }
    }
}
fn now() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}
