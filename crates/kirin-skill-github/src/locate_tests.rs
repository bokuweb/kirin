use super::*;

fn set_paths(fixture: &Fixture, paths: &[(&str, &str, &str)]) {
    fixture.data.lock().unwrap().trees.insert(
        address(0).commit().into(),
        json!({"sha":"c".repeat(40),"truncated":false,"tree":paths.iter().map(|(path,mode,kind)|
            json!({"path":path,"mode":mode,"type":kind,"sha":"a".repeat(40),"size":20})
        ).collect::<Vec<_>>()}),
    );
}

#[tokio::test]
async fn locate_uses_named_directory_then_single_generic_or_single_root_at_same_commit() {
    let fixture = Fixture::start().await;
    let root = GitHubSkill::try_new("owner/repo", "", address(0).commit()).unwrap();
    for (paths, expected) in [
        (
            vec!["other/SKILL.md", "deep/skills/research/SKILL.md"],
            Some("deep/skills/research"),
        ),
        (vec!["skills/SKILL.md"], Some("skills")),
        (vec![".agents/skills/SKILL.md"], Some(".agents/skills")),
        (vec![".claude/skills/SKILL.md"], Some(".claude/skills")),
        (vec!["SKILL.md"], Some("")),
        (vec!["skills/other/SKILL.md"], None),
        (vec!["SKILL.md", "other/SKILL.md"], None),
        (vec!["skills/SKILL.md", "other/SKILL.md"], None),
    ] {
        let paths: Vec<_> = paths.into_iter().map(|p| (p, "100644", "blob")).collect();
        set_paths(&fixture, &paths);
        let located = fixture
            .source
            .locate_skill(&root, "research", CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            located.as_ref().map(GitHubSkill::path),
            expected,
            "{paths:?}"
        );
        if let Some(located) = located {
            assert_eq!(located.commit(), root.commit());
        }
    }
    assert!(
        fixture
            .data
            .lock()
            .unwrap()
            .requests
            .iter()
            .all(|(p, _, _)| p.contains("/git/trees/"))
    );
}

#[tokio::test]
async fn locate_rejects_bad_inputs_trees_and_link_ancestors_without_returning_a_target() {
    let fixture = Fixture::start().await;
    let root = GitHubSkill::try_new("owner/repo", "", address(0).commit()).unwrap();
    for slug in ["", "..", "a/b", "a\\b", "research\n"] {
        assert!(matches!(
            fixture
                .source
                .locate_skill(&root, slug, CancellationToken::new())
                .await,
            Err(Error::Invalid(_))
        ));
    }
    assert!(fixture.data.lock().unwrap().requests.is_empty());
    set_paths(
        &fixture,
        &[
            ("linked", "120000", "blob"),
            ("linked/research/SKILL.md", "100644", "blob"),
        ],
    );
    assert!(matches!(
        fixture
            .source
            .locate_skill(&root, "research", CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
    set_paths(&fixture, &[("research/SKILL.md", "120000", "blob")]);
    assert!(
        fixture
            .source
            .locate_skill(&root, "research", CancellationToken::new())
            .await
            .unwrap()
            .is_none()
    );
    set_paths(&fixture, &[("research/SKILL.md", "100644", "blob")]);
    fixture
        .data
        .lock()
        .unwrap()
        .trees
        .get_mut(address(0).commit())
        .unwrap()["truncated"] = json!(true);
    assert!(matches!(
        fixture
            .source
            .locate_skill(&root, "research", CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
}

#[tokio::test]
async fn optional_fetch_distinguishes_a_missing_skill_from_malformed_bytes_and_cancellation() {
    let fixture = Fixture::start().await;
    let missing = GitHubSkill::try_new("owner/repo", "absent", address(0).commit()).unwrap();
    assert!(
        fixture
            .source
            .fetch_if_present(&missing, CancellationToken::new())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        fixture
            .source
            .fetch_if_present(&address(0), CancellationToken::new())
            .await
            .unwrap()
            .is_some()
    );
    fixture.data.lock().unwrap().corrupt = true;
    assert!(matches!(
        fixture
            .source
            .fetch_if_present(&address(0), CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let before = fixture.data.lock().unwrap().requests.len();
    assert!(matches!(
        fixture
            .source
            .fetch_if_present(&missing, cancel.clone())
            .await,
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        fixture
            .source
            .locate_skill(&missing, "research", cancel)
            .await,
        Err(Error::Cancelled)
    ));
    assert_eq!(fixture.data.lock().unwrap().requests.len(), before);
}
