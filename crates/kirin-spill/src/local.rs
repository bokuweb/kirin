//! Descriptor-relative writes with checked tool names and hashed scope identities.
use crate::{SpillRef, SpillRequest, SpillStore};
use async_trait::async_trait;
use kirin_core::{Error, Result};
use rustix::fs::{self as sys, AtFlags, Mode, OFlags};
use std::{
    fs::{self, File},
    io::Write,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::Arc,
};

/// A host-owned private root. Its parent and ancestors must be trusted by the
/// host. Artifacts persist across adapter drop and restart; retention is a host
/// responsibility. Creating this store never chmods an existing directory.
pub struct LocalSpillStore {
    root: PathBuf,
    directory: Arc<File>,
}
const DIRECTORY: OFlags = OFlags::RDONLY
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
fn io(e: rustix::io::Errno) -> std::io::Error {
    e.into()
}
fn private_directory(file: &File) -> Result<()> {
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
fn same(a: &File, b: &File) -> Result<()> {
    let a = sys::fstat(a).map_err(io)?;
    let b = sys::fstat(b).map_err(io)?;
    if (a.st_dev, a.st_ino) != (b.st_dev, b.st_ino) {
        return Err(Error::Integrity);
    }
    Ok(())
}
fn save(root: &Path, directory: &File, request: &SpillRequest) -> Result<SpillRef> {
    let current = File::from(sys::open(root, DIRECTORY, Mode::empty()).map_err(io)?);
    same(directory, &current)?;
    private_directory(directory)?;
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
            "Use read with offset/limit, or grep this path to search within it.".into(),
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
