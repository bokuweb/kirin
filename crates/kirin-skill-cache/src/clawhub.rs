use super::*;
use kirin_skill_http::{CachedClawHubCatalog, CachedClawHubSearch, ClawHubCatalogCache};

const ID: i64 = 0x4b534333;
const SCHEMA: &str = "CREATE TABLE clawhub_catalogs (key TEXT PRIMARY KEY NOT NULL, observed_at INTEGER NOT NULL, payload BLOB NOT NULL)";
const SEARCH_SCHEMA: &str = "CREATE TABLE clawhub_searches (key TEXT PRIMARY KEY NOT NULL, observed_at INTEGER NOT NULL, payload BLOB NOT NULL)";
const PAYLOAD_LIMIT: usize = 64 * 1024 * 1024;

/// Optional, bounded discovery metadata shared across processes. A separate
/// database owns at most 64 rows and 64 MiB of serialized discovery metadata.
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
            tx.execute_batch(SEARCH_SCHEMA).map_err(storage)?;
            tx.pragma_update(None, "application_id", ID)
                .map_err(storage)?;
            tx.pragma_update(None, "user_version", 2).map_err(storage)?;
        } else {
            if id != ID || !matches!(version, 1 | 2) {
                return Err(Error::Invalid(
                    "ClawHub cache database identity or version".into(),
                ));
            }
            let (objects, catalog, search): (i64, Option<String>, Option<String>) = tx.query_row(
                "SELECT count(*), max(CASE WHEN type='table' AND name='clawhub_catalogs' THEN sql END), max(CASE WHEN type='table' AND name='clawhub_searches' THEN sql END) FROM sqlite_master",
                [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).map_err(storage)?;
            if catalog.as_deref() != Some(SCHEMA)
                || (version == 1 && (objects != 2 || search.is_some()))
                || (version == 2 && (objects != 4 || search.as_deref() != Some(SEARCH_SCHEMA)))
            {
                return Err(Error::Invalid("ClawHub cache schema".into()));
            }
            if version == 1 {
                // Validate the old schema before changing anything, in the same
                // write transaction as migration and version publication.
                tx.execute_batch(SEARCH_SCHEMA).map_err(storage)?;
                tx.pragma_update(None, "user_version", 2).map_err(storage)?;
            }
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
#[derive(Clone, Copy)]
enum Table {
    Catalog,
    Search,
}
impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Catalog => "clawhub_catalogs",
            Self::Search => "clawhub_searches",
        }
    }
}
// SQLite access and JSON conversion stay on the same blocking worker. A large
// checked snapshot must not monopolize the async executor during restoration.
fn load_row(db: &Connection, table: Table, key: &str) -> Result<Option<(i64, Vec<u8>)>> {
    db.query_row(
        &format!("SELECT observed_at,payload FROM {} WHERE key=?1 AND typeof(observed_at)='integer' AND typeof(payload)='blob' AND length(payload)<=?2", table.name()),
        params![key, PAYLOAD_LIMIT as i64], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(storage)
}
fn store_row(db: &mut Connection, table: Table, key: &str, at: u64, bytes: Vec<u8>) -> Result<()> {
    if bytes.len() > PAYLOAD_LIMIT {
        return Err(Error::Invalid("ClawHub cache size".into()));
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    tx.execute(&format!("INSERT INTO {} (key,observed_at,payload) VALUES (?1,?2,?3) ON CONFLICT(key) DO UPDATE SET observed_at=excluded.observed_at,payload=excluded.payload", table.name()), params![key,at as i64,bytes]).map_err(storage)?;
    loop {
        let (rows,bytes): (i64,i64) = tx.query_row("SELECT count(*),coalesce(sum(length(CAST(payload AS BLOB))),0) FROM (SELECT payload FROM clawhub_catalogs UNION ALL SELECT payload FROM clawhub_searches)", [], |r| Ok((r.get(0)?,r.get(1)?))).map_err(storage)?;
        if rows <= 64 && bytes <= PAYLOAD_LIMIT as i64 {
            break;
        }
        let (kind,key): (i64,String) = tx.query_row("SELECT kind,key FROM (SELECT 0 AS kind,key,observed_at FROM clawhub_catalogs UNION ALL SELECT 1 AS kind,key,observed_at FROM clawhub_searches) ORDER BY observed_at,key,kind LIMIT 1", [], |r| Ok((r.get(0)?,r.get(1)?))).map_err(storage)?;
        let oldest = if kind == 0 {
            Table::Catalog
        } else {
            Table::Search
        };
        tx.execute(
            &format!("DELETE FROM {} WHERE key=?1", oldest.name()),
            [key],
        )
        .map_err(storage)?;
    }
    tx.commit().map_err(storage)
}
#[async_trait::async_trait]
impl ClawHubCatalogCache for SqliteClawHubCache {
    async fn load(&self, key: &CatalogCacheKey) -> Result<Option<CachedClawHubCatalog>> {
        let key = key.as_str().to_owned();
        self.run(move |db| {
            let Some((at, bytes)) = load_row(db, Table::Catalog, &key)? else {
                return Ok(None);
            };
            let Ok(value) = serde_json::from_slice::<CachedClawHubCatalog>(&bytes) else {
                return Ok(None);
            };
            // The indexed timestamp must describe the same checked snapshot.
            Ok((u64::try_from(at).ok() == Some(value.observed_at())).then_some(value))
        })
        .await
    }
    async fn store(&self, key: &CatalogCacheKey, value: &CachedClawHubCatalog) -> Result<()> {
        let key = key.as_str().to_owned();
        let value = value.clone();
        self.run(move |db| {
            store_row(
                db,
                Table::Catalog,
                &key,
                value.observed_at(),
                serde_json::to_vec(&value)?,
            )
        })
        .await
    }
    async fn load_search(&self, key: &CatalogCacheKey) -> Result<Option<CachedClawHubSearch>> {
        let key = key.as_str().to_owned();
        self.run(move |db| {
            let Some((at, bytes)) = load_row(db, Table::Search, &key)? else {
                return Ok(None);
            };
            let Ok(value) = serde_json::from_slice::<CachedClawHubSearch>(&bytes) else {
                return Ok(None);
            };
            Ok((u64::try_from(at).ok() == Some(value.observed_at())).then_some(value))
        })
        .await
    }
    async fn store_search(&self, key: &CatalogCacheKey, value: &CachedClawHubSearch) -> Result<()> {
        let key = key.as_str().to_owned();
        let value = value.clone();
        self.run(move |db| {
            store_row(
                db,
                Table::Search,
                &key,
                value.observed_at(),
                serde_json::to_vec(&value)?,
            )
        })
        .await
    }
}
