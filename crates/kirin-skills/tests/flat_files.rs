use kirin_core::SkillSource;
use kirin_skills::SkillRegistry;
use std::{fs, path::Path};

fn write(path: &Path, name: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!("---\nname: {name}\ndescription: Research\n---\nResearch carefully"),
    )
    .unwrap();
}

#[test]
fn flat_names_come_from_frontmatter_and_references_are_scoped_to_the_root() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("arbitrary.filename.md"), "research");
    write(&root.path().join("SKILL.md"), "summarize");
    write(&root.path().join("bundle/SKILL.md"), "bundle");
    fs::create_dir_all(root.path().join("references/nested")).unwrap();
    fs::write(
        root.path().join("references/nested/guide.txt"),
        "Shared guide",
    )
    .unwrap();
    fs::write(root.path().join("ignored.txt"), "not a skill").unwrap();
    fs::write(root.path().join("ignored.MD"), "not a skill").unwrap();
    write(&root.path().join("nested/ignored.md"), "nested");
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    assert_eq!(registry.catalog().len(), 3);
    for name in ["research", "summarize"] {
        let skill = registry.activate(name).unwrap();
        assert_eq!(skill.instructions, "Research carefully");
        assert_eq!(skill.references, ["references/nested/guide.txt"]);
        assert_eq!(
            registry
                .reference(name, "references/nested/guide.txt")
                .unwrap(),
            "Shared guide"
        );
        assert!(registry.reference(name, "../bundle/SKILL.md").is_err());
    }
    assert!(registry.activate("bundle").unwrap().references.is_empty());
    let original = registry.catalog();
    fs::write(
        root.path().join("references/nested/guide.txt"),
        "Edited guide",
    )
    .unwrap();
    assert!(registry.activate("research").is_err());
    assert!(registry.activate("summarize").is_err());
    assert!(registry.activate("bundle").is_ok());
    assert_eq!(registry.reload().unwrap(), 2);
    let next = registry.catalog();
    assert_eq!(original[0], next[0]); // bundle is independent of root references
    assert_ne!(original[1].digest, next[1].digest);
    assert_ne!(original[2].digest, next[2].digest);
    assert!(
        registry
            .reference_at(
                "research",
                "references/nested/guide.txt",
                &original[1].digest
            )
            .is_err()
    );
    assert_eq!(
        registry
            .reference_at("research", "references/nested/guide.txt", &next[1].digest)
            .unwrap(),
        "Edited guide"
    );
}

#[test]
fn renamed_flat_files_and_format_migrations_publish_new_locators() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first.md");
    let second = root.path().join("second.md");
    let bundle = root.path().join("research/SKILL.md");
    write(&first, "research");
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let original = registry.catalog();
    fs::rename(first, &second).unwrap();
    assert!(registry.activate("research").is_err());
    assert_eq!(registry.reload().unwrap(), 2);
    assert_eq!(registry.catalog(), original);
    assert!(registry.activate("research").is_ok());
    fs::create_dir_all(bundle.parent().unwrap()).unwrap();
    fs::rename(second, bundle).unwrap();
    assert!(registry.activate("research").is_err());
    assert_eq!(registry.reload().unwrap(), 3);
    assert_eq!(registry.catalog(), original);
    assert!(registry.activate("research").is_ok());
    assert_eq!(registry.reload().unwrap(), 3);
}

#[test]
fn duplicates_and_invalid_flat_edits_retain_the_last_complete_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("one.md");
    write(&first, "research");
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let original = registry.catalog();
    for duplicate in [
        root.path().join("two.md"),
        root.path().join("research/SKILL.md"),
    ] {
        write(&duplicate, "research");
        assert!(registry.reload().is_err());
        assert_eq!(registry.revision().unwrap(), 1);
        assert_eq!(registry.catalog(), original);
        fs::remove_file(duplicate).unwrap();
    }
    for invalid in [b"not a skill".to_vec(), vec![255], vec![b'x'; 24_001]] {
        fs::write(&first, invalid).unwrap();
        assert!(registry.reload().is_err());
        assert!(registry.activate("research").is_err());
        assert_eq!(registry.revision().unwrap(), 1);
        assert_eq!(registry.catalog(), original);
    }
    write(&first, "research");
    assert_eq!(registry.reload().unwrap(), 1);
    assert!(registry.activate("research").is_ok());
}

#[cfg(unix)]
#[test]
fn flat_symlinks_and_redirected_shared_references_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(&outside.path().join("external.md"), "research");
    let flat = root.path().join("flat.md");
    std::os::unix::fs::symlink(outside.path().join("external.md"), &flat).unwrap();
    assert!(SkillRegistry::discover(&[root.path().into()]).is_err());
    fs::remove_file(&flat).unwrap();
    write(&flat, "research");
    fs::create_dir(root.path().join("references")).unwrap();
    fs::write(root.path().join("references/guide.txt"), "Local").unwrap();
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    fs::remove_dir_all(root.path().join("references")).unwrap();
    fs::write(outside.path().join("guide.txt"), "External").unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("references")).unwrap();
    assert!(registry.reload().is_err());
    assert!(registry.activate("research").is_err());
    assert!(
        registry
            .reference("research", "references/guide.txt")
            .is_err()
    );
}

#[test]
fn flat_reference_limits_and_duplicate_roots_fail_before_publication() {
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    write(&root.path().join("one.md"), "research");
    write(&other.path().join("different.md"), "research");
    assert!(SkillRegistry::discover(&[root.path().into(), other.path().into()]).is_err());
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let refs = root.path().join("references");
    fs::create_dir(&refs).unwrap();
    for i in 0..16 {
        fs::write(refs.join(format!("{i}.txt")), "Guide").unwrap();
    }
    assert_eq!(registry.reload().unwrap(), 2);
    let valid = registry.catalog();
    fs::write(refs.join("extra.txt"), "Guide").unwrap();
    assert!(registry.reload().is_err());
    assert_eq!(registry.catalog(), valid);
    fs::remove_file(refs.join("extra.txt")).unwrap();
    fs::write(refs.join("0.txt"), vec![b'x'; 32_001]).unwrap();
    assert!(registry.reload().is_err());
    assert!(registry.activate("research").is_err());
    assert_eq!(registry.catalog(), valid);
    fs::remove_dir_all(&refs).unwrap();
    fs::create_dir_all(refs.join("1/2/3/4/5/6/7/8/9")).unwrap();
    assert!(registry.reload().is_err());
    assert_eq!(registry.revision().unwrap(), 2);
    assert_eq!(registry.catalog(), valid);
}

#[cfg(unix)]
#[test]
fn dangling_bundle_instruction_links_are_not_treated_as_absent() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("research")).unwrap();
    std::os::unix::fs::symlink("missing", root.path().join("research/SKILL.md")).unwrap();
    assert!(SkillRegistry::discover(&[root.path().into()]).is_err());
}

#[cfg(unix)]
#[test]
fn dangling_bundle_reference_links_reject_reload_and_retain_the_snapshot() {
    let root = tempfile::tempdir().unwrap();
    write(&root.path().join("research/SKILL.md"), "research");
    let registry = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let original = registry.catalog();
    let references = root.path().join("research/references");
    std::os::unix::fs::symlink("missing", &references).unwrap();
    assert!(registry.reload().is_err());
    assert_eq!(registry.catalog(), original);
    assert_eq!(registry.revision().unwrap(), 1);
    fs::remove_file(references).unwrap();
    assert_eq!(registry.reload().unwrap(), 1);
    assert!(registry.activate("research").is_ok());
}
