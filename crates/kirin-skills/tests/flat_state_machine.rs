//! A pure model of three competing locators, shared references and atomic publication.
//! The model never parses files or computes production digests.
use kirin_core::{SkillOrigin, SkillSource};
use kirin_skills::SkillRegistry;
use proptest::prelude::*;
use std::fs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Definition {
    body: u8,
    model: bool,
    user: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum File {
    Missing,
    Invalid,
    Valid(Definition),
}
#[derive(Clone, Debug)]
enum Command {
    Write(usize, Definition),
    Corrupt(usize),
    Remove(usize),
    Reference(Option<u8>),
    Reload,
    Observe,
}
fn commands() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![
            5 => (0usize..3, 0u8..4, any::<bool>(), any::<bool>()).prop_map(|(i, body, model, user)| Command::Write(i, Definition {body, model, user})),
            1 => (0usize..3).prop_map(Command::Corrupt),
            3 => (0usize..3).prop_map(Command::Remove),
            2 => prop::option::of(0u8..4).prop_map(Command::Reference),
            5 => Just(Command::Reload),
            1 => Just(Command::Observe),
        ],
        1..64,
    )
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn flat_and_bundle_histories_match_publication_model(commands in commands()) {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("research")).unwrap();
        fs::create_dir_all(root.path().join("references/nested")).unwrap();
        let paths = [root.path().join("one.md"), root.path().join("two.md"), root.path().join("research/SKILL.md")];
        let reference = root.path().join("references/nested/guide.txt");
        let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
        let mut disk = [File::Missing; 3];
        let mut shared = None;
        let mut published: Option<(usize, Definition, Option<u8>)> = None;
        let mut revision = 0;
        for command in commands {
            match command {
                Command::Write(i, def) => {
                    fs::write(&paths[i], format!("---\nname: research\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {}\n---\nBody {}", !def.model, def.user, def.body)).unwrap();
                    disk[i] = File::Valid(def);
                }
                Command::Corrupt(i) => { fs::write(&paths[i], "invalid").unwrap(); disk[i] = File::Invalid; }
                Command::Remove(i) => { if paths[i].exists() { fs::remove_file(&paths[i]).unwrap(); } disk[i] = File::Missing; }
                Command::Reference(value) => {
                    if let Some(value) = value { fs::write(&reference, format!("Reference {value}")).unwrap(); }
                    else if reference.exists() { fs::remove_file(&reference).unwrap(); }
                    shared = value;
                }
                Command::Reload => {
                    let valid = disk.iter().enumerate().filter_map(|(i,f)| match f { File::Valid(def) => Some((i,*def,if i < 2 {shared} else {None})), _ => None }).collect::<Vec<_>>();
                    let actual = registry.reload();
                    if disk.contains(&File::Invalid) || valid.len() > 1 { prop_assert!(actual.is_err()); }
                    else {
                        let next = valid.first().copied();
                        if next != published { revision += 1; }
                        published = next;
                        prop_assert_eq!(actual.unwrap(), revision);
                    }
                }
                Command::Observe => {}
            }
            prop_assert_eq!(registry.revision().unwrap(), revision);
            let catalog = registry.catalog();
            prop_assert_eq!(catalog.len(), usize::from(published.is_some()));
            if let Some((_, def, _)) = published {
                prop_assert_eq!(&catalog[0].name, "research");
                prop_assert_eq!((catalog[0].model_invocable, catalog[0].user_invocable), (def.model, def.user));
            }
            for origin in [SkillOrigin::Model, SkillOrigin::User] {
                let permitted = published.is_some_and(|(_,def,_)| match origin {SkillOrigin::Model => def.model, SkillOrigin::User => def.user});
                prop_assert_eq!(registry.catalog_for(origin).len(), usize::from(permitted));
                // New reference files aren't registered until reload; existing references
                // must still match, even when another locator makes a later scan invalid.
                let intact = published.is_some_and(|(i,def,reference)| disk[i] == File::Valid(def) && (i == 2 || reference.is_none() || reference == shared));
                let actual = registry.activate_for("research", origin);
                prop_assert_eq!(actual.is_ok(), permitted && intact, "disk={:?}, shared={:?}, published={:?}, origin={:?}", disk, shared, published, origin);
                if let Ok(active) = actual {
                    let (_, def, reference) = published.unwrap();
                    prop_assert_eq!(&active.instructions, &format!("Body {}", def.body));
                    prop_assert_eq!(active.references.len(), usize::from(reference.is_some()));
                }
            }
            let expected_reference = published.and_then(|(i,_,value)| value.filter(|value| i < 2 && shared == Some(*value)));
            let actual_reference = registry.reference("research", "references/nested/guide.txt");
            prop_assert_eq!(actual_reference.is_ok(), expected_reference.is_some());
            if let Some(value) = expected_reference { prop_assert_eq!(actual_reference.unwrap(), format!("Reference {value}")); }
        }
    }
}
