//! Optional derived indexes. Authoritative cuts are still validated on every query.
use crate::{MAX_DOCUMENTS, MAX_TEXT_BYTES, sqlite};
use kirin_core::*;
use rusqlite::{Connection, OpenFlags};
use std::{
    cell::Cell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
const APPLICATION_ID: i64 = 0x4b535243;
const VERSION: i64 = 1;
const MAX_SESSIONS: usize = 10_000;
const MAX_FILE_BYTES: u64 = 512_000_000;
pub(super) const DOCUMENT_SCHEMA: &str = "CREATE VIRTUAL TABLE documents USING fts5(text, session_id UNINDEXED, message_index UNINDEXED, tokenize='unicode61');";

/// Explicit opt-in to a derived SQLite cache containing committed search text.
/// The parent directory must exist. Clones serialize queries and retain capacity
/// until their blocking workers exit. Separate handles fail on an active writer.
#[derive(Clone)]
pub struct PreparedSearchCache {
    path: Arc<PathBuf>,
    gate: Arc<Semaphore>,
}
impl PreparedSearchCache {
    pub fn try_new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if path.as_os_str().is_empty() || path.file_name().is_none() {
            return Err(Error::Invalid("search cache path".into()));
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let parent = std::fs::canonicalize(parent)?;
        if !parent.is_dir() {
            return Err(Error::Invalid("search cache parent".into()));
        }
        let path = parent.join(path.file_name().ok_or(Error::Integrity)?);
        check_file(&path)?;
        Ok(Self {
            path: Arc::new(path),
            gate: Arc::new(Semaphore::new(1)),
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub async fn acquire(&self) -> Result<OwnedSemaphorePermit> {
        self.gate
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Cancelled)
    }
    pub(super) fn open(
        &self,
        control: &Arc<dyn Fn() -> Result<()> + Send + Sync>,
    ) -> Result<(Connection, PreparedState)> {
        control()?;
        check_file(&self.path)?;
        // Create with private permissions before SQLite opens it; never truncate.
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&*self.path) {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        let db = Connection::open_with_flags(
            &*self.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(sqlite)?;
        let cancelled = control.clone();
        db.progress_handler(1000, Some(move || cancelled().is_err()))
            .map_err(sqlite)?;
        let id: i64 = db
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(|_| Error::Integrity)?;
        let version: i64 = db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|_| Error::Integrity)?;
        let empty: bool = db
            .query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                r.get(0)
            })
            .map_err(|_| Error::Integrity)?;
        if !(id == APPLICATION_ID && version == VERSION || id == 0 && version == 0 && empty) {
            return Err(Error::Integrity);
        }
        // Enforce the bound during growth too, before any schema or FTS write.
        set_file_limit(&db, MAX_FILE_BYTES)?;
        // Live cuts remain in RAM, including their temporary FTS backing tables.
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; BEGIN IMMEDIATE;")
            .map_err(sqlite)?;
        if empty {
            db.execute_batch(DOCUMENT_SCHEMA).map_err(sqlite)?;
            db.execute_batch("CREATE TABLE prepared_sessions(session_id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL); CREATE TABLE prepared_documents(session_id TEXT NOT NULL, message_index INTEGER NOT NULL, document_rowid INTEGER NOT NULL UNIQUE, PRIMARY KEY(session_id,message_index));").map_err(sqlite)?;
            db.pragma_update(None, "application_id", APPLICATION_ID)
                .map_err(sqlite)?;
            db.pragma_update(None, "user_version", VERSION)
                .map_err(sqlite)?;
        }
        db.execute_batch("CREATE VIRTUAL TABLE temp.live_documents USING fts5(text, session_id UNINDEXED, message_index UNINDEXED, tokenize='unicode61');").map_err(sqlite)?;
        let mut remaining = BTreeMap::new();
        {
            let mut statement = db
                .prepare("SELECT CASE WHEN length(CAST(session_id AS BLOB))<=1024 THEN session_id END,substr(fingerprint,1,65) FROM prepared_sessions LIMIT 10001")
                .map_err(|_| Error::Integrity)?;
            let mut rows = statement.query([]).map_err(sqlite)?;
            while let Some(row) = rows.next().map_err(sqlite)? {
                control()?;
                let id: String = row.get(0).map_err(|_| Error::Integrity)?;
                let hash: String = row.get(1).map_err(|_| Error::Integrity)?;
                if id.is_empty()
                    || id.len() > 1024
                    || hash.len() != 64
                    || !hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    || remaining.len() >= MAX_SESSIONS
                {
                    return Err(Error::Integrity);
                }
                remaining.insert(id, hash);
            }
        }
        let (count, bytes): (i64, i64) = db
            .query_row(
                "SELECT count(*),coalesce(sum(length(CAST(text AS BLOB))),0) FROM documents",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| Error::Integrity)?;
        let orphan: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM documents d LEFT JOIN prepared_sessions s ON d.session_id=s.session_id WHERE s.session_id IS NULL)", [], |r| r.get(0)).map_err(|_| Error::Integrity)?;
        let mapping_bad: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM documents d LEFT JOIN prepared_documents m ON d.rowid=m.document_rowid WHERE m.document_rowid IS NULL OR m.session_id IS NOT d.session_id OR m.message_index IS NOT d.message_index) OR EXISTS(SELECT 1 FROM prepared_documents m LEFT JOIN documents d ON m.document_rowid=d.rowid WHERE d.rowid IS NULL)", [], |r| r.get(0)).map_err(|_| Error::Integrity)?;
        if !(0..=MAX_DOCUMENTS as i64).contains(&count)
            || !(0..=MAX_TEXT_BYTES as i64).contains(&bytes)
            || orphan
            || mapping_bad
        {
            return Err(Error::Integrity);
        }
        db.execute_batch("INSERT INTO documents(documents,rank) VALUES('integrity-check',1);")
            .map_err(|_| Error::Integrity)?;
        control()?;
        Ok((
            db,
            PreparedState {
                remaining,
                stats: Cell::new(PreparedIndexStats::default()),
                finished: Cell::new(false),
            },
        ))
    }
}
fn set_file_limit(db: &Connection, bytes: u64) -> Result<()> {
    let page_size: i64 = db
        .pragma_query_value(None, "page_size", |r| r.get(0))
        .map_err(|_| Error::Integrity)?;
    if page_size <= 0 {
        return Err(Error::Integrity);
    }
    let pages = i64::try_from(bytes / page_size as u64).map_err(|_| Error::Integrity)?;
    if pages == 0 {
        return Err(Error::Integrity);
    }
    db.pragma_update(None, "max_page_count", pages)
        .map_err(sqlite)?;
    let actual: i64 = db
        .pragma_query_value(None, "max_page_count", |r| r.get(0))
        .map_err(|_| Error::Integrity)?;
    if actual > pages {
        return Err(Error::Integrity);
    }
    Ok(())
}
fn check_file(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.len() <= MAX_FILE_BYTES => Ok(()),
        Ok(_) => Err(Error::Invalid("search cache file".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
/// Counts committed-source work in one prepared reconciliation. Live rows are
/// temporary and excluded. Removals are published only after a successful visit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreparedIndexStats {
    pub(super) inserted: usize,
    pub(super) replaced: usize,
    pub(super) reused: usize,
    pub(super) removed: usize,
}
impl PreparedIndexStats {
    pub fn inserted(&self) -> usize {
        self.inserted
    }
    pub fn replaced(&self) -> usize {
        self.replaced
    }
    pub fn reused(&self) -> usize {
        self.reused
    }
    pub fn removed(&self) -> usize {
        self.removed
    }
}
pub(super) struct PreparedState {
    pub remaining: BTreeMap<String, String>,
    pub stats: Cell<PreparedIndexStats>,
    pub finished: Cell<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SearchIndex;

    #[test]
    fn file_growth_limit_rolls_back_without_damaging_committed_documents() {
        let root = tempfile::tempdir().unwrap();
        let cache = PreparedSearchCache::try_new(root.path().join("index.sqlite")).unwrap();
        let cp = Checkpoint::try_new(CheckpointData {
            revision: 1,
            session_scope: Some(
                Scope::try_new(ScopeData {
                    principal: "p".into(),
                    tenant: "t".into(),
                    session: "a".into(),
                })
                .unwrap(),
            ),
            messages: vec![
                Message::try_new(MessageData::User { text: "red".into() }).expect("valid message"),
            ],
            ..Default::default()
        })
        .unwrap();
        let mut data = SessionRecord::try_live(&cp, true).unwrap().into_data();
        data.live = false;
        let record = SessionRecord::try_new(data).unwrap();
        {
            let mut index = SearchIndex::try_prepared(&cache, Arc::new(|| Ok(()))).unwrap();
            index.insert(&cp, record.clone(), None).unwrap();
            index.visit_matches("red", 80, |_| {}).unwrap();
        }
        {
            let control: Arc<dyn Fn() -> Result<()> + Send + Sync> = Arc::new(|| Ok(()));
            let (db, _) = cache.open(&control).unwrap();
            let pages: i64 = db
                .pragma_query_value(None, "page_count", |r| r.get(0))
                .unwrap();
            let page_size: i64 = db
                .pragma_query_value(None, "page_size", |r| r.get(0))
                .unwrap();
            let configured: i64 = db
                .pragma_query_value(None, "max_page_count", |r| r.get(0))
                .unwrap();
            assert!(configured > 0 && configured as u64 * page_size as u64 <= MAX_FILE_BYTES);
            set_file_limit(&db, (pages * page_size) as u64).unwrap();
            let error = db
                .execute(
                    "INSERT INTO documents(text,session_id,message_index) VALUES (?,'b',0)",
                    ["blue ".repeat(200_000)],
                )
                .unwrap_err();
            assert!(
                matches!(error, rusqlite::Error::SqliteFailure(e, _) if e.code == rusqlite::ErrorCode::DiskFull)
            );
        }
        let mut index = SearchIndex::try_prepared(&cache, Arc::new(|| Ok(()))).unwrap();
        index.insert(&cp, record, None).unwrap();
        let mut ids = Vec::new();
        index
            .visit_matches("red", 80, |h| ids.push(h.session.scope.session.clone()))
            .unwrap();
        assert_eq!(ids, ["a"]);
        assert_eq!(index.prepared_stats().unwrap().reused(), 1);
    }
}
