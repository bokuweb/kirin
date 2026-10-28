//! Bounded, optional SQLite persistence for discovery metadata, never executable bundles.
mod central_index;
mod clawhub;
pub use central_index::SqliteIndexCache;
pub use clawhub::SqliteClawHubCache;
use kirin_core::{Error, Result};
use kirin_skill_github::{CatalogCache, CatalogCacheKey, GitHubCatalog};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

const APPLICATION_ID: i64 = 0x4b534331;
const CATALOG_SCHEMA: &str = "CREATE TABLE catalogs (key TEXT PRIMARY KEY NOT NULL, observed_at INTEGER NOT NULL, payload TEXT NOT NULL)";
const MAX_PAYLOAD: usize = 16 * 1024 * 1024;
const MAX_ROWS: i64 = 64;
const MAX_BYTES: i64 = 64 * 1024 * 1024;

/// At most 64 catalogs and 64 MiB of serialized metadata; each row is at most 16 MiB.
/// Expiry is inclusive, based on observation time. Future observations are misses.
pub struct SqliteCatalogCache {
    db: Arc<Mutex<Connection>>,
    ttl: u64,
}
impl SqliteCatalogCache {
    pub fn try_new(path: impl AsRef<Path>, ttl: Duration) -> Result<Self> {
        if ttl.subsec_nanos() != 0 || !(1..=86400).contains(&ttl.as_secs()) {
            return Err(Error::Invalid(
                "catalog cache TTL (whole seconds, 1–86400)".into(),
            ));
        }
        let path = path.as_ref();
        let name = path
            .file_name()
            .ok_or_else(|| Error::Invalid("catalog cache path".into()))?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        let path = std::fs::canonicalize(parent)?.join(name);
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(storage)?;
        db.busy_timeout(Duration::from_secs(2)).map_err(storage)?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let id: i64 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(storage)?;
        let version: i64 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(storage)?;
        let objects: i64 = tx
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(storage)?;
        if id == 0 && version == 0 && objects == 0 {
            tx.execute_batch(CATALOG_SCHEMA).map_err(storage)?;
            tx.pragma_update(None, "application_id", APPLICATION_ID)
                .map_err(storage)?;
            tx.pragma_update(None, "user_version", 1).map_err(storage)?;
        } else if id != APPLICATION_ID || version != 1 {
            return Err(Error::Invalid(
                "catalog cache database identity or version".into(),
            ));
        }
        let (objects, schema): (i64, Option<String>) = tx.query_row(
            "SELECT count(*), max(CASE WHEN type='table' AND name='catalogs' THEN sql END) FROM sqlite_master",
            [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).map_err(storage)?;
        // Version one owns exactly this table and its implicit primary-key index.
        // Reject altered constraints and triggers before trusting bounded writes.
        if objects != 2 || schema.as_deref() != Some(CATALOG_SCHEMA) {
            return Err(Error::Invalid("catalog cache database schema".into()));
        }
        tx.commit().map_err(storage)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            ttl: ttl.as_secs(),
        })
    }
    async fn run<T: Send + 'static>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = db
                .lock()
                .map_err(|_| Error::Adapter("catalog cache lock".into()))?;
            operation(&mut db)
        })
        .await
        .map_err(|_| Error::Adapter("catalog cache worker".into()))?
    }
}
fn storage(_: rusqlite::Error) -> Error {
    Error::Adapter("catalog cache storage".into())
}

#[async_trait::async_trait]
impl CatalogCache for SqliteCatalogCache {
    async fn load(&self, key: &CatalogCacheKey, now: u64) -> Result<Option<GitHubCatalog>> {
        let key = key.as_str().to_owned();
        let ttl = self.ttl;
        self.run(move |db| {
            let row: Option<(i64, String)> = db.query_row(
                "SELECT observed_at, payload FROM catalogs WHERE key=?1 AND length(CAST(payload AS BLOB))<=?2",
                params![key, MAX_PAYLOAD as i64], |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional().map_err(storage)?;
            let Some((at, payload)) = row else { return Ok(None); };
            let Ok(at) = u64::try_from(at) else { return Ok(None); };
            if now.checked_sub(at).is_none_or(|age| age > ttl) { return Ok(None); }
            Ok(serde_json::from_str(payload.strip_prefix('\u{feff}').unwrap_or(&payload)).ok())
        }).await
    }
    async fn store(
        &self,
        key: &CatalogCacheKey,
        catalog: &GitHubCatalog,
        observed_at: u64,
    ) -> Result<()> {
        let key = key.as_str().to_owned();
        let payload = serde_json::to_string(catalog)?;
        let at = i64::try_from(observed_at)
            .map_err(|_| Error::Invalid("catalog observation time".into()))?;
        if payload.len() > MAX_PAYLOAD {
            return Err(Error::Invalid("catalog cache payload size".into()));
        }
        self.run(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            tx.execute("INSERT INTO catalogs (key,observed_at,payload) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET observed_at=excluded.observed_at,payload=excluded.payload",
                params![key, at, payload]).map_err(storage)?;
            loop {
                let (rows, bytes): (i64,i64) = tx.query_row("SELECT count(*), coalesce(sum(length(CAST(payload AS BLOB))),0) FROM catalogs", [], |r| Ok((r.get(0)?, r.get(1)?))).map_err(storage)?;
                if rows <= MAX_ROWS && bytes <= MAX_BYTES { break; }
                tx.execute("DELETE FROM catalogs WHERE key IN (SELECT key FROM catalogs ORDER BY observed_at,key LIMIT 1)", []).map_err(storage)?;
            }
            tx.commit().map_err(storage)?;
            Ok(())
        }).await
    }
}

#[cfg(test)]
mod tests;
