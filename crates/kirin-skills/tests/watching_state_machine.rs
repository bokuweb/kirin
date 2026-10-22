//! Real filesystem, exact registration revisions, complete-cache behavior and
//! last-good publication. Periodic scheduling has separate controlled tests.
use kirin_core::{SkillOrigin, SkillSource};
use kirin_skills::{SkillLayer, SkillLayers, SkillRegistry, SkillWatchOptions, SkillWatchStatus};
use proptest::prelude::*;
use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Source {
    body: u8,
    model: bool,
    user: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Definition {
    source: Source,
    reference: Option<u8>,
}
#[derive(Debug, Clone, Copy)]
enum File {
    Missing,
    Invalid,
    Valid(Source),
}
#[derive(Debug)]
struct Disk {
    root: bool,
    file: File,
    reference: Option<u8>,
}
impl Disk {
    fn scan(&self) -> std::result::Result<Option<Definition>, ()> {
        if !self.root {
            return Err(());
        }
        match self.file {
            File::Missing => Ok(None),
            File::Invalid => Err(()),
            File::Valid(source) => Ok(Some(Definition {
                source,
                reference: self.reference,
            })),
        }
    }
}
#[derive(Debug, Clone)]
enum Command {
    Write(Source),
    Corrupt,
    DeleteSkill,
    Reference(u8),
    DeleteReference,
    RemoveRoot,
    CreateRoot,
    Rescan,
    Refresh,
    Stop,
    Restart,
    Observe,
}
fn histories() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![
            4 => (0u8..4, any::<bool>(), any::<bool>()).prop_map(|(body,model,user)| Command::Write(Source {body, model,user})),
            2 => Just(Command::Corrupt),
            2 => Just(Command::DeleteSkill),
            2 => (0u8..4).prop_map(Command::Reference),
            1 => Just(Command::DeleteReference),
            1 => Just(Command::RemoveRoot),
            1 => Just(Command::CreateRoot),
            6 => Just(Command::Rescan),
            6 => Just(Command::Refresh),
            1 => Just(Command::Stop),
            2 => Just(Command::Restart),
            1 => Just(Command::Observe),
        ],
        1..64,
    )
}
fn update_registry(
    disk: &Disk,
    committed: &mut Option<Definition>,
    revision: &mut u64,
) -> std::result::Result<Option<Definition>, ()> {
    let next = disk.scan()?;
    if next != *committed {
        *revision += 1;
        *committed = next;
    }
    Ok(next)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn watch_cache_and_publication_follow_filesystem_and_registration_histories(commands in histories(), capacity in 0usize..3) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let parent = tempfile::tempdir().unwrap();
            let root = parent.path().join("skills");
            fs::create_dir(&root).unwrap();
            let file = root.join("research/SKILL.md");
            let reference = root.join("research/references/a.md");
            let registry = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
            let layers = SkillLayers::try_new(capacity).unwrap();
            let options = SkillWatchOptions::try_new(60_000).unwrap();
            let mut watcher = Some(registry.register_watched(&layers, SkillLayer::default(), "local", 100., options).unwrap());
            let view = layers.view(SkillLayer::default());
            let mut disk = Disk { root: true, file: File::Missing, reference: None };
            let mut committed = None;
            let mut registry_revision = 0;
            let mut layer_revision = 1;
            let mut watched_status = SkillWatchStatus::Healthy { revision: 0 };
            let mut cached: Option<Option<Definition>> = None;
            let mut published: Option<(u64, Option<Definition>)> = None;

            for (step, command) in commands.into_iter().enumerate() {
                match command {
                    Command::Write(source) => {
                        fs::create_dir_all(root.join("research")).unwrap();
                        fs::write(&file, format!("---\nname: research\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {}\n---\nBody {}", !source.model, source.user, source.body)).unwrap();
                        disk.root = true;
                        disk.file = File::Valid(source);
                    }
                    Command::Corrupt => {
                        fs::create_dir_all(root.join("research")).unwrap();
                        fs::write(&file, "broken skill").unwrap();
                        disk.root = true;
                        disk.file = File::Invalid;
                    }
                    Command::DeleteSkill => {
                        if file.exists() { fs::remove_file(&file).unwrap(); }
                        disk.file = File::Missing;
                    }
                    Command::Reference(version) => {
                        fs::create_dir_all(root.join("research/references")).unwrap();
                        fs::write(&reference, format!("Guide {version}")).unwrap();
                        disk.root = true;
                        disk.reference = Some(version);
                    }
                    Command::DeleteReference => {
                        if reference.exists() { fs::remove_file(&reference).unwrap(); }
                        disk.reference = None;
                    }
                    Command::RemoveRoot => {
                        if root.exists() { fs::remove_dir_all(&root).unwrap(); }
                        disk = Disk { root: false, file: File::Missing, reference: None };
                    }
                    Command::CreateRoot => { fs::create_dir_all(&root).unwrap(); disk.root = true; }
                    Command::Rescan => if let Some(watch) = &watcher {
                        let next = match update_registry(&disk, &mut committed, &mut registry_revision) {
                            Ok(_) => SkillWatchStatus::Healthy { revision: registry_revision },
                            Err(()) => SkillWatchStatus::Unavailable,
                        };
                        if next != watched_status {
                            layer_revision += 1;
                            cached = None;
                        }
                        prop_assert_eq!(watch.rescan().await.unwrap(), next, "step={}, command={:?}, disk={:?}", step, command, disk);
                        watched_status = next;
                    },
                    Command::Refresh => {
                        let next = match cached {
                            Some(value) => Ok(value),
                            None if watcher.is_none() => Ok(None),
                            None => update_registry(&disk, &mut committed, &mut registry_revision),
                        };
                        let actual = view.refresh();
                        prop_assert_eq!(actual.is_ok(), next.is_ok(), "step={}, command={:?}, disk={:?}", step, command, disk);
                        if let Ok(next) = next {
                            if capacity > 0 { cached = Some(next); }
                            published = Some((layer_revision, next));
                        }
                    }
                    Command::Stop => if let Some(watch) = watcher.take() {
                        watch.shutdown().await.unwrap();
                        layer_revision += 1;
                        cached = None;
                    },
                    Command::Restart => if watcher.is_none() {
                        watcher = Some(registry.register_watched(&layers, SkillLayer::default(), "local", 100., options).unwrap());
                        layer_revision += 1;
                        cached = None;
                        watched_status = SkillWatchStatus::Healthy { revision: registry_revision };
                    },
                    Command::Observe => {}
                }
                prop_assert_eq!(registry.revision().unwrap(), registry_revision, "step={}, command={:?}, disk={:?}", step, command, disk);
                prop_assert_eq!(layers.revision().unwrap(), layer_revision, "step={}, command={:?}, disk={:?}", step, command, disk);
                let registry_catalog = registry.catalog();
                prop_assert_eq!(registry_catalog.len(), usize::from(committed.is_some()), "step={}, command={:?}", step, command);
                if let Some(def) = committed {
                    prop_assert_eq!((registry_catalog[0].model_invocable, registry_catalog[0].user_invocable), (def.source.model, def.source.user));
                }
                let definition = published.and_then(|(_, value)| value);
                let catalog = view.catalog();
                prop_assert_eq!(catalog.len(), usize::from(definition.is_some()), "step={}, command={:?}", step, command);
                if let Some(def) = definition {
                    prop_assert_eq!((catalog[0].model_invocable, catalog[0].user_invocable), (def.source.model, def.source.user));
                }
                if let Some(watch) = &watcher {
                    prop_assert_eq!(*watch.subscribe().borrow(), watched_status);
                }
                for origin in [SkillOrigin::Model, SkillOrigin::User] {
                    let permits = definition.is_some_and(|def| match origin { SkillOrigin::Model => def.source.model, SkillOrigin::User => def.source.user });
                    prop_assert_eq!(view.catalog_for(origin).len(), usize::from(permits));
                    let fresh = watcher.is_some() && published.is_some_and(|(revision, _)| revision == layer_revision);
                    // Activation rechecks the registered body and resources;
                    // adding an unregistered reference does not expose it or
                    // change that selection until a complete scan publishes it.
                    let expected = fresh && permits && disk.root && definition.is_some_and(|def| {
                        matches!(disk.file, File::Valid(source) if source == def.source)
                            && def.reference.is_none_or(|version| disk.reference == Some(version))
                    });
                    let actual = view.activate_for("research", origin);
                    prop_assert_eq!(actual.is_ok(), expected, "step={}, command={:?}, disk={:?}, published={:?}, origin={:?}", step, command, disk, published, origin);
                    if let Ok(active) = actual {
                        prop_assert_eq!(active.instructions.as_str(), format!("Body {}", definition.unwrap().source.body));
                    }
                }
                let reference_ok = watcher.is_some()
                    && published.is_some_and(|(revision, _)| revision == layer_revision)
                    && disk.root
                    && definition.is_some_and(|def| def.reference.is_some() && def.reference == disk.reference);
                let actual = view.reference("research", "references/a.md");
                prop_assert_eq!(actual.is_ok(), reference_ok, "step={}, command={:?}, disk={:?}, published={:?}", step, command, disk, published);
                if let Ok(text) = actual { prop_assert_eq!(text, format!("Guide {}", disk.reference.unwrap())); }
            }
            if let Some(watch) = watcher { watch.shutdown().await.unwrap(); }
            Ok(())
        })?;
    }
}
