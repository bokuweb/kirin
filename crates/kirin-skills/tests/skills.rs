use kirin_core::*;
use kirin_skills::*;
use std::fs;
fn install(root: &std::path::Path) {
    let dir = root.join("research");
    fs::create_dir_all(dir.join("references/nested")).unwrap();
    fs::write(dir.join("SKILL.md"),"---\nname: research\ndescription: >\n  Research any resource\n  with available tools.\nallowed-tools: read\n---\nUse read and cite evidence.\n").unwrap();
    fs::write(dir.join("references/nested/guide.md"), "Guide").unwrap();
}
#[test]
fn discovers_metadata_activates_body_and_loads_bounded_nested_reference() {
    let root = tempfile::tempdir().unwrap();
    install(root.path());
    let skills = SkillRegistry::discover(&[root.path().to_path_buf()]).unwrap();
    assert_eq!(skills.catalog()[0].name, "research");
    let active = skills.activate("research").unwrap();
    assert!(active.instructions.contains("cite evidence"));
    assert_eq!(active.allowed_tools, vec!["read"]);
    assert_eq!(
        skills
            .reference("research", "references/nested/guide.md")
            .unwrap(),
        "Guide"
    );
    assert!(skills.reference("research", "../SKILL.md").is_err());
    fs::write(
        root.path().join("research/references/nested/guide.md"),
        "changed",
    )
    .unwrap();
    assert!(
        skills
            .reference("research", "references/nested/guide.md")
            .is_err()
    );
    assert!(skills.activate("research").is_err());
}
#[test]
fn rejects_duplicate_names_mismatched_directory_and_invalid_frontmatter() {
    for source in [
        "name: bad",
        "---\nname: Bad\ndescription: test\n---\nbody",
        "---\nname: research\ndescription: ''\n---\nbody",
    ] {
        assert!(parse_skill(source).is_err());
    }
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    install(a.path());
    install(b.path());
    assert!(SkillRegistry::discover(&[a.path().into(), b.path().into()]).is_err());
    fs::rename(a.path().join("research"), a.path().join("other")).unwrap();
    assert!(SkillRegistry::discover(&[a.path().into()]).is_err());
}

#[test]
fn scoped_allowed_tools_survive_registry_activation_and_checked_replay() {
    let root = tempfile::tempdir().unwrap();
    install(root.path());
    let path = root.path().join("research/SKILL.md");
    let source = fs::read_to_string(&path).unwrap().replace(
        "allowed-tools: read",
        "allowed-tools: Bash(cargo:*) Read Bash(git status:*) Read",
    );
    fs::write(path, source).unwrap();
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let skill = registry.activate("research").unwrap();
    assert_eq!(
        skill.allowed_tools,
        ["Bash(cargo:*)", "Bash(git status:*)", "Read"]
    );
    let wire = serde_json::to_value(&skill).unwrap();
    let replay: ActiveSkill = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(replay.allowed_tools, skill.allowed_tools);
    let mut invalid = wire;
    invalid["allowed_tools"] = serde_json::json!(["Bash(cargo:*)junk"]);
    assert!(serde_json::from_value::<ActiveSkill>(invalid).is_err());
}
#[cfg(unix)]
#[test]
fn symlinked_skill_or_reference_cannot_escape_root() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    install(root.path());
    let external = tempfile::NamedTempFile::new().unwrap();
    symlink(
        external.path(),
        root.path().join("research/references/escape.md"),
    )
    .unwrap();
    assert!(SkillRegistry::discover(&[root.path().into()]).is_err());
}

#[test]
fn invocation_policy_rejects_invalid_booleans_before_construction() {
    for field in ["user-invocable", "disable-model-invocation"] {
        let source =
            format!("---\nname: research\ndescription: Research\n{field}: maybe\n---\nBody");
        assert!(parse_skill(&source).is_err(), "accepted invalid {field}");
    }
}

fn policy_skill(model: bool, user: bool, body: &str) -> String {
    format!(
        "---\nname: research\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {user}\n---\n{body}",
        !model
    )
}
fn write_policy(root: &std::path::Path, model: bool, user: bool, body: &str) {
    let directory = root.join("research");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("SKILL.md"), policy_skill(model, user, body)).unwrap();
}
#[test]
fn invocation_surfaces_cover_all_four_policies_and_default_to_permitted() {
    for model in [false, true] {
        for user in [false, true] {
            let root = tempfile::tempdir().unwrap();
            write_policy(root.path(), model, user, "PRIVATE_BODY");
            let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
            assert_eq!(registry.catalog().len(), 1);
            for (origin, permitted) in [(SkillOrigin::Model, model), (SkillOrigin::User, user)] {
                assert_eq!(registry.catalog_for(origin).len(), usize::from(permitted));
                assert_eq!(registry.activate_for("research", origin).is_ok(), permitted);
            }
        }
    }
    let root = tempfile::tempdir().unwrap();
    install(root.path());
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    assert!(registry.catalog()[0].model_invocable);
    assert!(registry.catalog()[0].user_invocable);
}
#[test]
fn invocation_boolean_grammar_matches_reference_without_truthy_coercion() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("research");
    fs::create_dir_all(&directory).unwrap();
    for (spelling, expected) in [
        ("true", true),
        ("false", false),
        ("'TRUE'", true),
        ("'fAlSe'", false),
        ("yes", true),
        ("NO", false),
        ("ON", true),
        ("off", false),
        ("1", true),
        ("0", false),
        ("'1'", true),
        ("'0'", false),
    ] {
        fs::write(directory.join("SKILL.md"), format!("---\nname: research\ndescription: Research\nuser-invocable: {spelling}\ndisable-model-invocation: {spelling}\n---\nBody")).unwrap();
        let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
        assert_eq!(registry.catalog()[0].user_invocable, expected, "{spelling}");
        assert_eq!(
            registry.catalog()[0].model_invocable,
            !expected,
            "{spelling}"
        );
    }
    for invalid in ["null", "[]", "{}", "2", "-1", "0.5", "''", "' true '"] {
        let source = format!(
            "---\nname: research\ndescription: Research\nuser-invocable: {invalid}\n---\nBody"
        );
        assert!(parse_skill(&source).is_err(), "{invalid}");
    }
}
#[test]
fn reload_is_atomic_versioned_and_shared_with_clones() {
    let root = tempfile::tempdir().unwrap();
    write_policy(root.path(), true, true, "First");
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let clone = registry.clone();
    let first = registry.revision().unwrap();
    assert_eq!(registry.reload().unwrap(), first);
    write_policy(root.path(), false, true, "Second");
    assert!(
        registry.activate("research").is_err(),
        "stale selection must fail"
    );
    assert_eq!(clone.reload().unwrap(), first + 1);
    assert!(registry.catalog_for(SkillOrigin::Model).is_empty());
    assert_eq!(
        registry
            .activate_for("research", SkillOrigin::User)
            .unwrap()
            .instructions,
        "Second"
    );
    let last_good = serde_json::to_value(registry.catalog()).unwrap();
    fs::write(root.path().join("research/SKILL.md"), "broken").unwrap();
    assert!(registry.reload().is_err());
    assert_eq!(registry.revision().unwrap(), first + 1);
    assert_eq!(serde_json::to_value(registry.catalog()).unwrap(), last_good);
    assert!(
        registry
            .activate_for("research", SkillOrigin::User)
            .is_err()
    );
    fs::remove_dir_all(root.path().join("research")).unwrap();
    assert_eq!(registry.reload().unwrap(), first + 2);
    assert!(clone.catalog().is_empty());
    write_policy(root.path(), true, false, "Third");
    registry.refresh().unwrap();
    assert!(clone.activate_for("research", SkillOrigin::Model).is_ok());
    assert!(clone.activate_for("research", SkillOrigin::User).is_err());
}
#[test]
fn references_remain_bound_to_the_activated_package_after_reload() {
    let root = tempfile::tempdir().unwrap();
    install(root.path());
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let active = registry.activate("research").unwrap();
    let path = "references/nested/guide.md";
    assert_eq!(
        registry
            .reference_at("research", path, &active.info.digest)
            .unwrap(),
        "Guide"
    );
    fs::write(root.path().join("research").join(path), "New guide").unwrap();
    registry.clone().reload().unwrap();
    assert!(
        registry
            .reference_at("research", path, &active.info.digest)
            .is_err()
    );
    let current = registry.activate("research").unwrap();
    assert_eq!(
        registry
            .reference_at("research", path, &current.info.digest)
            .unwrap(),
        "New guide"
    );
}
#[test]
fn wrong_surface_is_rejected_before_the_body_loader_and_stale_selection_fails() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Source {
        loads: AtomicUsize,
        stale: bool,
    }
    impl SkillSource for Source {
        fn catalog(&self) -> Vec<SkillInfo> {
            vec![
                serde_json::from_value(serde_json::json!({
                    "name":"research", "description":"Research", "digest":digest("one"),
                    "model_invocable":false,"user_invocable":true
                }))
                .unwrap(),
            ]
        }
        fn activate(&self, _: &str) -> Result<ActiveSkill> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            let mut info = self.catalog()[0].to_data();
            if self.stale {
                info.name = "other".into();
            }
            ActiveSkill::try_new(ActiveSkillData {
                resource_directory: None,
                info: SkillInfo::try_new(info)?,
                instructions: "Body".into(),
                allowed_tools: vec![],
                references: vec![],
            })
        }
        fn reference(&self, _: &str, _: &str) -> Result<String> {
            unreachable!()
        }
    }
    for stale in [false, true] {
        let source = Source {
            loads: AtomicUsize::new(0),
            stale,
        };
        assert!(source.activate_for("research", SkillOrigin::Model).is_err());
        assert_eq!(source.loads.load(Ordering::SeqCst), 0);
        assert_eq!(
            source.activate_for("research", SkillOrigin::User).is_ok(),
            !stale
        );
        assert_eq!(source.loads.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn default_reference_binding_rejects_stale_selection_before_and_after_loading() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Source {
        version: AtomicUsize,
        loads: AtomicUsize,
        change_on_read: bool,
    }
    impl SkillSource for Source {
        fn catalog(&self) -> Vec<SkillInfo> {
            vec![
                SkillInfo::try_new(SkillInfoData {
                    display_name: None,
                    name: "research".into(),
                    description: "Research".into(),
                    digest: digest(self.version.load(Ordering::SeqCst).to_string()),
                    model_invocable: true,
                    user_invocable: true,
                })
                .unwrap(),
            ]
        }
        fn activate(&self, _: &str) -> Result<ActiveSkill> {
            unreachable!()
        }
        fn reference(&self, _: &str, _: &str) -> Result<String> {
            self.loads.fetch_add(1, Ordering::SeqCst);
            if self.change_on_read {
                self.version.fetch_add(1, Ordering::SeqCst);
            }
            Ok("Reference".into())
        }
    }
    for change_on_read in [false, true] {
        let source = Source {
            version: 0.into(),
            loads: 0.into(),
            change_on_read,
        };
        assert!(
            source
                .reference_at("research", "guide.md", &digest("other"))
                .is_err()
        );
        assert_eq!(source.loads.load(Ordering::SeqCst), 0);
        assert_eq!(
            source
                .reference_at("research", "guide.md", &digest("0"))
                .is_ok(),
            !change_on_read
        );
        assert_eq!(source.loads.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn display_alias_reload_preserves_package_identity_and_rejects_invalid_metadata_atomically() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("research/SKILL.md");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = |display: &str, user: bool| {
        fs::write(&path, format!("---\nname: research\ndisplay-name: '{display}'\ndescription: Research\nuser-invocable: {user}\n---\nBODY")).unwrap();
    };
    write("調査 手順", true);
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let first = registry.catalog()[0].clone();
    assert_eq!(first.display_name.as_deref(), Some("調査 手順"));
    let selected = SkillCommand::try_new("/調査_手順 query")
        .unwrap()
        .resolve(&registry.catalog())
        .unwrap();
    assert_eq!(selected.names(), ["research"]);
    assert_eq!(
        registry
            .activate_for(&selected.names()[0], SkillOrigin::User)
            .unwrap()
            .info,
        first
    );
    let revision = registry.revision().unwrap();
    write("Café Notes", true);
    assert!(registry.activate("research").is_err());
    assert_eq!(registry.reload().unwrap(), revision + 1);
    assert!(
        SkillCommand::try_new("/調査-手順")
            .unwrap()
            .resolve(&registry.catalog())
            .is_err()
    );
    let second = registry.catalog()[0].clone();
    assert_ne!(first.digest, second.digest);
    assert_eq!(second.name, "research");
    assert_eq!(
        SkillCommand::try_new("/CAFÉ_notes")
            .unwrap()
            .resolve(&registry.catalog())
            .unwrap()
            .names(),
        ["research"]
    );
    write("---", true);
    assert!(ParsedSkill::try_new(&fs::read_to_string(&path).unwrap()).is_err());
    assert!(registry.reload().is_err());
    assert_eq!(registry.revision().unwrap(), revision + 1);
    assert_eq!(registry.catalog(), [second]);
    assert!(registry.activate("research").is_err());
    write("Café Notes", false);
    registry.reload().unwrap();
    assert!(
        SkillCommand::try_new("/café-notes")
            .unwrap()
            .resolve(&registry.catalog())
            .is_err()
    );
    assert!(
        SkillCommand::try_new("/research")
            .unwrap()
            .resolve(&registry.catalog())
            .is_err()
    );
}
