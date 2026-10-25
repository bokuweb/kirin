use super::*;

pub(super) fn add_skill(fixture: &Fixture, version: u8, path: &str, source: &str) {
    let bytes = source.as_bytes().to_vec();
    let mut data = fixture.data.lock().unwrap();
    data.blobs.insert(blob(&bytes), bytes.clone());
    data.trees.get_mut(address(version).commit()).unwrap()["tree"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "path":format!("{path}/SKILL.md"), "type":"blob", "mode":"100644",
            "sha":blob(&bytes), "size":bytes.len()
        }));
}
pub(super) fn skill(name: &str, description: &str, tags: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n{tags}\n---\nInstructions")
}

#[tokio::test]
async fn catalog_lists_immediate_visible_skills_and_searches_joined_metadata() {
    let fixture = Fixture::start().await;
    for path in [
        "skills/.hidden",
        "skills/_private",
        "skills/deep/nested",
        "other",
    ] {
        add_skill(&fixture, 0, path, &skill("hidden", "Excluded", ""));
    }
    add_skill(
        &fixture,
        0,
        "skills/analyze",
        &skill(
            "analyze",
            "日本語 Analysis",
            "tags: [fallback]\nmetadata:\n  hermes:\n    tags: [Data, Science]",
        ),
    );
    let root = GitHubSkill::try_new("owner/repo", "skills", address(0).commit()).unwrap();
    let catalog = fixture
        .source
        .catalog(&root, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(catalog.address().path(), "skills");
    assert_eq!(
        catalog
            .entries()
            .iter()
            .map(|e| e.name())
            .collect::<Vec<_>>(),
        ["research", "analyze"]
    );
    for (query, expected) in [
        ("", vec!["research", "analyze"]),
        ("ANALYSIS data", vec!["analyze"]),
        ("日本語", vec!["analyze"]),
        ("data science", vec!["analyze"]),
        ("fallback", vec![]),
    ] {
        let query = SkillQuery::try_new(query, 10).unwrap();
        assert_eq!(
            catalog
                .search(&query)
                .iter()
                .map(|e| e.name())
                .collect::<Vec<_>>(),
            expected
        );
    }
    assert_eq!(
        catalog.search(&SkillQuery::try_new("", 1).unwrap()).len(),
        1
    );
    assert_eq!(catalog.entries()[1].tags(), ["Data", "Science"]);
    assert_eq!(catalog.entries()[1].address().path(), "skills/analyze");
    let encoded = serde_json::to_value(&catalog).unwrap();
    assert_eq!(
        encoded["entries"][0]["address"]["commit"],
        address(0).commit()
    );
}

#[tokio::test]
async fn catalog_reference_is_resolved_once_and_selected_fetch_remains_pinned() {
    let fixture = Fixture::start().await;
    fixture.data.lock().unwrap().advance_head = true;
    let request = GitHubSkillRef::try_new("owner/repo", "skills", None).unwrap();
    let catalog = fixture
        .source
        .catalog_ref(&request, CancellationToken::new())
        .await
        .unwrap();
    let fetched = fixture
        .source
        .fetch(catalog.entries()[0].address(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(fetched.files(), &content(0));
    assert_eq!(catalog.address().commit(), address(0).commit());
    assert_eq!(
        fixture
            .data
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r.0.starts_with("/repos/owner/repo/commits"))
            .count(),
        1
    );
}

#[tokio::test]
async fn catalog_rejects_bad_metadata_and_integrity_without_partial_results() {
    for fault in 0..8 {
        let fixture = Fixture::start().await;
        add_skill(
            &fixture,
            0,
            "skills/bad",
            &skill("bad", "Valid", "tags: [one]"),
        );
        {
            let mut data = fixture.data.lock().unwrap();
            match fault {
                0 => data.corrupt = true,
                1 => data.missing = true,
                2 => data.trees.get_mut(address(0).commit()).unwrap()["truncated"] = json!(true),
                3 => {
                    let tree = data.trees.get_mut(address(0).commit()).unwrap()["tree"]
                        .as_array_mut()
                        .unwrap();
                    tree.push(tree.last().unwrap().clone());
                }
                4 => {
                    data.trees.get_mut(address(0).commit()).unwrap()["tree"]
                        .as_array_mut()
                        .unwrap()
                        .last_mut()
                        .unwrap()["mode"] = json!("120000")
                }
                _ => {}
            }
        }
        if fault >= 5 {
            let source = match fault {
                5 => skill("INVALID", "Valid", ""),
                6 => skill("bad", "Valid", "tags: [1]"),
                _ => "---\nname: bad\ndescription: Valid\n---\n".into(),
            };
            fixture
                .data
                .lock()
                .unwrap()
                .trees
                .get_mut(address(0).commit())
                .unwrap()["tree"]
                .as_array_mut()
                .unwrap()
                .pop();
            add_skill(&fixture, 0, "skills/bad", &source);
        }
        let root = GitHubSkill::try_new("owner/repo", "skills", address(0).commit()).unwrap();
        let error = fixture
            .source
            .catalog(&root, CancellationToken::new())
            .await
            .unwrap_err();
        if fault == 1 {
            assert!(matches!(&error, Error::Adapter(message) if message == "GitHub HTTP 404"));
        } else {
            assert!(matches!(error, Error::Integrity), "fault {fault}: {error}");
        }
        assert!(!error.to_string().contains("test-secret"));
    }
}

#[tokio::test]
async fn cancelled_catalog_does_not_resolve_or_request() {
    let fixture = Fixture::start().await;
    let token = CancellationToken::new();
    token.cancel();
    let request = GitHubSkillRef::try_new("owner/repo", "", None).unwrap();
    assert!(matches!(
        fixture.source.catalog_ref(&request, token).await,
        Err(Error::Cancelled)
    ));
    assert!(fixture.data.lock().unwrap().requests.is_empty());
}

#[test]
fn catalog_query_rejects_invalid_input_at_construction() {
    for (query, limit) in [
        ("ok", 0),
        ("ok", 101),
        ("bad\0query", 10),
        (&"a".repeat(1025), 10),
    ] {
        assert!(SkillQuery::try_new(query, limit).is_err());
    }
}

#[tokio::test]
async fn catalog_cancellation_and_deadline_cover_reference_resolution() {
    let mut fixture = Fixture::start().await;
    fixture.data.lock().unwrap().delay = true;
    let request = GitHubSkillRef::try_new("owner/repo", "skills", None).unwrap();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let read = fixture.source.catalog_ref(&request, cancel);
    let interrupt = async {
        while fixture.data.lock().unwrap().requests.is_empty() {
            tokio::task::yield_now().await;
        }
        trigger.cancel();
    };
    let (result, ()) = tokio::join!(read, interrupt);
    assert!(matches!(result, Err(Error::Cancelled)));
    fixture.source.deadline = Duration::from_millis(20);
    assert!(
        matches!(fixture.source.catalog_ref(&request, CancellationToken::new()).await,
        Err(Error::Adapter(message)) if message == "GitHub catalog deadline exceeded")
    );
    assert!(
        fixture
            .data
            .lock()
            .unwrap()
            .requests
            .iter()
            .all(|r| r.0.starts_with("/repos/owner/repo/commits"))
    );
}

#[tokio::test]
async fn catalog_cancellation_and_deadline_cover_metadata_reads() {
    let mut fixture = Fixture::start().await;
    fixture.data.lock().unwrap().blob_gate = Some(Arc::new(tokio::sync::Notify::new()));
    let root = GitHubSkill::try_new("owner/repo", "skills", address(0).commit()).unwrap();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let read = fixture.source.catalog(&root, cancel);
    let interrupt = async {
        while !fixture
            .data
            .lock()
            .unwrap()
            .requests
            .iter()
            .any(|r| r.0.contains("/git/blobs/"))
        {
            tokio::task::yield_now().await;
        }
        trigger.cancel();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(read, interrupt)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    fixture.source.deadline = Duration::from_millis(20);
    assert!(
        matches!(fixture.source.catalog(&root, CancellationToken::new()).await,
        Err(Error::Adapter(message)) if message == "GitHub catalog deadline exceeded")
    );
}

#[tokio::test]
async fn root_catalog_ignores_its_own_skill_and_preserves_duplicate_names_at_distinct_paths() {
    let fixture = Fixture::start().await;
    add_skill(&fixture, 0, "first", &skill("same", "One", ""));
    add_skill(&fixture, 0, "second", &skill("same", "Two", ""));
    {
        let mut data = fixture.data.lock().unwrap();
        data.trees.get_mut(address(0).commit()).unwrap()["tree"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "path":"SKILL.md", "type":"blob", "mode":"100644", "sha":"a".repeat(40), "size":5
            }));
    }
    let root = GitHubSkill::try_new("owner/repo", "", address(0).commit()).unwrap();
    let catalog = fixture
        .source
        .catalog(&root, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        catalog
            .entries()
            .iter()
            .map(|e| (e.name(), e.address().path()))
            .collect::<Vec<_>>(),
        [("same", "first"), ("same", "second")]
    );
    let empty = GitHubSkill::try_new("owner/repo", "absent", address(0).commit()).unwrap();
    assert!(
        fixture
            .source
            .catalog(&empty, CancellationToken::new())
            .await
            .unwrap()
            .entries()
            .is_empty()
    );
}

#[test]
fn catalog_instances_validate_membership_and_metadata_before_creation() {
    let root = GitHubSkill::try_new("owner/repo", "skills", address(0).commit()).unwrap();
    let good = GitHubCatalogEntry::try_new(address(0), &skill("research", "Research", "")).unwrap();
    assert!(GitHubCatalog::try_new(root.clone(), vec![good.clone(), good.clone()]).is_err());
    assert!(
        GitHubCatalog::try_new(
            root.clone(),
            vec![
                GitHubCatalogEntry::try_new(address(1), &skill("research", "Research", ""))
                    .unwrap()
            ]
        )
        .is_err()
    );
    for path in [
        "research",
        "skills/deep/research",
        "skills/_private",
        "skills/.hidden",
        "skills",
    ] {
        let entry = GitHubCatalogEntry::try_new(
            GitHubSkill::try_new("owner/repo", path, address(0).commit()).unwrap(),
            &skill("research", "Research", ""),
        )
        .unwrap();
        assert!(
            GitHubCatalog::try_new(root.clone(), vec![entry]).is_err(),
            "{path}"
        );
    }
    assert!(GitHubCatalog::try_new(root, vec![good; 257]).is_err());
    for tags in [
        "tags: invalid",
        "tags: [null]",
        "tags: ['']",
        "metadata: {hermes: {tags: [false]}}",
    ] {
        assert!(
            GitHubCatalogEntry::try_new(address(0), &skill("research", "Research", tags)).is_err(),
            "{tags}"
        );
    }
}

#[tokio::test]
async fn shared_hermes_catalog_queries_cross_the_real_http_boundary() {
    let cases: Value =
        serde_json::from_str(include_str!("../fixtures/catalog_cases.json")).unwrap();
    let fixture = Fixture::start().await;
    fixture
        .data
        .lock()
        .unwrap()
        .trees
        .get_mut(address(0).commit())
        .unwrap()["tree"] = json!([]);
    for row in cases["skills"].as_array().unwrap() {
        add_skill(
            &fixture,
            0,
            row["path"].as_str().unwrap(),
            row["source"].as_str().unwrap(),
        );
    }
    let root = GitHubSkill::try_new(
        "owner/repo",
        cases["scope"].as_str().unwrap(),
        address(0).commit(),
    )
    .unwrap();
    let catalog = fixture
        .source
        .catalog(&root, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        json!(
            catalog
                .entries()
                .iter()
                .map(|entry| entry.address().path())
                .collect::<Vec<_>>()
        ),
        cases["listed"]
    );
    for query in cases["queries"].as_array().unwrap() {
        let checked = SkillQuery::try_new(
            query["text"].as_str().unwrap(),
            query["limit"].as_u64().unwrap() as usize,
        )
        .unwrap();
        assert_eq!(
            json!(
                catalog
                    .search(&checked)
                    .iter()
                    .map(|entry| entry.address().path())
                    .collect::<Vec<_>>()
            ),
            query["expected"],
            "{query}"
        );
    }
}

#[tokio::test]
async fn catalog_limits_are_enforced_before_any_metadata_download() {
    for fault in 0..4 {
        let fixture = Fixture::start().await;
        {
            let mut data = fixture.data.lock().unwrap();
            let tree = data.trees.get_mut(address(0).commit()).unwrap()["tree"]
                .as_array_mut()
                .unwrap();
            if fault < 3 {
                let count = if fault == 0 { 257 } else { 84 };
                let size = if fault == 1 { 24_001 } else { 24_000 };
                *tree = (0..count).map(|i| json!({"path":format!("skills/skill-{i}/SKILL.md"),"type":"blob","mode":"100644","sha":"a".repeat(40),"size":size})).collect();
            } else {
                tree.push(json!({"path":"skills", "type":"blob", "mode":"120000", "sha":"a".repeat(40), "size":5}));
            }
        }
        let root = GitHubSkill::try_new("owner/repo", "skills", address(0).commit()).unwrap();
        assert!(
            matches!(
                fixture
                    .source
                    .catalog(&root, CancellationToken::new())
                    .await,
                Err(Error::Integrity)
            ),
            "{fault}"
        );
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
    }
}

#[derive(Debug, Clone)]
enum Command {
    MoveHead(u8),
    Observe,
    Search(usize, bool),
    Fetch(usize),
    Cancel,
    RejectQuery,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn catalog_histories_preserve_snapshot_identity(commands in prop::collection::vec(prop_oneof![
        (0u8..3).prop_map(Command::MoveHead), Just(Command::Observe),
        (0usize..16, any::<bool>()).prop_map(|(slot, hit)| Command::Search(slot, hit)),
        (0usize..16).prop_map(Command::Fetch), Just(Command::Cancel), Just(Command::RejectQuery)
    ], 1..17)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let fixture = Fixture::start().await;
            let request = GitHubSkillRef::try_new("owner/repo", "skills", None).unwrap();
            let mut head = 0u8;
            let mut expected_versions = vec![0u8];
            let mut snapshots = vec![fixture.source.catalog_ref(&request, CancellationToken::new()).await.unwrap()];
            for (step, command) in commands.iter().enumerate() {
                match command {
                    Command::MoveHead(version) => {
                        head = *version;
                        fixture.data.lock().unwrap().head = Some(json!([{"sha":format!("{head:040x}")}]))
                    }
                    Command::Observe => {
                        let catalog = fixture.source.catalog_ref(&request, CancellationToken::new()).await.unwrap();
                        prop_assert_eq!(catalog.address().commit(), format!("{head:040x}"), "step {} {:?}", step, command);
                        expected_versions.push(head);
                        snapshots.push(catalog);
                    }
                    Command::Search(slot, hit) if !snapshots.is_empty() => {
                        let index = slot % snapshots.len();
                        let query = SkillQuery::try_new(if *hit { "RESEARCH" } else { "absent" }, 10).unwrap();
                        let entries = snapshots[index].search(&query);
                        prop_assert_eq!(entries.len(), usize::from(*hit), "step {} {:?}", step, command);
                        if *hit {
                            prop_assert_eq!(entries[0].address().commit(), format!("{:040x}", expected_versions[index]));
                        }
                    }
                    Command::Fetch(slot) if !snapshots.is_empty() => {
                        let index = slot % snapshots.len();
                        let package = fixture.source.fetch(snapshots[index].entries()[0].address(), CancellationToken::new()).await.unwrap();
                        let version = if expected_versions[index] == 1 { 1 } else { 0 };
                        prop_assert_eq!(&package.files()["assets/raw.bin"], &vec![0,255,version], "step {} {:?}", step, command);
                        let expected_commit = format!("{:040x}", expected_versions[index]);
                        prop_assert_eq!(package.revision(), Some(expected_commit.as_str()));
                    }
                    Command::Cancel => {
                        let before = fixture.data.lock().unwrap().requests.len();
                        let cancel = CancellationToken::new(); cancel.cancel();
                        prop_assert!(matches!(fixture.source.catalog_ref(&request, cancel).await, Err(Error::Cancelled)));
                        prop_assert_eq!(fixture.data.lock().unwrap().requests.len(), before);
                    }
                    Command::RejectQuery => prop_assert!(SkillQuery::try_new("x", 0).is_err()),
                    _ => {}
                }
                for (snapshot, version) in snapshots.iter().zip(&expected_versions) {
                    prop_assert_eq!(snapshot.address().commit(), format!("{version:040x}"), "step {} {:?}", step, command);
                    prop_assert_eq!(snapshot.entries().len(), 1);
                    prop_assert_eq!(snapshot.entries()[0].name(), "research");
                }
            }
            Ok(())
        })?;
    }
}
