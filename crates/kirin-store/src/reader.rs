//! Immutable revision files and atomic head publication permit detached reads
//! without taking a writer lock or mutating persisted state. Each read fixes its
//! cut from one head, even if a writer publishes a successor while it is reading.
use super::{Head, decode_revision};
use async_trait::async_trait;
use kirin_core::*;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const DEFAULT_LIMIT: u64 = 64_000_000;
const MAX_LIMIT: u64 = 1_000_000_000;
const HEAD_LIMIT: u64 = 4096;
const QUERY_WORKERS: usize = 4;

/// Shared only with one query worker; dropping its caller cancels the worker.
#[derive(Clone)]
pub(super) struct ReadControl(Arc<AtomicBool>);
impl ReadControl {
    pub(super) fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub(super) fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}
struct CancelRead(ReadControl);
impl Drop for CancelRead {
    fn drop(&mut self) {
        self.0.0.store(true, Ordering::Release);
    }
}

/// Read-only checkpoint queries on a shared pool of four blocking workers.
/// Async reads require Tokio; dropping a read cancels queued work and signals
/// active work at read/scan boundaries. Clones share the same worker limit.
#[derive(Clone)]
pub struct FileStoreReader {
    pub(super) root: PathBuf,
    pub(super) limit: u64,
    workers: Arc<tokio::sync::Semaphore>,
    pub(super) control: Option<ReadControl>,
    pub(super) prepared_search: Option<kirin_search::PreparedSearchCache>,
}
impl FileStoreReader {
    pub fn try_new(root: impl AsRef<Path>) -> Result<Self> {
        Self::try_with_limit(root, DEFAULT_LIMIT)
    }
    /// Limit applies to each physical revision envelope, before JSON decoding.
    /// Hosts can choose 1..=1,000,000,000 bytes; the default is 64,000,000.
    pub fn try_with_limit(root: impl AsRef<Path>, limit: u64) -> Result<Self> {
        if root.as_ref().as_os_str().is_empty() || limit == 0 || limit > MAX_LIMIT {
            return Err(Error::Invalid("session reader options".into()));
        }
        let root = std::fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(Error::Invalid("session reader root".into()));
        }
        Ok(Self {
            root,
            limit,
            workers: Arc::new(tokio::sync::Semaphore::new(QUERY_WORKERS)),
            control: None,
            prepared_search: None,
        })
    }
    /// Opt into a derived search cache outside the checkpoint directory. The
    /// default reader remains entirely read-only; this only affects searches.
    pub fn try_with_prepared_search(
        mut self,
        cache: kirin_search::PreparedSearchCache,
    ) -> Result<Self> {
        if cache.path().starts_with(&self.root) {
            return Err(Error::Invalid(
                "search cache must be outside the checkpoint directory".into(),
            ));
        }
        self.prepared_search = Some(cache);
        Ok(self)
    }
    pub(super) async fn search_permit(&self) -> Result<Option<tokio::sync::OwnedSemaphorePermit>> {
        match &self.prepared_search {
            Some(cache) => cache.acquire().await.map(Some),
            None => Ok(None),
        }
    }
    /// All clones share a bounded worker pool. A cancelled waiter cannot
    /// release a running worker's permit before that worker actually exits.
    pub(super) async fn run<T, F>(&self, read: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(Self) -> Result<T> + Send + 'static,
    {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("session reads require a Tokio runtime".into()))?;
        let permit = self
            .workers
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Cancelled)?;
        let control = ReadControl(Arc::new(AtomicBool::new(false)));
        let _cancel = CancelRead(control.clone());
        let mut reader = self.clone();
        reader.control = Some(control.clone());
        handle
            .spawn_blocking(move || {
                let _permit = permit;
                control.check()?;
                let result = read(reader);
                control.check()?;
                result
            })
            .await
            .map_err(|_| Error::Adapter("session read worker".into()))?
    }
    pub(super) fn check_cancelled(&self) -> Result<()> {
        self.control.as_ref().map_or(Ok(()), ReadControl::check)
    }
    /// Fix one checked immutable head cut for exact-scope consumers.
    pub(super) fn current(&self, scope: &Scope) -> Result<Option<(Checkpoint, Head)>> {
        let key = scope.key()?;
        let directory = self.root.join(digest(&key));
        let Some(head) = self.read_head(&directory)? else {
            return Ok(None);
        };
        let checkpoint = self.revision(&directory, &key, head.revision, Some(&head.digest))?;
        Ok(Some((checkpoint, head)))
    }
    fn revision(
        &self,
        directory: &Path,
        key: &str,
        revision: u64,
        digest: Option<&str>,
    ) -> Result<Checkpoint> {
        let bytes = self
            .read_bounded(&directory.join(format!("{revision:020}.json")), self.limit)?
            .ok_or(Error::Integrity)?;
        decode_revision(&bytes, key, revision, digest)
    }

    pub(super) fn read_bounded(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
        self.check_cancelled()?;
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        self.read_bytes(file, limit).map(Some)
    }

    fn read_bytes(&self, file: impl Read, limit: u64) -> Result<Vec<u8>> {
        let mut bytes = vec![];
        let mut file = file.take(limit + 1);
        let mut chunk = [0; 16_384];
        loop {
            self.check_cancelled()?;
            let count = match file.read(&mut chunk) {
                Ok(count) => count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..count]);
        }
        self.check_cancelled()?;
        if bytes.len() as u64 > limit {
            return Err(Error::Invalid("session snapshot exceeds read limit".into()));
        }
        Ok(bytes)
    }

    pub(super) fn read_head(&self, directory: &Path) -> Result<Option<Head>> {
        let Some(bytes) = self.read_bounded(&directory.join("head.json"), HEAD_LIMIT)? else {
            return Ok(None);
        };
        let head: Head = serde_json::from_slice(&bytes).map_err(|_| Error::Integrity)?;
        if head.revision == 0 || !is_digest(&head.digest) {
            return Err(Error::Integrity);
        }
        Ok(Some(head))
    }
}

pub(super) fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[async_trait]
impl SessionReader for FileStoreReader {
    async fn read(&self, query: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        let query = query.clone();
        self.run(move |reader| reader.read_checked(&query)).await
    }
}
impl FileStoreReader {
    fn read_checked(&self, query: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        let key = query.scope.key()?;
        let directory = self.root.join(digest(&key));
        // Validate the observed head even for an older or out-of-range query.
        // Corruption must not be mistaken for a missing requested revision.
        let Some((current, head)) = self.current(&query.scope)? else {
            return Ok(None);
        };
        let selected = query.revision.unwrap_or(head.revision);
        if selected > head.revision {
            return Ok(None);
        }
        let checkpoint = if selected == head.revision {
            current
        } else {
            self.revision(&directory, &key, selected, None)?
        };
        Ok(Some(SessionSnapshot::try_new(SessionSnapshotData {
            scope: query.scope.clone(),
            checkpoint,
        })?))
    }
}

#[cfg(test)]
mod tests;
