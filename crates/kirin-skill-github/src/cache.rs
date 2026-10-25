//! Optional discovery-only persistence. Cache failures fall back to remote reads.
use super::*;
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// A versioned digest scoped to endpoint, credential identity and checked tap selector.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CatalogCacheKey(String);
impl CatalogCacheKey {
    pub fn try_new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.len() != 64
            || !value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::Invalid("catalog cache key".into()));
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Persistence is an adapter. Values must be reconstructed through checked constructors.
#[async_trait::async_trait]
pub trait CatalogCache: Send + Sync {
    async fn load(&self, key: &CatalogCacheKey, now: u64) -> Result<Option<GitHubCatalog>>;
    async fn store(
        &self,
        key: &CatalogCacheKey,
        catalog: &GitHubCatalog,
        observed_at: u64,
    ) -> Result<()>;
}
impl GitHubSource {
    pub fn try_with_catalog_cache(mut self, cache: Arc<dyn CatalogCache>) -> Result<Self> {
        self.catalog_cache = Some(cache);
        Ok(self)
    }
    /// Opaque discovery identity, suitable for inspecting or preloading a cache adapter.
    pub fn catalog_cache_key(&self, tap: &GitHubTap) -> Result<CatalogCacheKey> {
        let scope = serde_json::to_vec(&serde_json::json!([
            "kirin-github-catalog-v1",
            self.endpoint.as_str(),
            self.credential_scope,
            tap
        ]))?;
        CatalogCacheKey::try_new(kirin_core::digest(&scope))
    }
    pub(super) async fn cached_catalog(&self, tap: &GitHubTap) -> Option<GitHubCatalog> {
        let cache = self.catalog_cache.as_ref()?;
        let key = self.catalog_cache_key(tap).ok()?;
        let catalog = cache.load(&key, now()).await.ok()??;
        tap.accepts_catalog(&catalog).then_some(catalog)
    }
    pub(super) async fn cache_catalog(&self, tap: &GitHubTap, catalog: &GitHubCatalog) {
        if let (Some(cache), Ok(key)) = (&self.catalog_cache, self.catalog_cache_key(tap)) {
            let _ = cache.store(&key, catalog, now()).await;
        }
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
