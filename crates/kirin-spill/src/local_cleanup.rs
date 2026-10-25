//! Cooperative, descriptor-relative retention in the store's private namespace.
use crate::local::{DIRECTORY, artifact_name, io, locked_root, private_directory, same};
use crate::{LocalSpillStore, SpillCleanup, SpillCleanupReport};
use kirin_core::{Error, Result};
use kirin_runtime::{RuntimeScope, ScopeEffect};
use rustix::fs::{self as sys, AtFlags, FileType, Mode, OFlags};
use std::{ffi::CStr, fs::File, io::Write, time::SystemTime};

impl LocalSpillStore {
    /// Sweep once. Individual entry failures are reported without stopping other entries.
    pub async fn cleanup(&self, request: &SpillCleanup) -> Result<SpillCleanupReport> {
        if request.cutoff().is_none() {
            return Ok(SpillCleanupReport::empty());
        }
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("spill cleanup requires a Tokio runtime".into()))?;
        let (store, request) = (self.clone(), request.clone());
        runtime
            .spawn_blocking(move || sweep(&store, &request))
            .await
            .map_err(|_| Error::Integrity)?
    }

    /// Start without waiting for filesystem work. The scope owns and joins the
    /// exact worker even if a caller cancels its disposal wait.
    pub fn try_start_cleanup(
        &self,
        owner: &RuntimeScope,
        request: SpillCleanup,
    ) -> Result<ScopeEffect> {
        let store = self.clone();
        owner.try_effect(move |setup| async move {
            if request.cutoff().is_some() {
                let worker = tokio::task::spawn_blocking(move || {
                    let result = sweep(&store, &request);
                    let failures = result.map_or(1, |report| report.failures());
                    if failures > 0 {
                        let _ = writeln!(
                            std::io::stderr().lock(),
                            "kirin: spill cleanup encountered {failures} filesystem failure(s)"
                        );
                    }
                });
                setup.defer(move || async move { worker.await.map_err(|_| Error::Integrity) })?;
            }
            Ok(())
        })
    }
}

fn session_name(name: &str) -> bool {
    name.strip_prefix("session-").is_some_and(|key| {
        key.len() == 64
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
fn dot(name: &CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}
fn verify_session(store: &LocalSpillStore, root: &File, name: &CStr, session: &File) -> Result<()> {
    let current = File::from(sys::open(&store.root, DIRECTORY, Mode::empty()).map_err(io)?);
    same(root, &current)?;
    private_directory(&current)?;
    let current = File::from(sys::openat(root, name, DIRECTORY, Mode::empty()).map_err(io)?);
    same(session, &current)?;
    private_directory(&current)
}
fn sweep(store: &LocalSpillStore, request: &SpillCleanup) -> Result<SpillCleanupReport> {
    let mut report = SpillCleanupReport::empty();
    let Some(cutoff) = request.cutoff() else {
        return Ok(report);
    };
    let root = locked_root(&store.root, &store.directory)?;
    for entry in sys::Dir::read_from(&root).map_err(io)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                report.failures += 1;
                continue;
            }
        };
        let name = entry.file_name();
        if dot(name) {
            continue;
        }
        if !name.to_str().is_ok_and(session_name) {
            report.skipped += 1;
            continue;
        }
        let stat = match sys::statat(&root, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(_) => {
                report.failures += 1;
                continue;
            }
        };
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            report.skipped += 1;
            continue;
        }
        let session = match sys::openat(&root, name, DIRECTORY, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(_) => {
                report.failures += 1;
                continue;
            }
        };
        if private_directory(&session).is_err() {
            report.skipped += 1;
            continue;
        }
        if sweep_session(store, &root, name, &session, cutoff, &mut report).is_err() {
            report.failures += 1;
        }
    }
    Ok(report)
}
fn sweep_session(
    store: &LocalSpillStore,
    root: &File,
    name: &CStr,
    session: &File,
    cutoff: SystemTime,
    report: &mut SpillCleanupReport,
) -> Result<()> {
    for entry in sys::Dir::read_from(session).map_err(io)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                report.failures += 1;
                continue;
            }
        };
        let artifact = entry.file_name();
        if dot(artifact) {
            continue;
        }
        if !artifact.to_str().is_ok_and(artifact_name) {
            report.skipped += 1;
            continue;
        }
        match expire(store, root, name, session, artifact, cutoff) {
            Ok(true) => {
                report.deleted_files += 1;
                if session.sync_all().is_err() {
                    report.failures += 1;
                }
            }
            Ok(false) => report.skipped += 1,
            Err(_) => report.failures += 1,
        }
    }
    for entry in sys::Dir::read_from(session).map_err(io)? {
        if !dot(entry.map_err(io)?.file_name()) {
            return Ok(());
        }
    }
    verify_session(store, root, name, session)?;
    match sys::unlinkat(root, name, AtFlags::REMOVEDIR) {
        Ok(()) => {
            report.pruned_sessions += 1;
            root.sync_all()?;
        }
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTEMPTY) => {}
        Err(error) => return Err(io(error).into()),
    }
    Ok(())
}
fn expire(
    store: &LocalSpillStore,
    root: &File,
    session_name: &CStr,
    session: &File,
    name: &CStr,
    cutoff: SystemTime,
) -> Result<bool> {
    let before = match sys::statat(session, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(error) => return Err(io(error).into()),
    };
    if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile
        || before.st_uid != rustix::process::geteuid().as_raw()
        || before.st_mode & 0o7777 != 0o600
        || before.st_nlink != 1
    {
        return Ok(false);
    }
    let file = File::from(
        sys::openat(
            session,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(io)?,
    );
    let opened = sys::fstat(&file).map_err(io)?;
    if (before.st_dev, before.st_ino) != (opened.st_dev, opened.st_ino) {
        return Err(Error::Integrity);
    }
    if file.metadata()?.modified()? >= cutoff {
        return Ok(false);
    }
    verify_session(store, root, session_name, session)?;
    let current = sys::statat(session, name, AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
    if (
        before.st_dev,
        before.st_ino,
        before.st_size,
        before.st_mtime,
        before.st_mtime_nsec,
        before.st_ctime,
        before.st_ctime_nsec,
        before.st_mode,
        before.st_nlink,
        before.st_uid,
    ) != (
        current.st_dev,
        current.st_ino,
        current.st_size,
        current.st_mtime,
        current.st_mtime_nsec,
        current.st_ctime,
        current.st_ctime_nsec,
        current.st_mode,
        current.st_nlink,
        current.st_uid,
    ) {
        return Err(Error::Integrity);
    }
    match sys::unlinkat(session, name, AtFlags::empty()) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(error) => Err(io(error).into()),
    }
}
