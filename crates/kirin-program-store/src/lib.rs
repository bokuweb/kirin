//! Private, append-only SQLite dispatch journals. An open run is incomplete;
//! loading or reopening a writer never replays tool effects.
use kirin_core::{Error, Result, digest};
use kirin_program::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

const APPLICATION: i64 = 0x4b504a31;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const RUNS: &str = "CREATE TABLE program_runs(id INTEGER PRIMARY KEY NOT NULL, context TEXT NOT NULL, digest TEXT NOT NULL, status TEXT, dispatches INTEGER, CHECK((status IS NULL AND dispatches IS NULL) OR (status IS NOT NULL AND dispatches IS NOT NULL AND status IN ('completed','failed','cancelled','timed_out') AND dispatches BETWEEN 0 AND 4096)))";
const RECORDS: &str = "CREATE TABLE program_dispatches(run_id INTEGER NOT NULL REFERENCES program_runs(id), sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 4096), call_id TEXT NOT NULL, payload TEXT NOT NULL, digest TEXT NOT NULL, PRIMARY KEY(run_id,sequence), UNIQUE(run_id,call_id))";

const STARTS: &str = "CREATE TABLE program_starts(run_id INTEGER NOT NULL REFERENCES program_runs(id), sequence INTEGER NOT NULL CHECK(sequence BETWEEN 1 AND 4096), call_id TEXT NOT NULL, payload TEXT NOT NULL, digest TEXT NOT NULL, PRIMARY KEY(run_id,sequence), UNIQUE(run_id,call_id))";

/// Immutable, checked snapshot. Terminal runs have exactly a dense 1..=N log;
/// open runs may contain gaps because child calls can settle out of order.
/// ```compile_fail
/// use kirin_program_store::StoredProgramRun;
/// let run = StoredProgramRun { };
/// ```
pub struct StoredProgramRun {
    id: u64,
    context: ProgramJournalContext,
    status: Option<ProgramJournalStatus>,
    records: Vec<ProgramDispatchRecord>,
    starts: Vec<ProgramDispatchStart>,
}
impl StoredProgramRun {
    pub fn try_new(
        id: u64,
        context: ProgramJournalContext,
        status: Option<ProgramJournalStatus>,
        records: Vec<ProgramDispatchRecord>,
    ) -> Result<Self> {
        Self::try_new_with_starts(id, context, status, records, vec![])
    }
    pub fn try_new_with_starts(
        id: u64,
        context: ProgramJournalContext,
        status: Option<ProgramJournalStatus>,
        records: Vec<ProgramDispatchRecord>,
        starts: Vec<ProgramDispatchStart>,
    ) -> Result<Self> {
        checked_id(id)?;
        if records.len() > 4096 || starts.len() > 4096 {
            return Err(Error::Invalid("stored program run".into()));
        }
        let mut calls = std::collections::BTreeSet::new();
        let mut previous = 0;
        let mut bytes = serde_json::to_vec(&context)?.len();
        for record in &records {
            let data = record.data();
            if data.sequence <= previous
                || !calls.insert(&data.call.id)
                || (status.is_some() && data.sequence != previous + 1)
            {
                return Err(Error::Invalid("stored program history".into()));
            }
            bytes += serde_json::to_vec(record)?.len();
            if bytes > MAX_BYTES {
                return Err(Error::Invalid("stored program size".into()));
            }
            previous = data.sequence;
        }
        let mut start_calls = std::collections::BTreeSet::new();
        for (i, start) in starts.iter().enumerate() {
            let data = start.data();
            if data.sequence != i + 1
                || !start_calls.insert(&data.call.id)
                || (status.is_some() && data.sequence > records.len())
                || records.iter().any(|r| {
                    (r.data().sequence == data.sequence || r.data().call.id == data.call.id)
                        && (r.data().sequence != data.sequence || r.data().call != data.call)
                })
            {
                return Err(Error::Invalid("stored program starts".into()));
            }
            bytes += serde_json::to_vec(start)?.len();
            if bytes > MAX_BYTES {
                return Err(Error::Invalid("stored program size".into()));
            }
        }
        Ok(Self {
            id,
            context,
            status,
            records,
            starts,
        })
    }
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn context(&self) -> &ProgramJournalContext {
        &self.context
    }
    pub fn status(&self) -> Option<ProgramJournalStatus> {
        self.status
    }
    pub fn records(&self) -> &[ProgramDispatchRecord] {
        &self.records
    }
    pub fn starts(&self) -> &[ProgramDispatchStart] {
        &self.starts
    }
}
fn checked_id(id: u64) -> Result<i64> {
    if id == 0 || id > i64::MAX as u64 {
        return Err(Error::Invalid("program journal run id".into()));
    }
    Ok(id as i64)
}
fn storage(_: rusqlite::Error) -> Error {
    Error::Adapter("program journal storage".into())
}
fn status_text(status: ProgramJournalStatus) -> &'static str {
    match status {
        ProgramJournalStatus::Completed => "completed",
        ProgramJournalStatus::Failed => "failed",
        ProgramJournalStatus::Cancelled => "cancelled",
        ProgramJournalStatus::TimedOut => "timed_out",
    }
}
fn parse_status(value: &str) -> Result<ProgramJournalStatus> {
    match value {
        "completed" => Ok(ProgramJournalStatus::Completed),
        "failed" => Ok(ProgramJournalStatus::Failed),
        "cancelled" => Ok(ProgramJournalStatus::Cancelled),
        "timed_out" => Ok(ProgramJournalStatus::TimedOut),
        _ => Err(Error::Integrity),
    }
}
/// Host-trusted raw tool results and private failure causes are stored here.
/// New Unix files are mode 0600; existing permissive files and symlinks are
/// rejected. The containing directory and retention policy belong to the host.
/// SQLite commits use FULL synchronization. Starts commit before preparation;
/// a crash can still leave an open run or an effect without its settlement.
#[derive(Clone)]
pub struct SqliteProgramJournal {
    db: Arc<Mutex<Connection>>,
}
impl SqliteProgramJournal {
    pub fn try_new(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if !path.is_absolute() {
            return Err(Error::Invalid("program journal absolute path".into()));
        }
        let name = path
            .file_name()
            .ok_or_else(|| Error::Invalid("program journal file".into()))?;
        // Resolve parent aliases (including macOS /var) without following a
        // symlink at the database filename. SQLite NOFOLLOW checks ancestors too.
        let parent = path
            .parent()
            .ok_or_else(|| Error::Invalid("program journal parent".into()))?
            .canonicalize()
            .map_err(|_| Error::Adapter("program journal directory".into()))?;
        let resolved = parent.join(name);
        let path = resolved.as_path();
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(path) {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(Error::Adapter("program journal file".into())),
        }
        let meta = std::fs::symlink_metadata(path)
            .map_err(|_| Error::Adapter("program journal file".into()))?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(Error::Invalid("program journal file".into()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o77 != 0 {
                return Err(Error::Invalid("program journal permissions".into()));
            }
        }
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(storage)?;
        db.busy_timeout(Duration::from_secs(2)).map_err(storage)?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA synchronous=FULL;",
        )
        .map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let app: i64 = tx
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .map_err(storage)?;
        let version: i64 = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(storage)?;
        let count: i64 = tx
            .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))
            .map_err(storage)?;
        if app == 0 && version == 0 && count == 0 {
            tx.execute_batch(RUNS).map_err(storage)?;
            tx.execute_batch(RECORDS).map_err(storage)?;
            tx.pragma_update(None, "application_id", APPLICATION)
                .map_err(storage)?;
            tx.execute_batch(STARTS).map_err(storage)?;
            tx.pragma_update(None, "user_version", 2).map_err(storage)?;
        } else {
            if app != APPLICATION || !matches!((version, count), (1, 4) | (2, 7)) {
                return Err(Error::Integrity);
            }
            let mut tables = vec![("program_runs", RUNS), ("program_dispatches", RECORDS)];
            if version == 2 {
                tables.push(("program_starts", STARTS));
            }
            for (name, expected) in tables {
                let sql: String = tx
                    .query_row(
                        "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
                        [name],
                        |r| r.get(0),
                    )
                    .map_err(|_| Error::Integrity)?;
                if sql != expected {
                    return Err(Error::Integrity);
                }
            }
            if version == 1 {
                tx.execute_batch(STARTS).map_err(storage)?;
                tx.pragma_update(None, "user_version", 2).map_err(storage)?;
            }
        }
        tx.commit().map_err(storage)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
        })
    }
    async fn with_db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            let mut db = db.lock().map_err(|_| Error::Integrity)?;
            f(&mut db)
        })
        .await
        .map_err(|_| Error::Adapter("program journal worker".into()))?
    }
    /// Paginated run identities, including incomplete runs. Limit is 1..=100.
    pub async fn run_ids(&self, after: u64, limit: usize) -> Result<Vec<u64>> {
        if after > i64::MAX as u64 || !(1..=100).contains(&limit) {
            return Err(Error::Invalid("program journal page".into()));
        }
        self.with_db(move |db| {
            let mut stmt = db
                .prepare("SELECT id FROM program_runs WHERE id>?1 ORDER BY id LIMIT ?2")
                .map_err(storage)?;
            let rows = stmt
                .query_map(params![after as i64, limit as i64], |r| r.get::<_, i64>(0))
                .map_err(storage)?;
            rows.map(|r| {
                let id = r.map_err(storage)?;
                if id <= 0 {
                    Err(Error::Integrity)
                } else {
                    Ok(id as u64)
                }
            })
            .collect()
        })
        .await
    }
    pub async fn load(&self, id: u64) -> Result<Option<StoredProgramRun>> {
        let id = checked_id(id)?;
        self.with_db(move |db| {
            let tx = db.transaction().map_err(storage)?;
            let run = load_run(&tx, id)?;
            tx.commit().map_err(storage)?;
            Ok(run)
        })
        .await
    }
    /// Recover a journal writer for explicit record retries, including exact
    /// replays on a closed run. This handle cannot execute native tools.
    pub async fn try_run_writer(&self, id: u64) -> Result<Arc<dyn ProgramRunJournal>> {
        if self.load(id).await?.is_none() {
            return Err(Error::Invalid("unknown program journal run".into()));
        }
        Ok(Arc::new(SqliteRun {
            store: self.clone(),
            id: checked_id(id)?,
        }))
    }
}
fn load_run(db: &Connection, id: i64) -> Result<Option<StoredProgramRun>> {
    // Check lengths in SQL before decoding potentially corrupted large blobs.
    let header = db.query_row("SELECT context,digest,status,dispatches FROM program_runs WHERE id=?1 AND length(CAST(context AS BLOB))<=16777216 AND length(CAST(digest AS BLOB))=64 AND (status IS NULL OR length(CAST(status AS BLOB))<=9)",[id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<i64>>(3)?))).optional().map_err(|_|Error::Integrity)?;
    let Some((context, hash, status, count)) = header else {
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM program_runs WHERE id=?1)",
                [id],
                |r| r.get(0),
            )
            .map_err(storage)?;
        return if exists {
            Err(Error::Integrity)
        } else {
            Ok(None)
        };
    };
    if digest(&context) != hash || status.is_some() != count.is_some() {
        return Err(Error::Integrity);
    }
    let mut bytes = context.len();
    let context: ProgramJournalContext =
        serde_json::from_str(&context).map_err(|_| Error::Integrity)?;
    let status = status.as_deref().map(parse_status).transpose()?;
    let mut stmt=db.prepare("SELECT sequence,call_id,payload,digest,length(CAST(payload AS BLOB)),length(CAST(call_id AS BLOB)),length(CAST(digest AS BLOB)) FROM program_dispatches WHERE run_id=?1 ORDER BY sequence").map_err(storage)?;
    let mut rows = stmt.query([id]).map_err(storage)?;
    let mut records = vec![];
    while let Some(row) = rows.next().map_err(|_| Error::Integrity)? {
        let length = usize::try_from(row.get::<_, i64>(4).map_err(|_| Error::Integrity)?)
            .map_err(|_| Error::Integrity)?;
        bytes = bytes.checked_add(length).ok_or(Error::Integrity)?;
        if length > 16 * 1024 * 1024 || bytes > MAX_BYTES || records.len() >= 4096 {
            return Err(Error::Integrity);
        }
        let call_bytes: i64 = row.get(5).map_err(|_| Error::Integrity)?;
        let hash_bytes: i64 = row.get(6).map_err(|_| Error::Integrity)?;
        if !(1..=256).contains(&call_bytes) || hash_bytes != 64 {
            return Err(Error::Integrity);
        }
        let sequence = usize::try_from(row.get::<_, i64>(0).map_err(|_| Error::Integrity)?)
            .map_err(|_| Error::Integrity)?;
        let call: String = row.get(1).map_err(|_| Error::Integrity)?;
        let payload: String = row.get(2).map_err(|_| Error::Integrity)?;
        let hash: String = row.get(3).map_err(|_| Error::Integrity)?;
        if digest(&payload) != hash {
            return Err(Error::Integrity);
        }
        let record: ProgramDispatchRecord =
            serde_json::from_str(&payload).map_err(|_| Error::Integrity)?;
        if record.data().sequence != sequence || record.data().call.id != call {
            return Err(Error::Integrity);
        }
        records.push(record);
    }
    if count.is_some_and(|c| c != records.len() as i64) {
        return Err(Error::Integrity);
    }
    let mut stmt = db.prepare("SELECT sequence,call_id,payload,digest,length(CAST(payload AS BLOB)),length(CAST(call_id AS BLOB)),length(CAST(digest AS BLOB)) FROM program_starts WHERE run_id=?1 ORDER BY sequence").map_err(storage)?;
    let mut rows = stmt.query([id]).map_err(storage)?;
    let mut starts = vec![];
    while let Some(row) = rows.next().map_err(|_| Error::Integrity)? {
        let length = usize::try_from(row.get::<_, i64>(4).map_err(|_| Error::Integrity)?)
            .map_err(|_| Error::Integrity)?;
        bytes = bytes.checked_add(length).ok_or(Error::Integrity)?;
        if length > 16 * 1024 * 1024 || bytes > MAX_BYTES || starts.len() >= 4096 {
            return Err(Error::Integrity);
        }
        let call_bytes: i64 = row.get(5).map_err(|_| Error::Integrity)?;
        let hash_bytes: i64 = row.get(6).map_err(|_| Error::Integrity)?;
        if !(1..=256).contains(&call_bytes) || hash_bytes != 64 {
            return Err(Error::Integrity);
        }
        let sequence = usize::try_from(row.get::<_, i64>(0).map_err(|_| Error::Integrity)?)
            .map_err(|_| Error::Integrity)?;
        let call: String = row.get(1).map_err(|_| Error::Integrity)?;
        let payload: String = row.get(2).map_err(|_| Error::Integrity)?;
        let hash: String = row.get(3).map_err(|_| Error::Integrity)?;
        if digest(&payload) != hash {
            return Err(Error::Integrity);
        }
        let start: ProgramDispatchStart =
            serde_json::from_str(&payload).map_err(|_| Error::Integrity)?;
        if start.data().sequence != sequence || start.data().call.id != call {
            return Err(Error::Integrity);
        }
        starts.push(start);
    }
    StoredProgramRun::try_new_with_starts(id as u64, context, status, records, starts)
        .map(Some)
        .map_err(|_| Error::Integrity)
}
#[async_trait::async_trait]
impl ProgramDispatchJournal for SqliteProgramJournal {
    async fn open(&self, context: &ProgramJournalContext) -> Result<Arc<dyn ProgramRunJournal>> {
        let payload = serde_json::to_string(context)?;
        let id = self
            .with_db(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(storage)?;
                tx.execute(
                    "INSERT INTO program_runs(context,digest) VALUES(?1,?2)",
                    params![payload, digest(&payload)],
                )
                .map_err(storage)?;
                let id = tx.last_insert_rowid();
                if id <= 0 {
                    return Err(Error::Integrity);
                }
                tx.commit().map_err(storage)?;
                Ok(id)
            })
            .await?;
        Ok(Arc::new(SqliteRun {
            store: self.clone(),
            id,
        }))
    }
}
struct SqliteRun {
    store: SqliteProgramJournal,
    id: i64,
}
#[async_trait::async_trait]
impl ProgramRunJournal for SqliteRun {
    async fn start(&self, start: &ProgramDispatchStart) -> Result<()> {
        let start = start.clone();
        let payload = serde_json::to_string(&start)?;
        let id = self.id;
        self.store.with_db(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let run = load_run(&tx,id)?.ok_or(Error::Integrity)?;
            if let Some(old) = run.starts().iter().find(|s| s.data().sequence == start.data().sequence) {
                return if serde_json::to_string(old)? == payload { Ok(()) } else { Err(Error::Conflict) };
            }
            let data = start.data();
            if run.status().is_some() || data.sequence != run.starts().len()+1
                || run.starts().iter().any(|s| s.data().call.id == data.call.id)
                || run.records().iter().any(|r| (r.data().sequence == data.sequence || r.data().call.id == data.call.id) && (r.data().sequence != data.sequence || r.data().call != data.call)) {
                return Err(Error::Conflict);
            }
            let mut starts = run.starts;
            starts.push(start.clone());
            StoredProgramRun::try_new_with_starts(id as u64,run.context,None,run.records,starts)?;
            tx.execute("INSERT INTO program_starts(run_id,sequence,call_id,payload,digest) VALUES(?1,?2,?3,?4,?5)",params![id,data.sequence as i64,data.call.id,payload,digest(&payload)]).map_err(storage)?;
            tx.commit().map_err(storage)
        }).await
    }
    async fn append(&self, record: &ProgramDispatchRecord) -> Result<()> {
        let record = record.clone();
        let payload = serde_json::to_string(&record)?;
        let id = self.id;
        self.store.with_db(move |db| {
            let tx=db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let run=load_run(&tx,id)?.ok_or(Error::Integrity)?;
            if let Some(old)=run.records().iter().find(|r|r.data().sequence==record.data().sequence) {
                return if serde_json::to_string(old)?==payload {Ok(())} else {Err(Error::Conflict)};
            }
            if run.status().is_some() || run.records().iter().any(|r|r.data().call.id==record.data().call.id) {return Err(Error::Conflict);}
            let data = record.data();
            if run.starts().iter().any(|s| (s.data().sequence == data.sequence || s.data().call.id == data.call.id) && (s.data().sequence != data.sequence || s.data().call != data.call)) { return Err(Error::Conflict); }
            let mut records=run.records;
            records.push(record.clone());
            records.sort_by_key(|r|r.data().sequence);
            StoredProgramRun::try_new_with_starts(id as u64,run.context,None,records,run.starts)?;
            tx.execute("INSERT INTO program_dispatches(run_id,sequence,call_id,payload,digest) VALUES(?1,?2,?3,?4,?5)",params![id,record.data().sequence as i64,record.data().call.id,payload,digest(&payload)]).map_err(storage)?;
            tx.commit().map_err(storage)
        }).await
    }
    async fn finish(&self, status: ProgramJournalStatus, dispatches: usize) -> Result<()> {
        if dispatches > 4096 {
            return Err(Error::Invalid("program journal dispatch count".into()));
        }
        let id = self.id;
        self.store
            .with_db(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(storage)?;
                let run = load_run(&tx, id)?.ok_or(Error::Integrity)?;
                if run.starts().len() > dispatches
                    || run.records().len() != dispatches
                    || run
                        .records()
                        .iter()
                        .enumerate()
                        .any(|(i, r)| r.data().sequence != i + 1)
                    || run.status().is_some_and(|s| s != status)
                {
                    return Err(Error::Conflict);
                }
                tx.execute(
                    "UPDATE program_runs SET status=?1,dispatches=?2 WHERE id=?3",
                    params![status_text(status), dispatches as i64, id],
                )
                .map_err(storage)?;
                tx.commit().map_err(storage)
            })
            .await
    }
}
