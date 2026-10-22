//! Native events are hints; only a complete registry scan publishes state.
//! One bounded wake-up channel coalesces events without storing their paths.
use crate::roots::SkillRoot;
use kirin_core::{Error, Result};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::mpsc;

#[derive(PartialEq, Eq)]
struct Binding {
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}
impl Binding {
    fn directory(path: &Path) -> Option<Self> {
        let metadata = fs::symlink_metadata(path).ok()?;
        // Never redirect a watch through a later symlink or non-directory.
        if !metadata.is_dir() || fs::canonicalize(path).ok()?.as_path() != path {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            created: metadata.created().ok(),
            #[cfg(unix)]
            identity: (metadata.dev(), metadata.ino()),
        })
    }
}

pub(super) struct Native {
    watcher: RecommendedWatcher,
    roots: Arc<Vec<PathBuf>>,
    skipped: Vec<PathBuf>,
    bindings: BTreeMap<PathBuf, Binding>,
}
impl Native {
    pub(super) fn try_new(roots: &[SkillRoot]) -> Result<(Self, mpsc::Receiver<()>)> {
        let skipped = roots
            .iter()
            .filter(|root| root.skips_system())
            .map(|root| root.path().join(".system"))
            .collect();
        let roots = Arc::new(
            roots
                .iter()
                .map(|root| root.path().to_owned())
                .collect::<Vec<_>>(),
        );
        let (send, receive) = mpsc::channel(1);
        // Discovery may predate registration. Always reconcile once after the
        // bindings are installed, including changes for which no event exists.
        let _ = send.try_send(());
        let observed = roots.clone();
        let watcher = RecommendedWatcher::new(
            move |result: notify::Result<Event>| {
                if match &result {
                    Ok(event) => relevant(event, &observed),
                    Err(_) => true,
                } {
                    // Full means a complete scan is already queued; never block
                    // an OS callback or create an unbounded event backlog.
                    let _ = send.try_send(());
                }
            },
            Config::default().with_follow_symlinks(false),
        )
        .map_err(|_| Error::Invalid("native skill watcher unavailable".into()))?;
        let mut native = Self {
            watcher,
            roots,
            skipped,
            bindings: BTreeMap::new(),
        };
        native
            .reconcile()
            .map_err(|_| Error::Invalid("native skill watch registration".into()))?;
        Ok((native, receive))
    }

    /// Reconcile identities as well as paths: an atomic directory replacement
    /// must not keep observing the retired inode. All safe ancestors are watched
    /// nonrecursively so moving any ancestor also triggers reconciliation.
    /// A later attachment failure is retried on the next event or periodic scan.
    pub(super) fn reconcile(&mut self) -> notify::Result<()> {
        let mut desired = BTreeMap::new();
        for root in self.roots.iter() {
            if add_directory(&mut desired, root)? {
                // Flat skills share the root's reference tree. Deep reference
                // edits need explicit nonrecursive bindings too.
                add_references(&mut desired, &root.join("references"), 0)?;
                for child in fs::read_dir(root)? {
                    let path = child?.path();
                    if self.skipped.contains(&path) {
                        continue;
                    }
                    // Watch direct bundle directories even before SKILL.md is
                    // created. Scripts/assets are never recursively traversed.
                    if add_directory(&mut desired, &path)? {
                        add_references(&mut desired, &path.join("references"), 0)?;
                    }
                }
            }
            let mut ancestor = root.parent();
            while let Some(path) = ancestor {
                if let Some(binding) = Binding::directory(path) {
                    desired.entry(path.to_owned()).or_insert(binding);
                    check_bound(&desired)?;
                }
                ancestor = path.parent();
            }
        }
        // All bindings are nonrecursive, with an explicit total handle bound.
        let retired = self
            .bindings
            .keys()
            .filter(|path| self.bindings.get(*path) != desired.get(*path))
            .cloned()
            .collect::<Vec<_>>();
        let additions = desired
            .into_iter()
            .filter(|(path, binding)| self.bindings.get(path) != Some(binding))
            .collect::<Vec<_>>();
        if retired.is_empty() && additions.is_empty() {
            return Ok(());
        }
        // FSEvents restarts its stream when paths change. Batch replacements
        // into one restart; always commit even when an individual add fails.
        let mut paths = self.watcher.paths_mut();
        for path in retired {
            let _ = paths.remove(&path);
            self.bindings.remove(&path);
        }
        let mut failure = None;
        for (path, binding) in additions {
            if let Err(error) = paths.add(&path, RecursiveMode::NonRecursive) {
                failure = Some(error);
                break;
            }
            self.bindings.insert(path, binding);
        }
        let committed = paths.commit();
        if committed.is_err() {
            self.bindings.clear();
        }
        failure.map_or(committed, Err)
    }
}

const MAX_BINDINGS: usize = 4096;
fn check_bound(desired: &BTreeMap<PathBuf, Binding>) -> notify::Result<()> {
    if desired.len() > MAX_BINDINGS {
        return Err(notify::Error::generic("skill watch directory limit"));
    }
    Ok(())
}
fn add_directory(desired: &mut BTreeMap<PathBuf, Binding>, path: &Path) -> notify::Result<bool> {
    let Some(binding) = Binding::directory(path) else {
        return Ok(false);
    };
    desired.insert(path.to_owned(), binding);
    check_bound(desired)?;
    Ok(true)
}
fn add_references(
    desired: &mut BTreeMap<PathBuf, Binding>,
    path: &Path,
    depth: usize,
) -> notify::Result<()> {
    if depth > 8 || !add_directory(desired, path)? {
        return Ok(());
    }
    for child in fs::read_dir(path)? {
        add_references(desired, &child?.path(), depth + 1)?;
    }
    Ok(())
}

fn relevant(event: &Event, roots: &[PathBuf]) -> bool {
    if event.need_rescan() {
        return true;
    }
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    // Empty/unknown paths and backend errors require a full reconciliation.
    event.paths.is_empty()
        || event.paths.iter().any(|path| {
            roots
                .iter()
                .any(|root| path.starts_with(root) || root.starts_with(path))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, Flag, ModifyKind, RenameMode};

    #[test]
    fn event_filter_handles_renames_overflow_ancestors_and_ignores_reads_and_siblings() {
        let roots = vec![PathBuf::from("/project/skills")];
        assert!(!relevant(
            &Event::new(EventKind::Access(AccessKind::Read))
                .add_path("/project/skills/a/SKILL.md".into()),
            &roots
        ));
        assert!(!relevant(
            &Event::new(EventKind::Any).add_path("/project/sibling/a".into()),
            &roots
        ));
        for path in [
            "/project/skills/a/SKILL.md",
            "/project/skills/a/references/deep/a.md",
            "/project",
            "/project/skills",
        ] {
            assert!(relevant(
                &Event::new(EventKind::Any).add_path(path.into()),
                &roots
            ));
        }
        let renamed = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path("/elsewhere".into())
            .add_path("/project/skills/a/SKILL.md".into());
        assert!(relevant(&renamed, &roots));
        assert!(relevant(
            &Event::new(EventKind::Other).set_flag(Flag::Rescan),
            &roots
        ));
        assert!(relevant(&Event::new(EventKind::Any), &roots));
    }
}
