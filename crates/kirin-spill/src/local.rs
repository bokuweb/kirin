//! Descriptor-relative writes with checked tool names and hashed scope identities.
use crate::{
    MAX_SPILL_BYTES, SpillPage, SpillRead, SpillReader, SpillRef, SpillRequest, SpillStore,
};
use async_trait::async_trait;
use kirin_core::{Error, Result};
use rustix::fs::{self as sys, AtFlags, Mode, OFlags};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
};

/// A host-owned private root. Its parent and ancestors must be trusted by the
/// host. Artifacts persist across adapter drop and restart. Hosts can explicitly
/// sweep or register owned startup cleanup. Existing directories are never chmodded.
#[derive(Clone)]
pub struct LocalSpillStore {
    pub(super) root: PathBuf,
    pub(super) directory: Arc<File>,
}
pub(super) const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

impl LocalSpillStore {
    pub fn try_new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        if root.as_os_str().is_empty() || root.file_name().is_none() {
            return Err(Error::Invalid("spill root".into()));
        }
        // Canonicalize only the trusted parent: never follow a final symlink.
        let parent = root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let root = fs::canonicalize(parent)?.join(root.file_name().expect("checked name"));
        if root
            .to_str()
            .is_none_or(|p| p.len() > 7000 || p.chars().any(char::is_control))
        {
            return Err(Error::Invalid("spill root encoding/length".into()));
        }
        match fs::DirBuilder::new().mode(0o700).create(&root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let directory = File::from(sys::open(&root, DIRECTORY, Mode::empty()).map_err(io)?);
        private_directory(&directory)?;
        Ok(Self {
            root,
            directory: Arc::new(directory),
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
}
pub(super) fn io(e: rustix::io::Errno) -> std::io::Error {
    e.into()
}
pub(super) fn private_directory(file: &File) -> Result<()> {
    let stat = sys::fstat(file).map_err(io)?;
    if sys::FileType::from_raw_mode(stat.st_mode) != sys::FileType::Directory
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o7777 != 0o700
    {
        return Err(Error::Invalid(
            "spill directory must be owned and mode 0700".into(),
        ));
    }
    Ok(())
}
pub(super) fn same(a: &File, b: &File) -> Result<()> {
    let a = sys::fstat(a).map_err(io)?;
    let b = sys::fstat(b).map_err(io)?;
    if (a.st_dev, a.st_ino) != (b.st_dev, b.st_ino) {
        return Err(Error::Integrity);
    }
    Ok(())
}
/// A fresh open description per operation is essential: dup/Arc descriptors
/// share flock ownership and would fail to serialize writers in one process.
pub(super) fn locked_root(root: &Path, directory: &File) -> Result<File> {
    let current = File::from(sys::open(root, DIRECTORY, Mode::empty()).map_err(io)?);
    same(directory, &current)?;
    private_directory(&current)?;
    sys::flock(&current, sys::FlockOperation::LockExclusive).map_err(io)?;
    let named = File::from(sys::open(root, DIRECTORY, Mode::empty()).map_err(io)?);
    same(&current, &named)?;
    private_directory(&current)?;
    Ok(current)
}
fn save(root: &Path, directory: &File, request: &SpillRequest) -> Result<SpillRef> {
    let _lock = locked_root(root, directory)?;
    // Include tenant and principal; session identifiers alone are not global.
    let session = format!("session-{}", request.owner().key()?);
    match sys::mkdirat(directory, &session, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(e) => return Err(io(e).into()),
    }
    let session_fd =
        File::from(sys::openat(directory, &session, DIRECTORY, Mode::empty()).map_err(io)?);
    private_directory(&session_fd)?;
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce)
        .map_err(|_| Error::Adapter("spill randomness unavailable".into()))?;
    let nonce: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let name = format!("{nonce}-{}.txt", request.call().name);
    let mut file = File::from(
        sys::openat(
            &session_fd,
            &name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(io)?,
    );
    let result = (|| {
        sys::fchmod(&file, Mode::RUSR | Mode::WUSR).map_err(io)?;
        file.write_all(request.content().as_bytes())?;
        file.sync_all()?;
        // Refuse to advertise a path if a root/session was replaced while writing.
        let current = File::from(sys::open(root, DIRECTORY, Mode::empty()).map_err(io)?);
        same(directory, &current)?;
        private_directory(&current)?;
        let current_session =
            File::from(sys::openat(directory, &session, DIRECTORY, Mode::empty()).map_err(io)?);
        same(&session_fd, &current_session)?;
        private_directory(&current_session)?;
        session_fd.sync_all()?;
        directory.sync_all()?;
        SpillRef::try_new(
            root.join(session)
                .join(&name)
                .to_str()
                .expect("checked root")
                .into(),
            request.content().len(),
            "Use spill_read with locator, offset and limit (UTF-8 bytes) to retrieve pages.".into(),
        )
    })();
    if result.is_err() {
        let _ = sys::unlinkat(&session_fd, &name, AtFlags::empty());
    }
    result
}
#[async_trait]
impl SpillStore for LocalSpillStore {
    async fn save_text(&self, request: &SpillRequest) -> Result<SpillRef> {
        let (root, directory, request) =
            (self.root.clone(), self.directory.clone(), request.clone());
        tokio::task::spawn_blocking(move || save(&root, &directory, &request))
            .await
            .map_err(|_| Error::Adapter("spill worker failed".into()))?
    }
}

fn read(root: &Path, directory: &File, request: &SpillRead) -> Result<SpillPage> {
    let session = format!("session-{}", request.owner().key()?);
    let locator = Path::new(request.locator());
    let name = locator
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Error::Invalid("spill locator".into()))?;
    // Exact spelling excludes aliases, traversal, sibling scopes and other roots.
    let expected = root.join(&session).join(name);
    if expected.to_str() != Some(request.locator()) || !artifact_name(name) {
        return Err(Error::Invalid("spill locator scope".into()));
    }
    let current = File::from(sys::open(root, DIRECTORY, Mode::empty()).map_err(io)?);
    same(directory, &current)?;
    private_directory(directory)?;
    let session_fd =
        File::from(sys::openat(directory, &session, DIRECTORY, Mode::empty()).map_err(io)?);
    private_directory(&session_fd)?;
    // NONBLOCK prevents a replaced FIFO from hanging before fstat can reject it.
    let mut file = File::from(
        sys::openat(
            &session_fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(io)?,
    );
    let stat = sys::fstat(&file).map_err(io)?;
    if sys::FileType::from_raw_mode(stat.st_mode) != sys::FileType::RegularFile
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o7777 != 0o600
        || stat.st_nlink != 1
        || stat.st_size < 0
        || stat.st_size as u64 > MAX_SPILL_BYTES as u64
    {
        return Err(Error::Invalid(
            "spill artifact must be a private regular file".into(),
        ));
    }
    let total = stat.st_size as usize;
    if request.offset() > total {
        return Err(Error::Invalid("spill read offset".into()));
    }
    file.seek(SeekFrom::Start(request.offset() as u64))?;
    let length = request.limit().min(total - request.offset());
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    let valid = match std::str::from_utf8(&bytes) {
        Ok(_) => length,
        Err(e) if e.error_len().is_none() && length < total - request.offset() => e.valid_up_to(),
        Err(_) => return Err(Error::Integrity),
    };
    bytes.truncate(valid);
    let after = sys::fstat(&file).map_err(io)?;
    if stat.st_size != after.st_size
        || stat.st_mtime != after.st_mtime
        || stat.st_ctime != after.st_ctime
        || stat.st_mtime_nsec != after.st_mtime_nsec
        || stat.st_ctime_nsec != after.st_ctime_nsec
    {
        return Err(Error::Integrity);
    }
    let current = File::from(sys::open(root, DIRECTORY, Mode::empty()).map_err(io)?);
    same(directory, &current)?;
    private_directory(&current)?;
    let current =
        File::from(sys::openat(directory, &session, DIRECTORY, Mode::empty()).map_err(io)?);
    same(&session_fd, &current)?;
    private_directory(&current)?;
    let current = File::from(
        sys::openat(
            &session_fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(io)?,
    );
    same(&file, &current)?;
    SpillPage::try_new(
        String::from_utf8(bytes).map_err(|_| Error::Integrity)?,
        request.offset(),
        total,
    )
}
pub(super) fn artifact_name(name: &str) -> bool {
    name.get(..32).is_some_and(|n| {
        n.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }) && name.get(32..33) == Some("-")
        && name.ends_with(".txt")
        && name
            .get(33..name.len().saturating_sub(4))
            .is_some_and(kirin_core::valid_tool_name)
}
#[async_trait]
impl SpillReader for LocalSpillStore {
    async fn read_text(&self, request: &SpillRead) -> Result<SpillPage> {
        let (root, directory, request) =
            (self.root.clone(), self.directory.clone(), request.clone());
        tokio::task::spawn_blocking(move || read(&root, &directory, &request))
            .await
            .map_err(|_| Error::Adapter("spill read worker failed".into()))?
    }
}
