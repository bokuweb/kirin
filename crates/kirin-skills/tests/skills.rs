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
