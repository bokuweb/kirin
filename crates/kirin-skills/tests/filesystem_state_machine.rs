//! Sequential real-filesystem histories against a pure package/boundary/LRU
//! model. Async concurrent schedules are tested separately.
use kirin_core::{SkillOrigin, SkillSource};
use kirin_skills::*;
use proptest::prelude::*;
use std::{fs, path::Path};
use tokio_util::sync::CancellationToken;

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
    Marker(bool),
    Observe,
}
fn commands() -> impl Strategy<Value = Vec<(usize, Command)>> {
    prop::collection::vec(
        (
            0usize..3,
            prop_oneof![
                5 => (0usize..4, 0u8..4, any::<bool>(), any::<bool>()).prop_map(|(i, body, model, user)|Command::Write(i,Definition{body,model,user})),
                1 => (0usize..4).prop_map(Command::Corrupt),
                2 => (0usize..4).prop_map(Command::Remove),
                2 => (0usize..4, prop::option::of(0u8..4)).prop_map(|(i, value)|Command::Reference(i,value)),
                2 => any::<bool>().prop_map(Command::Marker),
                2 => Just(Command::Observe),
            ],
        ),
        1..48,
    )
}
fn write(path: &Path, definition: Definition) {
    fs::create_dir_all(path.join("research")).unwrap();
    fs::write(path.join("research/SKILL.md"), format!("---\nname: research\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {}\n---\nBody {}", !definition.model, definition.user, definition.body)).unwrap();
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn cwd_boundary_and_package_histories_match_independent_model(history in commands(), capacity in 1usize..4) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let projects = [temp.path().join("a"),temp.path().join("a/nested"),temp.path().join("b")];
            for path in &projects {fs::create_dir_all(path).unwrap();}
            fs::write(projects[0].join(".git"), "gitdir: elsewhere").unwrap();
            fs::create_dir(projects[2].join(".git")).unwrap();
            let roots = [projects[0].join(".kirin/skills"), projects[1].join(".kirin/skills"), projects[2].join(".kirin/skills"), projects[0].join("custom")];
            let input = SkillDiscoveryData {cwd:projects[0].clone(),required_roots:vec![],optional_roots:vec!["custom".into()],include_default_roots:true,kirin_home:None,agents_home:None,bundled_root:None};
            let provider = SkillFilesystem::try_new(input,capacity,None).unwrap();
            let layers = SkillLayers::try_new(0).unwrap();
            let guard = provider.register(&layers,SkillLayer::default(),"filesystem").unwrap();
            let views = projects.iter().map(|p|layers.view_in(SkillLayer::default(),SkillLookup::try_new(p.clone()).unwrap())).collect::<Vec<_>>();
            let mut files = [File::Missing;4];
            let mut refs = [None;4];
            let mut nested_marker = false;
            let mut lru = vec![0];
            let mut published: [Option<(usize,Definition,Option<u8>)>;3] = [None;3];
            for (step,(context,command)) in history.into_iter().enumerate() {
                match command {
                    Command::Write(i,definition) => {write(&roots[i],definition);files[i]=File::Valid(definition);}
                    Command::Corrupt(i) => {fs::create_dir_all(roots[i].join("research")).unwrap();fs::write(roots[i].join("research/SKILL.md"),"invalid").unwrap();files[i]=File::Invalid;}
                    Command::Remove(i) => {if roots[i].exists(){fs::remove_dir_all(&roots[i]).unwrap();}files[i]=File::Missing;refs[i]=None;}
                    Command::Reference(i,value) => {let path=roots[i].join("research/references/guide.txt");if let Some(value)=value{fs::create_dir_all(path.parent().unwrap()).unwrap();fs::write(path,format!("Reference {i}:{value}")).unwrap();}else if path.exists(){fs::remove_file(path).unwrap();}refs[i]=value;}
                    Command::Marker(present) => {let path=projects[1].join(".git");if present{fs::write(path,"gitdir: elsewhere").unwrap();}else if path.exists(){fs::remove_file(path).unwrap();}nested_marker=present;}
                    Command::Observe => (),
                }
                let project = if context==1 && !nested_marker {0} else {context};
                let success = files[project]!=File::Invalid && files[3]!=File::Invalid;
                let before = views.iter().map(SkillSource::catalog).collect::<Vec<_>>();
                let actual = views[context].refresh_async(CancellationToken::new()).await;
                prop_assert_eq!(actual.is_ok(),success,"step={}, context={}, command={:?}, files={:?}",step,context,command,files);
                if success {
                    published[context] = [project,3].into_iter().find_map(|i|match files[i]{File::Valid(def)=>Some((i,def,refs[i])),_=>None});
                    lru.retain(|i|*i!=project);lru.push(project);if lru.len()>capacity {lru.remove(0);}
                } else {prop_assert_eq!(views[context].catalog(),before[context].clone());}
                prop_assert_eq!(guard.mounted_projects().unwrap(),lru.iter().map(|i|fs::canonicalize(&projects[*i]).unwrap()).collect::<Vec<_>>(),"step={}, command={:?}",step,command);
                for i in 0..3 {
                    prop_assert_eq!(views[i].catalog().len(),usize::from(published[i].is_some()));
                    if i!=context {prop_assert_eq!(views[i].catalog(),before[i].clone());}
                }
                if success {
                    for origin in [SkillOrigin::Model,SkillOrigin::User] {
                        let allowed = published[context].is_some_and(|(_,d,_)|match origin{SkillOrigin::Model=>d.model,SkillOrigin::User=>d.user});
                        prop_assert_eq!(views[context].catalog_for(origin).len(),usize::from(allowed));
                        let active=views[context].activate_for_async("research",origin,CancellationToken::new()).await;
                        prop_assert_eq!(active.is_ok(),allowed,"step={}, command={:?}, active={:?}",step,command,active);
                        if let Ok(active)=active{prop_assert_eq!(&active.instructions,&format!("Body {}",published[context].unwrap().1.body));}
                    }
                    let expected=published[context].and_then(|(i,_,r)|r.map(|r|format!("Reference {i}:{r}")));
                    let digest=views[context].catalog().first().map(|i|i.digest.clone()).unwrap_or_default();
                    let reference=views[context].reference_at_async("research","references/guide.txt",&digest,CancellationToken::new()).await;
                    prop_assert_eq!(reference.is_ok(),expected.is_some(),"step={}, command={:?}",step,command);
                    if let Some(expected)=expected{prop_assert_eq!(reference.unwrap(),expected);}
                }
            }
            guard.shutdown().await.unwrap();
            guard.shutdown().await.unwrap();
            prop_assert!(guard.mounted_projects().unwrap().is_empty());
            for view in &views {
                view.refresh_async(CancellationToken::new()).await.unwrap();
                prop_assert!(view.catalog().is_empty());
                prop_assert!(view.activate_for_async("research",SkillOrigin::User,CancellationToken::new()).await.is_err());
            }
            Ok(())
        })?;
    }
}
