//! Filesystem root admission, including roots whose trailing directories do not
//! exist yet. A captured absolute path is checked again before every scan.
use kirin_core::{Error, Result};
use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct SkillRoot {
    path: PathBuf,
    optional: bool,
    skip_system: bool,
}
impl SkillRoot {
    pub(super) fn try_new(path: &Path, optional: bool, skip_system: bool) -> Result<Self> {
        if path.as_os_str().is_empty()
            || (optional && path.components().any(|c| c == Component::ParentDir))
        {
            return Err(Error::Invalid("skill root path".into()));
        }
        let path = if optional {
            let absolute = if path.is_absolute() {
                path.to_owned()
            } else {
                std::env::current_dir()?.join(path)
            };
            // Components removes redundant separators and current-directory
            // segments, without resolving a missing tail through the OS.
            resolve(&absolute.components().collect::<PathBuf>())?
        } else {
            fs::canonicalize(path)?
        };
        if path.exists() && !path.is_dir() {
            return Err(Error::Invalid("skill root is not a directory".into()));
        }
        Ok(Self {
            path,
            optional,
            skip_system,
        })
    }
    pub(super) fn skips_system(&self) -> bool {
        self.skip_system
    }
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
    pub(super) fn directory(&self) -> Result<Option<&Path>> {
        let resolved = if self.optional {
            resolve(&self.path)?
        } else {
            fs::canonicalize(&self.path)?
        };
        if resolved != self.path {
            return Err(Error::Invalid("skill root changed".into()));
        }
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.is_dir() => Ok(Some(&self.path)),
            Ok(_) => Err(Error::Invalid("skill root is not a directory".into())),
            Err(error) if self.optional && error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

/// Resolve the nearest existing ancestor, then append the missing tail. Inspect
/// links themselves before canonicalizing so dangling links are errors rather
/// than being interpreted as optional, absent directories.
fn resolve(path: &Path) -> Result<PathBuf> {
    let mut ancestor = path;
    let mut tail = Vec::new();
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => {
                let mut resolved = fs::canonicalize(ancestor)?;
                if !resolved.is_dir() {
                    return Err(Error::Invalid(
                        "skill root ancestor is not a directory".into(),
                    ));
                }
                for part in tail.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                tail.push(
                    ancestor
                        .file_name()
                        .ok_or_else(|| Error::Invalid("skill root ancestor".into()))?,
                );
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| Error::Invalid("skill root ancestor".into()))?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}
