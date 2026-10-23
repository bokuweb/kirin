//! Immutable local snapshots with process-safe compare-and-swap commits.
mod catalog;
mod history;
mod reader;
mod search;
use async_trait::async_trait;
use fs2::FileExt;
use kirin_core::*;
pub use reader::FileStoreReader;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub struct MemoryStore {
    snapshots: Mutex<BTreeMap<String, Vec<Checkpoint>>>,
    leases: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
}
struct MemoryLease {
    _guard: tokio::sync::OwnedMutexGuard<()>,
}
impl SessionLease for MemoryLease {}
struct FileLease {
    _file: File,
}
impl SessionLease for FileLease {}
#[async_trait]
impl CheckpointStore for MemoryStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        let mutex = self
            .leases
            .lock()
            .map_err(|_| Error::Integrity)?
            .entry(key.into())
            .or_default()
            .clone();
        let guard = mutex.try_lock_owned().map_err(|_| Error::Conflict)?;
        Ok(Box::new(MemoryLease { _guard: guard }))
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        Ok(self
            .snapshots
            .lock()
            .map_err(|_| Error::Integrity)?
            .get(key)
            .and_then(|v| v.last())
            .cloned())
    }
    async fn save(&self, key: &str, expected: u64, cp: &Checkpoint) -> Result<u64> {
        cp.validate()?;
        let mut lock = self.snapshots.lock().map_err(|_| Error::Integrity)?;
        let history = lock.entry(key.into()).or_default();
        if history.len() as u64 != expected {
            return Err(Error::Conflict);
        }
        check_scope(key, cp, history.last())?;
        let mut data = cp.to_data();
        data.revision = expected.checked_add(1).ok_or(Error::Integrity)?;
        let cp = Checkpoint::try_new(data)?;
        let rev = cp.revision;
        history.push(cp);
        Ok(rev)
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        let index = usize::try_from(revision.checked_sub(1).ok_or(Error::Integrity)?)
            .map_err(|_| Error::Integrity)?;
        self.snapshots
            .lock()
            .map_err(|_| Error::Integrity)?
            .get(key)
            .and_then(|v| v.get(index))
            .cloned()
            .ok_or(Error::Integrity)
    }
}
#[derive(Clone)]
pub struct FileStore {
    root: PathBuf,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    revision: u64,
    digest: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    scope: String,
    digest: String,
    payload: String,
}
fn decode_revision(
    bytes: &[u8],
    key: &str,
    revision: u64,
    expected_digest: Option<&str>,
) -> Result<Checkpoint> {
    let cp = decode_revision_at(bytes, &digest(key), revision, expected_digest)?;
    check_scope(key, &cp, None)?;
    Ok(cp)
}
fn decode_revision_at(
    bytes: &[u8],
    directory_name: &str,
    revision: u64,
    expected_digest: Option<&str>,
) -> Result<Checkpoint> {
    if revision == 0 || expected_digest.is_some_and(|d| digest(bytes) != d) {
        return Err(Error::Integrity);
    }
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| Error::Integrity)?;
    if envelope.scope != directory_name || digest(&envelope.payload) != envelope.digest {
        return Err(Error::Integrity);
    }
    let cp: Checkpoint = serde_json::from_str(&envelope.payload).map_err(|_| Error::Integrity)?;
    if cp.revision != revision || cp.validate().is_err() {
        return Err(Error::Integrity);
    }
    if let Some(scope) = &cp.session_scope
        && digest(scope.key()?) != directory_name
    {
        return Err(Error::Integrity);
    }
    Ok(cp)
}
fn check_scope(key: &str, cp: &Checkpoint, previous: Option<&Checkpoint>) -> Result<()> {
    if previous.is_some_and(|saved| saved.created_at_ms != cp.created_at_ms) {
        return Err(Error::Integrity);
    }
    if cp
        .session_scope
        .as_ref()
        .is_some_and(|s| !s.key().is_ok_and(|k| k == key))
        || previous
            .and_then(|cp| cp.session_scope.as_ref())
            .is_some_and(|s| cp.session_scope.as_ref() != Some(s))
    {
        return Err(Error::Integrity);
    }
    Ok(())
}
impl FileStore {
    pub fn try_new(root: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.as_ref(), fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            root: fs::canonicalize(root)?,
        })
    }
    fn directory(&self, key: &str) -> PathBuf {
        self.root.join(digest(key))
    }
    pub fn revision_path(&self, key: &str, revision: u64) -> PathBuf {
        self.directory(key).join(format!("{revision:020}.json"))
    }
    fn lock(&self, key: &str) -> Result<File> {
        let dir = self.directory(key);
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join(".lock"))?;
        file.lock_exclusive()?;
        Ok(file)
    }
    fn head(&self, key: &str) -> Result<Option<Head>> {
        match fs::read(self.directory(key).join("head.json")) {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).map_err(|_| Error::Integrity)?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn read_revision(
        &self,
        key: &str,
        revision: u64,
        expected_digest: Option<&str>,
    ) -> Result<Checkpoint> {
        if revision == 0 {
            return Err(Error::Integrity);
        }
        let bytes = fs::read(self.revision_path(key, revision))?;
        decode_revision(&bytes, key, revision, expected_digest)
    }
    fn atomic_write(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        let parent = path.parent().ok_or(Error::Integrity)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| Error::Io(e.error))?;
        File::open(parent)?.sync_all()?;
        Ok(())
    }
}
#[async_trait]
impl CheckpointStore for FileStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        let _lock = self.lock(key)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.directory(key).join(".run.lock"))?;
        FileExt::try_lock_exclusive(&file).map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                Error::Conflict
            } else {
                Error::Io(e)
            }
        })?;
        Ok(Box::new(FileLease { _file: file }))
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        let _lock = self.lock(key)?;
        self.head(key)?
            .map(|h| self.read_revision(key, h.revision, Some(&h.digest)))
            .transpose()
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        checkpoint.validate()?;
        let _lock = self.lock(key)?;
        let head = self.head(key)?;
        if head.as_ref().map_or(0, |h| h.revision) != expected {
            return Err(Error::Conflict);
        }
        let previous = head
            .map(|h| self.read_revision(key, h.revision, Some(&h.digest)))
            .transpose()?;
        check_scope(key, checkpoint, previous.as_ref())?;
        let revision = expected.checked_add(1).ok_or(Error::Integrity)?;
        let mut data = checkpoint.to_data();
        data.revision = revision;
        let cp = Checkpoint::try_new(data)?;
        let payload = serde_json::to_string(&cp)?;
        let envelope = Envelope {
            scope: digest(key),
            digest: digest(&payload),
            payload,
        };
        let bytes = serde_json::to_vec(&envelope)?;
        // An interrupted pre-head write can leave an uncommitted revision. It is safe
        // to replace while holding the lock: no head or replay exposes that revision.
        self.atomic_write(&self.revision_path(key, revision), &bytes)?;
        self.atomic_write(
            &self.directory(key).join("head.json"),
            &serde_json::to_vec(&Head {
                revision,
                digest: digest(&bytes),
            })?,
        )?;
        Ok(revision)
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        let _lock = self.lock(key)?;
        let head = self.head(key)?.ok_or(Error::Integrity)?;
        if revision > head.revision {
            return Err(Error::Integrity);
        }
        self.read_revision(
            key,
            revision,
            if revision == head.revision {
                Some(&head.digest)
            } else {
                None
            },
        )
    }
}
