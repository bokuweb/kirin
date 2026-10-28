use super::*;
use kirin_skill_http::{CachedClawHubCatalog, ClawHubCatalogCache};

const ID: i64 = 0x4b534333;
const SCHEMA: &str = "CREATE TABLE clawhub_catalogs (key TEXT PRIMARY KEY NOT NULL, observed_at INTEGER NOT NULL, payload BLOB NOT NULL)";
const PAYLOAD_LIMIT: usize = 64 * 1024 * 1024;

/// Optional, bounded discovery metadata shared across processes. A separate
/// database owns at most 64 rows and 64 MiB of serialized complete catalogs.
pub struct SqliteClawHubCache {
    db: Arc<Mutex<Connection>>,
}
impl SqliteClawHubCache {
    pub fn try_new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let name = path
            .file_name()
            .ok_or_else(|| Error::Invalid("ClawHub cache path".into()))?;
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
            tx.execute_batch(SCHEMA).map_err(storage)?;
            tx.pragma_update(None, "application_id", ID)
                .map_err(storage)?;
            tx.pragma_update(None, "user_version", 1).map_err(storage)?;
        } else if id != ID || version != 1 {
            return Err(Error::Invalid(
                "ClawHub cache database identity or version".into(),
            ));
        }
        let (objects, schema): (i64, Option<String>) = tx.query_row(
            "SELECT count(*), max(CASE WHEN type='table' AND name='clawhub_catalogs' THEN sql END) FROM sqlite_master", [], |r| Ok((r.get(0)?,r.get(1)?))).map_err(storage)?;
        if objects != 2 || schema.as_deref() != Some(SCHEMA) {
            return Err(Error::Invalid("ClawHub cache schema".into()));
        }
        tx.commit().map_err(storage)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
        })
    }
    async fn run<T: Send + 'static>(
        &self,
        op: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = db
                .lock()
                .map_err(|_| Error::Adapter("ClawHub cache lock".into()))?;
            op(&mut db)
        })
        .await
        .map_err(|_| Error::Adapter("ClawHub cache worker".into()))?
    }
}
fn storage(_: rusqlite::Error) -> Error {
    Error::Adapter("ClawHub cache storage".into())
}
#[async_trait::async_trait]
impl ClawHubCatalogCache for SqliteClawHubCache {
    async fn load(&self, key: &CatalogCacheKey) -> Result<Option<CachedClawHubCatalog>> {
        let key = key.as_str().to_owned();
        self.run(move |db| {
            let row: Option<(i64,Vec<u8>)> = db.query_row(
                "SELECT observed_at,payload FROM clawhub_catalogs WHERE key=?1 AND typeof(observed_at)='integer' AND typeof(payload)='blob' AND length(payload)<=?2",
                params![key,PAYLOAD_LIMIT as i64], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(storage)?;
            let Some((at,bytes)) = row else { return Ok(None); };
            let Ok(value) = serde_json::from_slice::<CachedClawHubCatalog>(&bytes) else { return Ok(None); };
            // The separately indexed timestamp must describe the same snapshot.
            Ok((u64::try_from(at).ok() == Some(value.observed_at())).then_some(value))
        }).await
    }
    async fn store(&self, key: &CatalogCacheKey, value: &CachedClawHubCatalog) -> Result<()> {
        let key = key.as_str().to_owned();
        let bytes = serde_json::to_vec(value)?;
        if bytes.len() > PAYLOAD_LIMIT {
            return Err(Error::Invalid("ClawHub cache size".into()));
        }
        let at = value.observed_at() as i64;
        self.run(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            tx.execute("INSERT INTO clawhub_catalogs (key,observed_at,payload) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET observed_at=excluded.observed_at,payload=excluded.payload", params![key,at,bytes]).map_err(storage)?;
            loop {
                let (rows,bytes): (i64,i64) = tx.query_row("SELECT count(*),coalesce(sum(length(CAST(payload AS BLOB))),0) FROM clawhub_catalogs", [], |r| Ok((r.get(0)?,r.get(1)?))).map_err(storage)?;
                if rows <= 64 && bytes <= PAYLOAD_LIMIT as i64 { break; }
                tx.execute("DELETE FROM clawhub_catalogs WHERE key IN (SELECT key FROM clawhub_catalogs ORDER BY observed_at,key LIMIT 1)", []).map_err(storage)?;
            }
            tx.commit().map_err(storage)
        }).await
    }
}
