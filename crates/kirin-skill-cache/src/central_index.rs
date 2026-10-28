use super::*;
use kirin_skill_index::{CachedIndex, IndexCache, IndexCatalog, MAX_INDEX_BYTES};

const INDEX_APPLICATION_ID: i64 = 0x4b534932;
const INDEX_SCHEMA: &str = "CREATE TABLE central_index (slot INTEGER PRIMARY KEY CHECK(slot=1), observed_at INTEGER NOT NULL, payload BLOB NOT NULL)";

fn index_storage(_: rusqlite::Error) -> Error {
    Error::Adapter("central index cache storage".into())
}

/// A separate, single-slot database for checked central-index metadata, at most 64 MB.
/// One SQLite transaction commits timestamp and catalog together; TTL belongs to the loader.
pub struct SqliteIndexCache {
    db: Arc<Mutex<Connection>>,
}
impl SqliteIndexCache {
    pub fn try_new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let name = path
            .file_name()
            .ok_or_else(|| Error::Invalid("central index cache path".into()))?;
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
        .map_err(index_storage)?;
        db.busy_timeout(Duration::from_secs(2))
            .map_err(index_storage)?;
        db.pragma_update(None, "trusted_schema", false)
            .map_err(index_storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(index_storage)?;
        let id: i64 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(index_storage)?;
        let version: i64 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(index_storage)?;
        let objects: i64 = tx
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(index_storage)?;
        if id == 0 && version == 0 && objects == 0 {
            tx.execute_batch(INDEX_SCHEMA).map_err(index_storage)?;
            tx.pragma_update(None, "application_id", INDEX_APPLICATION_ID)
                .map_err(index_storage)?;
            tx.pragma_update(None, "user_version", 1)
                .map_err(index_storage)?;
        } else if id != INDEX_APPLICATION_ID || version != 1 {
            return Err(Error::Invalid(
                "central index cache database identity or version".into(),
            ));
        }
        let (objects, schema): (i64, Option<String>) = tx.query_row(
            "SELECT count(*), max(CASE WHEN type='table' AND name='central_index' THEN sql END) FROM sqlite_master",
            [], |r| Ok((r.get(0)?,r.get(1)?)),
        ).map_err(index_storage)?;
        if objects != 1 || schema.as_deref() != Some(INDEX_SCHEMA) {
            return Err(Error::Invalid("central index cache schema".into()));
        }
        tx.commit().map_err(index_storage)?;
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
                .map_err(|_| Error::Adapter("central index cache lock".into()))?;
            op(&mut db)
        })
        .await
        .map_err(|_| Error::Adapter("central index cache worker".into()))?
    }
}
#[async_trait::async_trait]
impl IndexCache for SqliteIndexCache {
    async fn load(&self) -> Result<Option<CachedIndex>> {
        self.run(|db| {
            let row: Option<(i64, Vec<u8>)> = db.query_row(
                "SELECT observed_at,payload FROM central_index WHERE slot=1 AND typeof(observed_at)='integer' AND typeof(payload)='blob' AND length(payload)<=?1",
                [MAX_INDEX_BYTES as i64], |r| Ok((r.get(0)?,r.get(1)?)),
            ).optional().map_err(index_storage)?;
            let Some((observed, bytes)) = row else { return Ok(None); };
            let Ok(observed) = u64::try_from(observed) else { return Ok(None); };
            let Ok(catalog) = serde_json::from_slice::<IndexCatalog>(&bytes) else { return Ok(None); };
            Ok(Some(CachedIndex::try_new(observed, Arc::new(catalog))?))
        }).await
    }
    async fn store(&self, value: &CachedIndex) -> Result<()> {
        let value = value.clone();
        self.run(move |db| {
            let bytes = serde_json::to_vec(value.catalog().as_ref())?;
            if bytes.len() > MAX_INDEX_BYTES { return Err(Error::Invalid("central index cache size".into())); }
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(index_storage)?;
            tx.execute("INSERT INTO central_index (slot,observed_at,payload) VALUES (1,?1,?2) ON CONFLICT(slot) DO UPDATE SET observed_at=excluded.observed_at,payload=excluded.payload",
                params![value.observed_at() as i64,bytes]).map_err(index_storage)?;
            tx.commit().map_err(index_storage)
        }).await
    }
}
