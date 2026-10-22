//! Ranked filesystems are exercised through public discovery, composition and
//! activation APIs. A pure six-slot model selects the first package;
//! invocation policy is applied after name selection and never causes fallback.
use kirin_core::{SkillOrigin, SkillSource};
use kirin_skills::{SkillDiscovery, SkillDiscoveryData, SkillLayer, SkillLayers};
use proptest::prelude::*;
use std::{fs, sync::Arc};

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
    Reference(usize, Option<u8>),
    Observe,
}
fn commands() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![
            5 => (0usize..6, 0u8..4, any::<bool>(), any::<bool>()).prop_map(|(i,body,model,user)| Command::Write(i, Definition{body,model,user})),
            1 => (0usize..6).prop_map(Command::Corrupt),
            3 => (0usize..6).prop_map(Command::Remove),
            2 => (0usize..6, prop::option::of(0u8..4)).prop_map(|(i,value)| Command::Reference(i,value)),
            1 => Just(Command::Observe),
        ],
        1..64,
    )
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn ranked_discovery_histories_match_atomic_selection_model(commands in commands()) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("project/nested")).unwrap();
        fs::write(root.join("project/.git"), "gitdir: elsewhere").unwrap();
        let paths = ["project/.kirin/skills", "project/.agents/skills", "custom", "home/.kirin/skills", "home/.agents/skills", "bundled"].map(|p|root.join(p));
        let names = ["project-kirin", "project-agents", "custom", "user-kirin", "user-agents", "bundled"];
        let discovery = SkillDiscovery::try_new(SkillDiscoveryData {
            cwd: root.join("project/nested"), required_roots: vec![], optional_roots: vec![paths[2].clone()], include_default_roots: true,
            kirin_home: Some(root.join("home/.kirin")), agents_home: Some(root.join("home/.agents")), bundled_root: Some(paths[5].clone()),
        }).unwrap();
        let layers = SkillLayers::try_new(0).unwrap();
        let guards = discovery.directories().iter().map(|d| layers.register_source(SkillLayer::default(), d.name(), d.rank(), Arc::new(d.registry().clone())).unwrap()).collect::<Vec<_>>();
        let view = layers.view(SkillLayer::default());
        view.refresh().unwrap();
        let mut disk = [File::Missing;6];
        let mut refs = [None;6];
        let mut published: Option<(usize, Definition, Option<u8>)> = None;
        for (step,command) in commands.into_iter().enumerate() {
            match command {
                Command::Write(i,def) => {
                    fs::create_dir_all(&paths[i]).unwrap();
                    fs::write(paths[i].join("research.md"), format!("---\nname: research\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {}\n---\nBody {}", !def.model, def.user, def.body)).unwrap();
                    disk[i] = File::Valid(def);
                }
                Command::Corrupt(i) => { fs::create_dir_all(&paths[i]).unwrap(); fs::write(paths[i].join("research.md"), "invalid").unwrap(); disk[i] = File::Invalid; }
                Command::Remove(i) => { if paths[i].exists() {fs::remove_dir_all(&paths[i]).unwrap();} disk[i] = File::Missing; refs[i] = None; }
                Command::Reference(i,value) => {
                    let path = paths[i].join("references/guide.txt");
                    if let Some(value) = value {fs::create_dir_all(path.parent().unwrap()).unwrap(); fs::write(path,format!("Reference {i}:{value}")).unwrap();}
                    else if path.exists() {fs::remove_file(path).unwrap();}
                    refs[i] = value;
                }
                Command::Observe => (),
            }
            let before = view.catalog();
            let success = !disk.contains(&File::Invalid);
            let actual = view.refresh();
            prop_assert_eq!(actual.is_ok(), success, "step={}, command={:?}, disk={:?}", step, command, disk);
            if success {
                published = disk.iter().enumerate().find_map(|(i,file)| match file {File::Valid(def) => Some((i,*def,refs[i])), _=>None});
                let snapshot = view.observe().unwrap();
                prop_assert!(snapshot.is_complete());
                prop_assert_eq!(snapshot.provider("research"), published.map(|(i,_,_)|names[i]));
            } else { prop_assert_eq!(view.catalog(), before); }
            prop_assert_eq!(view.catalog().len(), usize::from(published.is_some()));
            for origin in [SkillOrigin::Model, SkillOrigin::User] {
                let allowed = published.is_some_and(|(_,def,_)|match origin {SkillOrigin::Model=>def.model, SkillOrigin::User=>def.user});
                prop_assert_eq!(view.catalog_for(origin).len(), usize::from(allowed));
                if success {
                    let active = view.activate_for("research", origin);
                    prop_assert_eq!(active.is_ok(), allowed, "step={}, published={:?}, origin={:?}", step, published, origin);
                    if let Ok(active) = active { prop_assert_eq!(&active.instructions, &format!("Body {}", published.unwrap().1.body)); }
                }
            }
            if success {
                let expected = published.and_then(|(i,_,value)|value.map(|v|format!("Reference {i}:{v}")));
                let actual = view.reference("research", "references/guide.txt");
                prop_assert_eq!(actual.is_ok(), expected.is_some());
                if let Some(expected) = expected { prop_assert_eq!(actual.unwrap(), expected); }
            }
        }
        drop(guards);
    }
}
