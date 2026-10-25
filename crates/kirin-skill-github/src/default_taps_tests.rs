//! Real HTTP over synthetic repositories; the expected tap list is checked against pinned upstream AST.
use super::*;

fn defaults() -> Vec<serde_json::Value> {
    serde_json::from_str(include_str!("../fixtures/default_taps.json")).unwrap()
}
fn repo(row: &serde_json::Value) -> String {
    row["repo"].as_str().unwrap().to_lowercase()
}
fn scope(row: &serde_json::Value) -> &str {
    row["path"].as_str().unwrap().trim_end_matches('/')
}
fn path(row: &serde_json::Value) -> String {
    let scope = scope(row);
    if scope.is_empty() {
        "research".into()
    } else {
        format!("{scope}/research")
    }
}
async fn fixture() -> Fixture {
    let fixture = Fixture::start().await;
    let rows = defaults();
    fixture
        .data
        .lock()
        .unwrap()
        .repository_aliases
        .extend(rows.iter().map(repo));
    let paths = rows.iter().map(path).collect::<BTreeSet<_>>();
    for version in 0..3 {
        for path in &paths {
            if path != "skills/research" {
                crate::tests::catalog_tests::add_skill(
                    &fixture,
                    version,
                    path,
                    &crate::tests::catalog_tests::skill("research", "Research", ""),
                );
            }
        }
    }
    fixture
}

#[test]
fn bundled_taps_match_pinned_upstream_order_and_checked_roundtrips() {
    let taps = GitHubTap::try_defaults().unwrap();
    assert_eq!(taps.len(), 24);
    for (tap, row) in taps.iter().zip(defaults()) {
        assert_eq!(tap.repository(), repo(&row));
        assert_eq!(tap.bucket(), row["bucket"].as_str());
        let encoded = serde_json::to_value(tap).unwrap();
        assert_eq!(encoded["revision"]["kind"], "reference");
        assert_eq!(encoded["revision"]["address"]["path"], scope(&row));
        assert!(encoded["revision"]["address"]["reference"].is_null());
        let decoded: GitHubTap = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), encoded);
    }
    for count in [0, 8, 9] {
        let result = GitHubSearch::try_with_defaults(
            vec![tap("owner/repo", None); count],
            SkillQuery::try_new("", 1).unwrap(),
            None,
        );
        assert_eq!(result.is_ok(), count <= 8);
    }
}

#[tokio::test]
async fn defaults_merge_extras_and_share_one_immutable_tree_per_repository() {
    let fixture = fixture().await;
    let request = GitHubSearch::try_with_defaults(
        vec![tap("owner/repo", Some("extra")); 2],
        SkillQuery::try_new("RESEARCH", 100).unwrap(),
        None,
    )
    .unwrap();
    let report = fixture
        .source
        .search_taps(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.observations().len(), 26);
    assert!(
        report
            .observations()
            .iter()
            .all(|o| matches!(o.outcome(), TapOutcome::Observed { total: 1, .. }))
    );
    assert_eq!(report.entries().len(), 25);
    for (entry, row) in report.entries().iter().zip(defaults()) {
        assert_eq!(entry.address().repository(), repo(&row));
        assert_eq!(entry.address().path(), path(&row));
        assert_eq!(entry.category(), row["bucket"].as_str());
    }
    assert_eq!(report.entries()[24].address().repository(), "owner/repo");
    assert_eq!(report.entries()[24].category(), Some("extra"));
    let requests = &fixture.data.lock().unwrap().requests;
    for repository in defaults()
        .iter()
        .map(repo)
        .chain(["owner/repo".into()])
        .collect::<BTreeSet<_>>()
    {
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.0.starts_with(&format!("/repos/{repository}/commits")))
                .count(),
            1,
            "{repository}"
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.0.starts_with(&format!("/repos/{repository}/git/trees/")))
                .count(),
            1,
            "{repository}"
        );
    }
}

#[tokio::test]
async fn shared_tree_keeps_directory_validation_and_failure_isolation() {
    let fixture = Fixture::start().await;
    {
        let mut data = fixture.data.lock().unwrap();
        data.trees.get_mut(address(0).commit()).unwrap()["tree"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "path":"skills/broken", "mode":"120000", "type":"blob",
                "sha":"b".repeat(40), "size":0
            }));
    }
    let invalid = GitHubTap::try_new_ref(
        GitHubSkillRef::try_new("owner/repo", "skills/broken", None).unwrap(),
        None,
    )
    .unwrap();
    let request = GitHubSearch::try_new(
        vec![invalid, tap("owner/repo", Some("valid"))],
        SkillQuery::try_new("", 10).unwrap(),
        None,
    )
    .unwrap();
    let report = fixture
        .source
        .search_taps(&request, CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(
        report.observations()[0].outcome(),
        TapOutcome::Failed
    ));
    assert!(matches!(
        report.observations()[1].outcome(),
        TapOutcome::Observed { total: 1, .. }
    ));
    assert_eq!(report.entries().len(), 1);
    assert_eq!(report.entries()[0].address().path(), "skills/research");
    assert_eq!(report.entries()[0].category(), Some("valid"));
    let requests = &fixture.data.lock().unwrap().requests;
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.0.starts_with("/repos/owner/repo/git/trees/"))
            .count(),
        1
    );
    assert!(!requests.iter().any(|r| r.0.contains(&"b".repeat(40))));
}

#[derive(Debug, Clone)]
enum Op {
    Move(u8),
    Break(bool),
    Search {
        provider: u8,
        extras: usize,
        limit: usize,
    },
    Cancel,
}
fn provider(value: u8) -> Option<String> {
    match value {
        0 => None,
        1 => Some(" OpenAI ".into()),
        2 => Some(" NVIDIA ".into()),
        _ => Some("unknown".into()),
    }
}
fn selected(row: &serde_json::Value, provider: u8) -> bool {
    match provider {
        0 => true,
        1 => repo(row) == "openai/skills",
        2 => repo(row) == "nvidia/skills",
        _ => false,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn default_tap_histories_resolve_fresh_heads_and_preserve_retained_results(ops in prop::collection::vec(prop_oneof![
        (0u8..3).prop_map(Op::Move), any::<bool>().prop_map(Op::Break),
        (0u8..4,0usize..10,1usize..27).prop_map(|(provider,extras,limit)|Op::Search{provider,extras,limit}),
        Just(Op::Cancel)
    ],1..13)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let fixture = fixture().await;
            let rows = defaults();
            let mut head = 0u8;
            let mut broken = false;
            let initial = GitHubSearch::try_with_defaults(vec![],SkillQuery::try_new("",100).unwrap(),None).unwrap();
            let first = fixture.source.search_taps(&initial,CancellationToken::new()).await.unwrap();
            let mut snapshots = vec![first.entries().to_vec()];
            let mut expected = vec![(rows.clone(),0u8)];
            for (step,op) in ops.iter().enumerate() {
                fixture.data.lock().unwrap().requests.clear();
                match op {
                    Op::Move(version) => {head = *version;fixture.data.lock().unwrap().head=Some(json!([{"sha":format!("{head:040x}")}]));}
                    Op::Break(value) => {broken = *value;fixture.data.lock().unwrap().missing=broken;}
                    Op::Search{provider:p,extras,limit} => {
                        let request = GitHubSearch::try_with_defaults(vec![tap("owner/repo",Some("extra"));*extras],SkillQuery::try_new("RESEARCH",*limit).unwrap(),provider(*p));
                        if *extras>8 {prop_assert!(request.is_err());prop_assert!(fixture.data.lock().unwrap().requests.is_empty());}
                        else {
                            let report=fixture.source.search_taps(&request.unwrap(),CancellationToken::new()).await.unwrap();
                            let mut configured=rows.clone();
                            configured.extend((0..*extras).map(|_|json!({"repo":"owner/repo","path":"skills/","bucket":"extra"})));
                            let statuses=report.observations().iter().map(|o|match o.outcome(){TapOutcome::Observed{..}=>"observed",TapOutcome::Failed=>"failed",TapOutcome::SkippedProvider=>"skipped"}).collect::<Vec<_>>();
                            let expected_statuses=configured.iter().map(|row|if !selected(row,*p){"skipped"}else if broken{"failed"}else{"observed"}).collect::<Vec<_>>();
                            prop_assert_eq!(statuses,expected_statuses,"step {} {:?}",step,op);
                            // Independent contract: first matching repo/path wins, then limit.
                            let mut identities=BTreeSet::new();
                            let predicted=configured.into_iter().filter(|row| !broken && selected(row,*p) && identities.insert((repo(row),path(row)))).take(*limit).collect::<Vec<_>>();
                            let data=fixture.data.lock().unwrap();
                            let contacted=rows.iter().filter(|row|selected(row,*p)).map(repo).chain(if *p==0 && *extras>0 {Some("owner/repo".into())}else{None}).collect::<BTreeSet<_>>();
                            for repository in contacted {
                                prop_assert_eq!(data.requests.iter().filter(|r|r.0.starts_with(&format!("/repos/{repository}/commits"))).count(),1);
                                prop_assert_eq!(data.requests.iter().filter(|r|r.0.starts_with(&format!("/repos/{repository}/git/trees/"))).count(),1);
                            }
                            if *p==3 {prop_assert!(data.requests.is_empty());}
                            drop(data);
                            snapshots.push(report.entries().to_vec());expected.push((predicted,head));
                        }
                    }
                    Op::Cancel => {
                        let cancel=CancellationToken::new();cancel.cancel();
                        prop_assert!(matches!(fixture.source.search_taps(&initial,cancel).await,Err(Error::Cancelled)));
                        prop_assert!(fixture.data.lock().unwrap().requests.is_empty());
                    }
                }
                for (snapshot,(predicted,version)) in snapshots.iter().zip(&expected) {
                    prop_assert_eq!(snapshot.len(),predicted.len(),"step {} {:?}",step,op);
                    for (entry,row) in snapshot.iter().zip(predicted) {
                        prop_assert_eq!(entry.address().repository(),repo(row));
                        prop_assert_eq!(entry.address().path(),path(row));
                        prop_assert_eq!(entry.address().commit(),format!("{version:040x}"));
                        prop_assert_eq!(entry.name(),"research");
                        prop_assert_eq!(entry.category(),row["bucket"].as_str());
                        let label=match repo(row).as_str(){"openai/skills"=>Some("OpenAI"),"anthropics/skills"=>Some("Anthropic"),"huggingface/skills"=>Some("HuggingFace"),"nvidia/skills"=>Some("NVIDIA"),"garrytan/gstack"=>Some("gstack"),_=>None};
                        prop_assert_eq!(entry.provider(),label);
                    }
                }
            }
            Ok(())
        })?;
    }
}
