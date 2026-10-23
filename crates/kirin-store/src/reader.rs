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
};

const DEFAULT_LIMIT: u64 = 64_000_000;
const MAX_LIMIT: u64 = 1_000_000_000;
const HEAD_LIMIT: u64 = 4096;

#[derive(Clone)]
pub struct FileStoreReader {
    pub(super) root: PathBuf,
    pub(super) limit: u64,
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
        Ok(Self { root, limit })
    }
    /// Fix one checked immutable head cut for exact-scope consumers.
    pub(super) fn current(&self, scope: &Scope) -> Result<Option<(Checkpoint, Head)>> {
        let key = scope.key()?;
        let directory = self.root.join(digest(&key));
        let Some(head) = read_head(&directory)? else {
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
        let bytes = read_bounded(&directory.join(format!("{revision:020}.json")), self.limit)?
            .ok_or(Error::Integrity)?;
        decode_revision(&bytes, key, revision, digest)
    }
}

pub(super) fn read_bounded(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = vec![];
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Invalid("session snapshot exceeds read limit".into()));
    }
    Ok(Some(bytes))
}

pub(super) fn read_head(directory: &Path) -> Result<Option<Head>> {
    let Some(bytes) = read_bounded(&directory.join("head.json"), HEAD_LIMIT)? else {
        return Ok(None);
    };
    let head: Head = serde_json::from_slice(&bytes).map_err(|_| Error::Integrity)?;
    if head.revision == 0 || !is_digest(&head.digest) {
        return Err(Error::Integrity);
    }
    Ok(Some(head))
}
pub(super) fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[async_trait]
impl SessionReader for FileStoreReader {
    async fn read(&self, query: &SessionQuery) -> Result<Option<SessionSnapshot>> {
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
