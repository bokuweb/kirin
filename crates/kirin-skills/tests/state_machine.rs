//! Independent filesystem/publication model: writes change the disk, only successful
//! reloads publish metadata, and a permitted load must match the published package.
use kirin_core::{SkillOrigin, SkillSource};
use kirin_skills::SkillRegistry;
use proptest::prelude::*;
use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Definition {
    model: bool,
    user: bool,
    body: u8,
}
#[derive(Debug, Clone, Copy)]
enum Disk {
    Missing,
    Invalid,
    Valid(Definition),
}
#[derive(Debug, Clone)]
enum Command {
    Write(Definition),
    Corrupt,
    Remove,
    Reload,
    Observe,
}
fn commands() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![
            4 => (any::<bool>(), any::<bool>(), 0u8..8).prop_map(|(model,user,body)| Command::Write(Definition { model,user,body })),
            1 => Just(Command::Corrupt),
            1 => Just(Command::Remove),
            4 => Just(Command::Reload),
            1 => Just(Command::Observe),
        ],
        1..48,
    )
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn publication_and_origin_checks_match_operation_histories(commands in commands()) {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("research");
        fs::create_dir_all(&directory).unwrap();
        let file = directory.join("SKILL.md");
        let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
        let mut disk = Disk::Missing;
        let mut published = None;
        let mut revision = 0;
        for command in commands {
            match command {
                Command::Write(def) => {
                    fs::write(&file, format!("---\nname: research\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {}\n---\nBody {}", !def.model, def.user, def.body)).unwrap();
                    disk = Disk::Valid(def);
                }
                Command::Corrupt => { fs::write(&file, "not a skill").unwrap(); disk = Disk::Invalid; }
                Command::Remove => { if file.exists() { fs::remove_file(&file).unwrap(); } disk = Disk::Missing; }
                Command::Reload => {
                    let actual = registry.reload();
                    match disk {
                        Disk::Invalid => prop_assert!(actual.is_err()),
                        _ => {
                            let next = match disk { Disk::Valid(def) => Some(def), _ => None };
                            if next != published { revision += 1; }
                            published = next;
                            prop_assert_eq!(actual.unwrap(), revision);
                        }
                    }
                }
                Command::Observe => {}
            }
            prop_assert_eq!(registry.revision().unwrap(), revision);
            let catalog = registry.catalog();
            prop_assert_eq!(catalog.len(), usize::from(published.is_some()));
            if let Some(def) = published {
                prop_assert_eq!(&catalog[0].name, "research");
                prop_assert_eq!((catalog[0].model_invocable, catalog[0].user_invocable), (def.model, def.user));
            }
            for origin in [SkillOrigin::Model, SkillOrigin::User] {
                let permitted = published.is_some_and(|def| match origin { SkillOrigin::Model => def.model, SkillOrigin::User => def.user });
                prop_assert_eq!(registry.catalog_for(origin).len(), usize::from(permitted));
                let current = match disk { Disk::Valid(def) => Some(def), _ => None };
                let succeeds = permitted && current == published;
                let actual = registry.activate_for("research", origin);
                prop_assert_eq!(actual.is_ok(), succeeds, "disk={:?}, published={:?}, origin={:?}", disk, published, origin);
                if let Ok(active) = actual { prop_assert_eq!(&active.instructions, &format!("Body {}", published.unwrap().body)); }
            }
        }
    }
}
