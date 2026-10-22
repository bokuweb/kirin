use kirin_core::*;
use kirin_skills::SkillRegistry;
use std::{fs, path::Path};

fn write(root: &Path, bundled: bool, body: &str) {
    let path = if bundled {
        root.join("research/SKILL.md")
    } else {
        root.join("research.md")
    };
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!("---\nname: research\ndescription: Research\n---\n{body}"),
    )
    .unwrap();
}

#[test]
fn filesystem_bundles_and_flat_files_supply_their_verified_resource_base() {
    let temporary = tempfile::tempdir().unwrap();
    for bundled in [false, true] {
        let root = temporary.path().join(format!("日本語 {bundled}"));
        write(
            &root,
            bundled,
            "Use ${HERMES_SKILL_DIR}/scripts/run.sh for ${KIRIN_SESSION_ID}",
        );
        let source = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
        let active = source.activate("research").unwrap();
        let expected =
            fs::canonicalize(if bundled { root.join("research") } else { root }).unwrap();
        assert_eq!(active.resource_directory.as_deref(), expected.to_str());
        let session = Scope::try_new(ScopeData {
            principal: "user".into(),
            tenant: "team".into(),
            session: "run".into(),
        })
        .unwrap();
        assert_eq!(
            active.render_instructions(&session),
            format!("Use {}/scripts/run.sh for run", expected.display())
        );
    }
}

#[test]
fn relocated_directory_templates_change_identity_while_plain_packages_stay_portable() {
    let temporary = tempfile::tempdir().unwrap();
    for body in ["plain body", "${KIRIN_SKILL_DIR}", "${HERMES_SKILL_DIR}"] {
        let root = temporary.path().join("skills");
        let moved = temporary.path().join("moved");
        write(&root, false, body);
        let old = SkillRegistry::discover(std::slice::from_ref(&root)).unwrap();
        let before = old.catalog();
        fs::rename(&root, &moved).unwrap();
        assert!(old.activate("research").is_err());
        let after = SkillRegistry::discover(std::slice::from_ref(&moved)).unwrap();
        assert_eq!(before == after.catalog(), body == "plain body");
        fs::remove_dir_all(moved).unwrap();
    }
}
