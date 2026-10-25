use super::*;

fn tap(repository: &str, bucket: Option<&str>) -> GitHubTap {
    GitHubTap::try_new_ref(
        GitHubSkillRef::try_new(repository, "skills", None).unwrap(),
        bucket.map(str::to_owned),
    )
    .unwrap()
}

#[tokio::test]
async fn taps_merge_in_order_dedupe_identifiers_and_limit_after_matching() {
    let fixture = Fixture::start().await;
    fixture
        .data
        .lock()
        .unwrap()
        .repository_aliases
        .insert("nvidia/skills".into());
    let request = GitHubSearch::try_new(
        vec![
            tap("owner/repo", Some("first")),
            tap("owner/repo", Some("second")),
            tap("nvidia/skills", None),
        ],
        SkillQuery::try_new("", 2).unwrap(),
        None,
    )
    .unwrap();
    let report = fixture
        .source
        .search_taps(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.entries().len(), 2);
    assert_eq!(report.entries()[0].category(), Some("first"));
    assert_eq!(report.entries()[0].provider(), None);
    assert_eq!(report.entries()[1].provider(), Some("NVIDIA"));
    assert_eq!(report.observations().len(), 3);
    let commits = fixture
        .data
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|r| r.0.starts_with("/repos/owner/repo/commits"))
        .count();
    assert_eq!(
        commits, 1,
        "duplicate reference taps share their resolved commit"
    );
}

#[tokio::test]
async fn taps_filter_provider_before_io_and_report_failed_taps() {
    let fixture = Fixture::start().await;
    fixture
        .data
        .lock()
        .unwrap()
        .repository_aliases
        .insert("nvidia/skills".into());
    let request = GitHubSearch::try_new(
        vec![tap("owner/repo", None), tap("nvidia/skills", None)],
        SkillQuery::try_new("", 10).unwrap(),
        Some(" NVIDIA ".into()),
    )
    .unwrap();
    let report = fixture
        .source
        .search_taps(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.entries().len(), 1);
    assert!(
        fixture
            .data
            .lock()
            .unwrap()
            .requests
            .iter()
            .all(|r| r.0.starts_with("/repos/nvidia/skills/"))
    );
    let request = GitHubSearch::try_new(
        vec![tap("unavailable/repo", None), tap("owner/repo", None)],
        SkillQuery::try_new("", 1).unwrap(),
        None,
    )
    .unwrap();
    let report = fixture
        .source
        .search_taps(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.entries().len(), 1);
    let encoded = serde_json::to_value(report).unwrap();
    assert_eq!(encoded["observations"][0]["outcome"]["status"], "failed");
    assert_eq!(encoded["observations"][1]["outcome"]["status"], "observed");
    assert!(!encoded.to_string().contains("test-secret"));
}

#[test]
fn taps_validate_before_construction_and_deserialization() {
    let good = tap("owner/repo", Some("science"));
    assert!(GitHubSearch::try_new(vec![], SkillQuery::try_new("", 1).unwrap(), None).is_err());
    assert!(
        GitHubSearch::try_new(vec![good; 33], SkillQuery::try_new("", 1).unwrap(), None).is_err()
    );
    for bucket in ["", " ", "bad\ncategory", &"a".repeat(129)] {
        assert!(GitHubTap::try_new(address(0), Some(bucket.into())).is_err());
    }
    let json = json!({"revision":{"kind":"reference","address":{"repository":"owner/repo","path":"skills","reference":null}},"bucket":"bad\ncategory"});
    assert!(serde_json::from_value::<GitHubTap>(json).is_err());
}

fn sidecar(fixture: &Fixture, version: u8, bytes: &[u8]) {
    let mut data = fixture.data.lock().unwrap();
    data.blobs.insert(blob(bytes), bytes.to_vec());
    data.trees.get_mut(address(version).commit()).unwrap()["tree"].as_array_mut().unwrap().push(
        json!({"path":"skills.sh.json","type":"blob","mode":"100644","sha":blob(bytes),"size":bytes.len()})
    );
}

#[tokio::test]
async fn tap_categories_use_pinned_sidecar_name_then_directory_then_bucket() {
    let fixture = Fixture::start().await;
    super::catalog_tests::add_skill(
        &fixture,
        0,
        "skills/alias",
        &super::catalog_tests::skill("other", "Other", ""),
    );
    super::catalog_tests::add_skill(
        &fixture,
        0,
        "skills/automation",
        &super::catalog_tests::skill("automation", "Other", ""),
    );
    sidecar(&fixture, 0, br#"{"groupings":[{"title":"Tools","skills":["research"]},{"title":"Ignored","skills":["research"]},{"title":"Directory","skills":["alias"]},{"title":"","skills":["automation"]},{"title":"Ignored","skills":["automation"]}]}"#);
    let request = GitHubSearch::try_new(
        vec![tap("owner/repo", Some("fallback"))],
        SkillQuery::try_new("", 10).unwrap(),
        None,
    )
    .unwrap();
    let report = fixture
        .source
        .search_taps(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        report
            .entries()
            .iter()
            .map(|e| e.category())
            .collect::<Vec<_>>(),
        [Some("Tools"), Some("Directory"), Some("fallback")]
    );
    let requests = &fixture.data.lock().unwrap().requests;
    assert!(
        requests
            .iter()
            .all(|r| !r.0.contains("/contents/") && !r.0.contains("/raw/"))
    );
}

#[tokio::test]
async fn sidecar_integrity_failures_fail_only_their_tap_and_invalid_json_falls_back() {
    for fault in 0..6 {
        let fixture = Fixture::start().await;
        sidecar(&fixture, 0, b"invalid json");
        {
            let mut data = fixture.data.lock().unwrap();
            let tree = data.trees.get_mut(address(0).commit()).unwrap()["tree"]
                .as_array_mut()
                .unwrap();
            match fault {
                0 => (),
                1 => tree.last_mut().unwrap()["mode"] = json!("120000"),
                2 => {
                    let duplicate = tree.last().unwrap().clone();
                    tree.push(duplicate);
                }
                3 => tree.last_mut().unwrap()["size"] = json!(128_001),
                4 => tree.last_mut().unwrap()["sha"] = json!("f".repeat(40)),
                5 => {
                    data.blobs
                        .insert(blob(b"invalid json"), b"corrupt json".to_vec());
                }
                _ => unreachable!(),
            }
        }
        let request = GitHubSearch::try_new(
            vec![tap("owner/repo", Some("fallback"))],
            SkillQuery::try_new("", 10).unwrap(),
            None,
        )
        .unwrap();
        let report = fixture
            .source
            .search_taps(&request, CancellationToken::new())
            .await
            .unwrap();
        if fault == 0 {
            assert_eq!(report.entries()[0].category(), Some("fallback"));
        } else {
            assert!(report.entries().is_empty(), "fault {fault}");
            assert!(matches!(
                report.observations()[0].outcome(),
                TapOutcome::Failed
            ));
        }
    }
}

#[tokio::test]
async fn shared_hermes_tap_queries_cross_real_http_and_check_provider_pruning() {
    let catalog: Value =
        serde_json::from_str(include_str!("../fixtures/catalog_cases.json")).unwrap();
    let cases: Value = serde_json::from_str(include_str!("../fixtures/tap_cases.json")).unwrap();
    let fixture = Fixture::start().await;
    {
        let mut data = fixture.data.lock().unwrap();
        data.repository_aliases
            .extend(["nvidia/skills".into(), "openai/skills".into()]);
        data.trees.get_mut(address(0).commit()).unwrap()["tree"] = json!([]);
    }
    for row in catalog["skills"].as_array().unwrap() {
        super::catalog_tests::add_skill(
            &fixture,
            0,
            row["path"].as_str().unwrap(),
            row["source"].as_str().unwrap(),
        );
    }
    sidecar(&fixture, 0, &serde_json::to_vec(&cases["sidecar"]).unwrap());
    let taps = cases["taps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| tap(row["repo"].as_str().unwrap(), row["bucket"].as_str()))
        .collect::<Vec<_>>();
    for case in cases["queries"].as_array().unwrap() {
        fixture.data.lock().unwrap().requests.clear();
        let request = GitHubSearch::try_new(
            taps.clone(),
            SkillQuery::try_new(
                case["text"].as_str().unwrap(),
                case["limit"].as_u64().unwrap() as usize,
            )
            .unwrap(),
            Some(case["provider"].as_str().unwrap().to_owned()),
        )
        .unwrap();
        let report = fixture
            .source
            .search_taps(&request, CancellationToken::new())
            .await
            .unwrap();
        let projection: Vec<_> = report
            .entries()
            .iter()
            .map(|entry| {
                json!([
                    entry.address().repository(),
                    entry.address().path(),
                    entry.provider(),
                    entry.category()
                ])
            })
            .collect();
        assert_eq!(json!(projection), case["expected"], "{case}");
        assert_eq!(report.observations().len(), taps.len());
        let data = fixture.data.lock().unwrap();
        match case["provider"]
            .as_str()
            .unwrap()
            .trim()
            .to_lowercase()
            .as_str()
        {
            "unknown" => assert!(data.requests.is_empty()),
            provider @ ("nvidia" | "openai") => assert!(
                data.requests
                    .iter()
                    .all(|r| r.0.starts_with(&format!("/repos/{provider}/skills/")))
            ),
            _ => (),
        }
    }
}

#[tokio::test]
async fn tap_search_cancellation_and_deadline_never_return_partial_reports() {
    let mut fixture = Fixture::start().await;
    let request = GitHubSearch::try_new(
        vec![tap("unavailable/repo", None), tap("owner/repo", None)],
        SkillQuery::try_new("", 10).unwrap(),
        None,
    )
    .unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        fixture.source.search_taps(&request, cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(fixture.data.lock().unwrap().requests.is_empty());
    fixture.data.lock().unwrap().blob_gate = Some(Arc::new(tokio::sync::Notify::new()));
    let cancel = CancellationToken::new();
    let search = fixture.source.search_taps(&request, cancel.clone());
    let stop = async {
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
        cancel.cancel();
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(search, stop) })
            .await
            .unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    fixture.source.deadline = Duration::from_millis(20);
    assert!(
        matches!(fixture.source.search_taps(&request, CancellationToken::new()).await, Err(Error::Adapter(message)) if message == "GitHub tap search deadline exceeded")
    );
}

#[test]
fn tap_roundtrip_and_provider_validation_preserve_checked_instances() {
    for tap in [
        tap("Owner/Repo", Some("science")),
        GitHubTap::try_new(address(0), None).unwrap(),
    ] {
        let encoded = serde_json::to_value(&tap).unwrap();
        let decoded: GitHubTap = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), encoded);
    }
    for provider in ["bad\nprovider".to_owned(), "a".repeat(129)] {
        assert!(
            GitHubSearch::try_new(
                vec![tap("owner/repo", None)],
                SkillQuery::try_new("", 1).unwrap(),
                Some(provider)
            )
            .is_err()
        );
    }
    for revision in [
        json!({"kind":"reference", "address":{"repository":"owner/repo","path":"../escape","reference":null}}),
        json!({"kind":"commit", "address":{"repository":"owner/repo","path":"skills","commit":"main"}}),
        json!({"kind":"reference", "address":{"repository":"owner/repo","path":"skills","reference":null},"unknown":true}),
    ] {
        assert!(serde_json::from_value::<GitHubTap>(json!({"revision":revision})).is_err());
    }
}

#[path = "taps_state_tests.rs"]
mod state;

#[tokio::test]
async fn different_refs_dedupe_only_after_query_matching_and_keep_the_selected_commit() {
    let fixture = Fixture::start().await;
    {
        let mut data = fixture.data.lock().unwrap();
        data.references
            .insert("old".into(), json!({"sha":address(0).commit()}));
        data.references
            .insert("new".into(), json!({"sha":address(1).commit()}));
    }
    // Distinct revisions for one identifier can expose different matching metadata.
    let old = super::catalog_tests::skill("research", "Legacy", "");
    let new = super::catalog_tests::skill("research", "Modern", "");
    for (version, source) in [(0, old), (1, new)] {
        let bytes = source.into_bytes();
        let mut data = fixture.data.lock().unwrap();
        data.blobs.insert(blob(&bytes), bytes.clone());
        let entries = data.trees.get_mut(address(version).commit()).unwrap()["tree"]
            .as_array_mut()
            .unwrap();
        let entry = entries
            .iter_mut()
            .find(|e| e["path"] == "skills/research/SKILL.md")
            .unwrap();
        entry["sha"] = json!(blob(&bytes));
        entry["size"] = json!(bytes.len());
    }
    let taps = ["old", "new"]
        .into_iter()
        .map(|reference| {
            GitHubTap::try_new_ref(
                GitHubSkillRef::try_new("owner/repo", "skills", Some(reference.into())).unwrap(),
                Some(reference.into()),
            )
            .unwrap()
        })
        .collect::<Vec<_>>();
    for (query, expected) in [("", 0), ("MODERN", 1)] {
        let request =
            GitHubSearch::try_new(taps.clone(), SkillQuery::try_new(query, 1).unwrap(), None)
                .unwrap();
        let report = fixture
            .source
            .search_taps(&request, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(report.entries().len(), 1);
        assert_eq!(
            report.entries()[0].address().commit(),
            address(expected).commit()
        );
        assert_eq!(
            report.entries()[0].category(),
            Some(if expected == 0 { "old" } else { "new" })
        );
    }
}

#[test]
fn sidecar_shapes_and_label_bounds_are_checked_without_exposing_invalid_categories() {
    for input in [
        r#"null"#,
        r#"[]"#,
        r#"{"groupings":{}}"#,
        r#"{"groupings":[null,{}, {"title":12,"skills":["research"]}]}"#,
    ] {
        assert!(
            crate::groupings::parse(input.as_bytes())
                .unwrap()
                .is_empty()
        );
    }
    for title in ["bad\ncategory".to_owned(), "a".repeat(129), " ".into()] {
        let bytes =
            serde_json::to_vec(&json!({"groupings":[{"title":title,"skills":["research"]}]}))
                .unwrap();
        assert!(crate::groupings::parse(&bytes).is_err());
    }
    let members = (0..4097).map(|i| format!("member-{i}")).collect::<Vec<_>>();
    let bytes =
        serde_json::to_vec(&json!({"groupings":[{"title":"Tools","skills":members}]})).unwrap();
    assert!(bytes.len() < 128_000);
    assert!(crate::groupings::parse(&bytes).is_err());
}

#[path = "default_taps_tests.rs"]
mod defaults;
