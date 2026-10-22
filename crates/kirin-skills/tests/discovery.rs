use kirin_core::SkillSource;
use kirin_skills::{SkillDiscovery, SkillDiscoveryData, SkillLayer, SkillLayers};
use std::{fs, path::Path, sync::Arc};

fn data(root: &Path) -> SkillDiscoveryData {
    SkillDiscoveryData {
        cwd: root.join("project/nested"),
        required_roots: vec![],
        optional_roots: vec![root.join("custom")],
        include_default_roots: true,
        kirin_home: Some(root.join("home/.kirin")),
        agents_home: Some(root.join("home/.agents")),
        bundled_root: Some(root.join("bundled")),
    }
}
fn setup(root: &Path) {
    fs::create_dir_all(root.join("project/nested")).unwrap();
    // Worktrees use a .git file, ordinary checkouts a directory.
    fs::write(root.join("project/.git"), "gitdir: elsewhere").unwrap();
}
fn write(root: &Path, body: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(
        root.join("research.md"),
        format!("---\nname: research\ndescription: Research\n---\n{body}"),
    )
    .unwrap();
}

#[test]
fn ranked_defaults_fall_back_without_rejecting_cross_category_duplicates() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    setup(root);
    let paths = [
        "project/.kirin/skills",
        "project/.agents/skills",
        "custom",
        "home/.kirin/skills",
        "home/.agents/skills",
        "bundled",
    ]
    .map(|p| root.join(p));
    for (i, path) in paths.iter().enumerate() {
        write(path, &format!("Body {i}"));
    }
    let discovery = SkillDiscovery::try_new(data(root)).unwrap();
    assert_eq!(
        discovery.project_root(),
        fs::canonicalize(root.join("project")).unwrap()
    );
    let layers = SkillLayers::try_new(0).unwrap();
    let mut guards = vec![];
    for directory in discovery.directories() {
        guards.push(
            layers
                .register_source(
                    SkillLayer::default(),
                    directory.name(),
                    directory.rank(),
                    Arc::new(directory.registry().clone()),
                )
                .unwrap(),
        );
    }
    let view = layers.view(SkillLayer::default());
    for (i, path) in paths.iter().enumerate() {
        view.refresh().unwrap();
        assert_eq!(view.catalog().len(), 1);
        assert_eq!(
            view.activate("research").unwrap().instructions,
            format!("Body {i}")
        );
        fs::remove_dir_all(path).unwrap();
    }
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
    // All default directories remain optional and can reappear after startup.
    write(&paths[0], "Recreated");
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "Recreated");
    drop(guards);
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
}

#[test]
fn nearest_git_boundary_and_no_git_fallback_are_explicit() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    fs::create_dir(temp.path().join("project/nested/.git")).unwrap();
    let discovery = SkillDiscovery::try_new(data(temp.path())).unwrap();
    assert_eq!(
        discovery.project_root(),
        fs::canonicalize(temp.path().join("project/nested")).unwrap()
    );
    fs::remove_dir(temp.path().join("project/nested/.git")).unwrap();
    fs::remove_file(temp.path().join("project/.git")).unwrap();
    let discovery = SkillDiscovery::try_new(data(temp.path())).unwrap();
    assert_eq!(
        discovery.project_root(),
        fs::canonicalize(temp.path().join("project/nested")).unwrap()
    );
}

#[test]
fn disabling_defaults_keeps_explicit_bundle_and_custom_roots() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    // Invalid defaults are not read when discovery is isolated.
    fs::create_dir_all(temp.path().join("project/.kirin/skills")).unwrap();
    fs::write(
        temp.path().join("project/.kirin/skills/broken.md"),
        "broken",
    )
    .unwrap();
    let mut input = data(temp.path());
    input.include_default_roots = false;
    let discovery = SkillDiscovery::try_new(input).unwrap();
    assert_eq!(
        discovery
            .directories()
            .iter()
            .map(|d| (d.name(), d.rank()))
            .collect::<Vec<_>>(),
        [("custom", 300.), ("bundled", 600.)]
    );
}

#[test]
fn only_user_kirin_root_skips_system_packages_and_custom_duplicates_still_fail() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let user = temp.path().join("home/.kirin/skills/.system");
    fs::create_dir_all(&user).unwrap();
    fs::write(user.join("SKILL.md"), "invalid").unwrap();
    assert!(SkillDiscovery::try_new(data(temp.path())).is_ok());
    let custom = temp.path().join("custom");
    write(&custom, "first");
    fs::create_dir(custom.join(".system")).unwrap();
    fs::write(custom.join(".system/SKILL.md"), "invalid").unwrap();
    assert!(SkillDiscovery::try_new(data(temp.path())).is_err());
    fs::remove_dir_all(custom.join(".system")).unwrap();
    write(&temp.path().join("another"), "second");
    let mut input = data(temp.path());
    input.optional_roots.push(temp.path().join("another"));
    assert!(SkillDiscovery::try_new(input).is_err());
}

#[test]
fn configuration_admission_rejects_invalid_paths_and_root_counts() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let mut input = data(temp.path());
    input.cwd = temp.path().join("missing");
    assert!(SkillDiscovery::try_new(input).is_err());
    let mut input = data(temp.path());
    input.kirin_home = Some("".into());
    assert!(SkillDiscovery::try_new(input).is_err());
    let mut input = data(temp.path());
    input.optional_roots = vec![temp.path().join("custom"); 65];
    assert!(SkillDiscovery::try_new(input).is_err());
    let mut input = data(temp.path());
    input.required_roots = vec![temp.path().join("absent")];
    assert!(SkillDiscovery::try_new(input).is_err());
    let mut input = data(temp.path());
    input.optional_roots = vec!["../escape".into()];
    assert!(SkillDiscovery::try_new(input).is_err());
}

#[test]
fn malformed_shadowed_sources_block_refresh_and_never_authorize_fallback() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let project = temp.path().join("project/.kirin/skills");
    let custom = temp.path().join("custom");
    write(&project, "project");
    write(&custom, "custom");
    let discovery = SkillDiscovery::try_new(data(temp.path())).unwrap();
    let layers = SkillLayers::try_new(0).unwrap();
    let guards = discovery
        .directories()
        .iter()
        .map(|d| {
            layers
                .register_source(
                    SkillLayer::default(),
                    d.name(),
                    d.rank(),
                    Arc::new(d.registry().clone()),
                )
                .unwrap()
        })
        .collect::<Vec<_>>();
    let view = layers.view(SkillLayer::default());
    view.refresh().unwrap();
    let before = view.catalog();
    fs::write(custom.join("research.md"), "invalid").unwrap();
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), before);
    assert_eq!(view.activate("research").unwrap().instructions, "project");
    write(&custom, "custom");
    fs::write(project.join("research.md"), "invalid").unwrap();
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), before);
    assert!(view.activate("research").is_err());
    write(&project, "project");
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "project");
    drop(guards);
}

#[test]
fn relative_custom_paths_and_lookup_projects_do_not_share_resolution_state() {
    let temp = tempfile::tempdir().unwrap();
    setup(temp.path());
    let mut first = data(temp.path());
    first.optional_roots = vec!["local-skills".into()];
    write(&first.cwd.join("local-skills"), "first");
    let first = SkillDiscovery::try_new(first).unwrap();
    let other = temp.path().join("other");
    fs::create_dir_all(other.join("nested")).unwrap();
    fs::create_dir(other.join(".git")).unwrap();
    let mut second = data(temp.path());
    second.cwd = other.join("nested");
    second.optional_roots = vec!["local-skills".into()];
    write(&second.cwd.join("local-skills"), "second");
    let second = SkillDiscovery::try_new(second).unwrap();
    assert_ne!(first.project_root(), second.project_root());
    for (discovery, expected) in [(&first, "first"), (&second, "second")] {
        let custom = discovery
            .directories()
            .iter()
            .find(|d| d.name() == "custom")
            .unwrap();
        custom.registry().refresh().unwrap();
        assert_eq!(
            custom.registry().activate("research").unwrap().instructions,
            expected
        );
    }
}
