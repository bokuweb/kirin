use super::*;
use async_trait::async_trait;
use kirin_skill_github::GitHubSkill;
use kirin_skill_index::IndexGitHub;

const COMMIT: &str = "0123456789012345678901234567890123456789";

fn source(f: &Fixture) -> SkillsShSource {
    let mut source = SkillsShSource::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = f.source.test_addresses.clone();
    source.base = Url::parse(f.index.index_url()).unwrap().join("/").unwrap();
    source
}

#[test]
fn identifiers_and_entries_cannot_bypass_checked_construction_through_serde() {
    for prefix in ["", "skills-sh/", "skills.sh/", "skils-sh/", "skils.sh/"] {
        let id = SkillsShSkill::try_new(format!("{prefix}Owner/Repo/research")).unwrap();
        assert_eq!(id.identifier(), "skills-sh/owner/repo/research");
        assert_eq!(id.repository(), "owner/repo");
        assert_eq!(id.path(), "research");
        let round: SkillsShSkill =
            serde_json::from_value(serde_json::to_value(&id).unwrap()).unwrap();
        assert_eq!(round, id);
    }
    for raw in [
        "",
        "owner/repo",
        "owner/repo/",
        "a/b/../private",
        "a/b/a?token=x",
        "a/b/%2e%2e",
        "a/b/skills//x",
        "a/b/a\\b",
        "a/b/\n",
    ] {
        assert!(SkillsShSkill::try_new(raw).is_err(), "{raw}");
        assert!(
            serde_json::from_value::<SkillsShSkill>(json!(raw)).is_err(),
            "{raw}"
        );
    }
    let id = SkillsShSkill::try_new("a/b/research").unwrap();
    assert!(SkillsShEntry::try_new(id.clone(), "\n".into(), "".into(), None).is_err());
    assert!(SkillsShEntry::try_new(id, "Research".into(), "x".repeat(4097), None).is_err());
    assert!(serde_json::from_value::<SkillsShEntry>(json!({"address":"a/b/research","name":"Research","description":"ok","installs":0,"trust_level":"builtin"})).is_err());
    assert!(SkillsShSource::try_new(Duration::ZERO).is_err());
}

#[tokio::test]
async fn search_checks_rows_before_returning_and_limits_before_skipping_malformed_rows() {
    let f = Fixture::new().await;
    f.rows.lock().unwrap().insert(
        "/api/search".into(),
        (
            200,
            serde_json::to_vec(&json!({"skills":[
                null,
                {"id":"a/b/research","name":"Research","installs":12345,"trust_level":"builtin"},
                {"source":"c/d","skillId":"other","name":"Other"},
                {"id":"a/b/../escape","name":"Bad"}
            ]}))
            .unwrap(),
            None,
        ),
    );
    let source = source(&f);
    let entries = source
        .search("日本語 & tools", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].address().identifier(), "skills-sh/a/b/research");
    assert_eq!(entries[0].name(), "Research");
    assert_eq!(
        entries[0].description(),
        "Indexed by skills.sh from a/b · 12,345 installs"
    );
    assert_eq!(entries[0].installs(), Some(12345));
    assert_eq!(f.calls(), vec!["/api/search"]);
    let entries = source
        .search("tools", 4, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].address().identifier(), "skills-sh/c/d/other");
}

#[tokio::test]
async fn invalid_query_cancellation_and_bad_responses_never_become_successful_empty_searches() {
    let f = Fixture::new().await;
    let source = source(&f);
    for (query, limit) in [("", 1), ("  ", 1), ("x\n", 1), ("x", 0), ("x", 101)] {
        assert!(
            source
                .search(query, limit, CancellationToken::new())
                .await
                .is_err()
        );
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        source.search("tools", 1, cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(f.calls().is_empty());
    assert!(
        source
            .search("tools", 1, CancellationToken::new())
            .await
            .is_err()
    );
    for body in [b"invalid".as_slice(), b"{}", b"{\"skills\":null}"] {
        f.rows
            .lock()
            .unwrap()
            .insert("/api/search".into(), (200, body.to_vec(), None));
        assert!(
            source
                .search("tools", 1, CancellationToken::new())
                .await
                .is_err()
        );
    }
    f.rows.lock().unwrap().insert(
        "/api/search".into(),
        (302, vec![], Some("http://127.0.0.1/private".into())),
    );
    assert!(
        source
            .search("tools", 1, CancellationToken::new())
            .await
            .is_err()
    );
}

#[derive(Default)]
struct GitHub {
    calls: Mutex<Vec<String>>,
    hit: Option<String>,
    located: Option<String>,
    fault: Option<&'static str>,
}
impl GitHub {
    fn record(&self, value: String, cancel: &CancellationToken) {
        self.calls.lock().unwrap().push(value.clone());
        if self.fault == Some("cancel")
            || (self.fault == Some("cancel-fetch") && value.starts_with("fetch:"))
            || (self.fault == Some("cancel-locate") && value.starts_with("locate:"))
        {
            cancel.cancel();
        }
    }
}
#[async_trait]
impl IndexGitHub for GitHub {
    async fn resolve(
        &self,
        repository: &str,
        cancel: CancellationToken,
    ) -> kirin_core::Result<GitHubSkill> {
        self.record(format!("resolve:{repository}"), &cancel);
        GitHubSkill::try_new(
            if self.fault == Some("repository") {
                "wrong/repo"
            } else {
                repository
            },
            "",
            COMMIT,
        )
    }
    async fn fetch(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> kirin_core::Result<Option<SkillPackage>> {
        assert_eq!(address.commit(), COMMIT);
        self.record(format!("fetch:{}", address.path()), &cancel);
        if self.fault == Some("error") {
            return Err(Error::Integrity);
        }
        if self.hit.as_deref() != Some(address.path()) {
            return Ok(None);
        }
        let source = if self.fault == Some("source") {
            PackageSource::try_new("github", "wrong/repo/research")?
        } else {
            address.source()?
        };
        let files = BTreeMap::from([(
            "SKILL.md".into(),
            b"---\nname: research\ndescription: Research\n---\nRead carefully.".to_vec(),
        )]);
        Ok(Some(if self.fault == Some("revision") {
            SkillPackage::try_new(source, files)?
        } else {
            SkillPackage::try_new_at_revision(source, files, COMMIT)?
        }))
    }
    async fn locate(
        &self,
        root: &GitHubSkill,
        slug: &str,
        cancel: CancellationToken,
    ) -> kirin_core::Result<Option<GitHubSkill>> {
        assert_eq!(root.commit(), COMMIT);
        self.record(format!("locate:{slug}"), &cancel);
        self.located
            .as_ref()
            .map(|path| {
                GitHubSkill::try_new(
                    if self.fault == Some("located-repository") {
                        "wrong/repo"
                    } else {
                        root.repository()
                    },
                    path,
                    if self.fault == Some("located-commit") {
                        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    } else {
                        COMMIT
                    },
                )
            })
            .transpose()
    }
}

#[tokio::test]
async fn acquisition_pins_once_tries_standard_paths_then_locates_and_preserves_provenance() {
    let source = SkillsShSource::try_new(Duration::from_secs(5)).unwrap();
    let id = SkillsShSkill::try_new("skills.sh/a/b/research").unwrap();
    let github = GitHub {
        hit: Some("tools/research".into()),
        located: Some("tools/research".into()),
        ..Default::default()
    };
    let package = source
        .fetch(&id, &github, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        github.calls.lock().unwrap().as_slice(),
        [
            "resolve:a/b",
            "fetch:research",
            "fetch:skills/research",
            "fetch:.agents/skills/research",
            "fetch:.claude/skills/research",
            "locate:research",
            "fetch:tools/research"
        ]
    );
    assert_eq!(
        package.source(),
        &PackageSource::try_new("github", "a/b/tools/research").unwrap()
    );
    assert_eq!(package.revision(), Some(COMMIT));
}

#[tokio::test]
async fn faults_cancellation_and_forged_provenance_stop_acquisition() {
    let source = SkillsShSource::try_new(Duration::from_secs(5)).unwrap();
    let id = SkillsShSkill::try_new("a/b/research").unwrap();
    for fault in [
        "repository",
        "cancel",
        "error",
        "source",
        "revision",
        "located-commit",
        "located-repository",
    ] {
        let github = GitHub {
            hit: Some(
                if fault.starts_with("located-") {
                    "tools/research"
                } else {
                    "research"
                }
                .into(),
            ),
            located: Some("tools/research".into()),
            fault: Some(fault),
            ..Default::default()
        };
        let result = source.fetch(&id, &github, CancellationToken::new()).await;
        assert!(result.is_err(), "{fault}");
        if fault == "cancel" {
            assert!(matches!(result, Err(Error::Cancelled)));
        }
        let calls = github.calls.lock().unwrap();
        if ["cancel", "repository"].contains(&fault) {
            assert_eq!(calls.len(), 1);
        }
        if ["error", "source", "revision"].contains(&fault) {
            assert_eq!(calls.len(), 2);
        }
        assert!(!calls.iter().any(|call| call == "fetch:tools/research"));
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let github = GitHub::default();
    assert!(matches!(
        source.fetch(&id, &github, cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(github.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn located_candidates_already_read_are_not_fetched_again() {
    let source = SkillsShSource::try_new(Duration::from_secs(5)).unwrap();
    let id = SkillsShSkill::try_new("a/b/research").unwrap();
    for path in [
        "research",
        "skills/research",
        ".agents/skills/research",
        ".claude/skills/research",
    ] {
        let github = GitHub {
            located: Some(path.into()),
            ..Default::default()
        };
        assert!(
            source
                .fetch(&id, &github, CancellationToken::new())
                .await
                .unwrap()
                .is_none()
        );
        let calls = github.calls.lock().unwrap();
        assert_eq!(calls.len(), 6);
        assert_eq!(calls.last().unwrap(), "locate:research");
        assert_eq!(
            calls
                .iter()
                .filter(|call| *call == &format!("fetch:{path}"))
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn cancellation_after_fetch_or_locate_never_returns_a_package_or_starts_another_read() {
    let source = SkillsShSource::try_new(Duration::from_secs(5)).unwrap();
    let id = SkillsShSkill::try_new("a/b/research").unwrap();
    for fault in ["cancel-fetch", "cancel-locate"] {
        let github = GitHub {
            hit: (fault == "cancel-fetch").then(|| "research".into()),
            located: Some("tools/research".into()),
            fault: Some(fault),
            ..Default::default()
        };
        assert!(matches!(
            source.fetch(&id, &github, CancellationToken::new()).await,
            Err(Error::Cancelled)
        ));
        let calls = github.calls.lock().unwrap();
        assert_eq!(
            calls.last().unwrap(),
            if fault == "cancel-fetch" {
                "fetch:research"
            } else {
                "locate:research"
            }
        );
    }
}

#[tokio::test(start_paused = true)]
async fn one_deadline_bounds_all_candidate_reads_even_when_a_backend_never_returns() {
    struct Hanging;
    #[async_trait]
    impl IndexGitHub for Hanging {
        async fn resolve(
            &self,
            repository: &str,
            _: CancellationToken,
        ) -> kirin_core::Result<GitHubSkill> {
            tokio::time::sleep(Duration::from_secs(1)).await;
            GitHubSkill::try_new(repository, "", COMMIT)
        }
        async fn fetch(
            &self,
            _: &GitHubSkill,
            _: CancellationToken,
        ) -> kirin_core::Result<Option<SkillPackage>> {
            std::future::pending().await
        }
        async fn locate(
            &self,
            _: &GitHubSkill,
            _: &str,
            _: CancellationToken,
        ) -> kirin_core::Result<Option<GitHubSkill>> {
            panic!("deadline must stop before locate")
        }
    }
    let source = SkillsShSource::try_new(Duration::from_secs(2)).unwrap();
    let start = tokio::time::Instant::now();
    assert!(matches!(
        source
            .fetch(
                &SkillsShSkill::try_new("a/b/research").unwrap(),
                &Hanging,
                CancellationToken::new()
            )
            .await,
        Err(Error::Adapter(_))
    ));
    assert_eq!(start.elapsed(), Duration::from_secs(2));
}

#[tokio::test]
async fn query_parameters_round_trip_without_becoming_extra_parameters_or_fragments() {
    let app = Router::new().fallback(get(|request: Request<Body>| async move {
        let url = Url::parse(&format!("https://skills.sh{}", request.uri())).unwrap();
        assert_eq!(url.path(), "/api/search");
        assert_eq!(
            url.query_pairs().collect::<Vec<_>>(),
            vec![
                ("q".into(), "日本語 &limit=100#token".into()),
                ("limit".into(), "2".into())
            ]
        );
        Response::builder()
            .body(Body::from("{\"skills\":[]}"))
            .unwrap()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut source = SkillsShSource::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = Some(BTreeMap::from([(
        "skills.example.org".into(),
        vec![address],
    )]));
    source.base = Url::parse(&format!("http://skills.example.org:{}/", address.port())).unwrap();
    assert!(
        source
            .search("日本語 &limit=100#token", 2, CancellationToken::new())
            .await
            .unwrap()
            .is_empty()
    );
    task.abort();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    // A pure routing property; this does not model persistence or concurrency.
    #[test]
    fn candidate_priority_and_single_resolution_hold_for_arbitrary_slugs(slug in "skill-[a-z0-9-]{1,20}", hit in 0usize..6) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let paths = [slug.clone(), format!("skills/{slug}"), format!(".agents/skills/{slug}"), format!(".claude/skills/{slug}"), format!("tools/{slug}")];
            let github = GitHub { hit: paths.get(hit).cloned(), located: (hit == 4).then(|| paths[4].clone()), ..Default::default() };
            let source = SkillsShSource::try_new(Duration::from_secs(5)).unwrap();
            let package = source.fetch(&SkillsShSkill::try_new(format!("a/b/{slug}")).unwrap(), &github, CancellationToken::new()).await.unwrap();
            let calls = github.calls.lock().unwrap();
            assert_eq!(calls.iter().filter(|s| s.starts_with("resolve:")).count(), 1);
            let mut expected = vec!["resolve:a/b".to_owned()];
            expected.extend(paths.iter().take(if hit < 4 { hit + 1 } else { 4 }).map(|p| format!("fetch:{p}")));
            if hit >= 4 { expected.push(format!("locate:{slug}")); }
            if hit == 4 { expected.push(format!("fetch:{}", paths[4])); }
            assert_eq!(*calls, expected);
            assert_eq!(package.is_some(), hit < 5);
            if let Some(package) = package {
                assert_eq!(package.source(), &PackageSource::try_new("github", format!("a/b/{}", paths[hit])).unwrap());
                assert_eq!(package.revision(), Some(COMMIT));
            }
        });
    }
}

#[tokio::test]
async fn shared_pinned_hermes_api_search_and_standard_path_cases() {
    let fixtures: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/hermes_skills_sh.json")).unwrap();
    let f = Fixture::new().await;
    let source = source(&f);
    for case in fixtures["search"].as_array().unwrap() {
        f.rows.lock().unwrap().insert(
            "/api/search".into(),
            (200, serde_json::to_vec(&case["response"]).unwrap(), None),
        );
        let entries = source
            .search(
                case["query"].as_str().unwrap(),
                case["limit"].as_u64().unwrap() as usize,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let observed: Vec<Value> = entries.iter().map(|e| json!({"identifier":e.address().identifier(),"name":e.name(),"description":e.description(),"installs":e.installs()})).collect();
        assert_eq!(json!(observed), case["expected"], "{}", case["id"]);
        for entry in entries {
            let wire = serde_json::to_value(&entry).unwrap();
            let restored: SkillsShEntry = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(restored).unwrap(), wire);
        }
    }
    for case in fixtures["fetch"].as_array().unwrap() {
        let address = SkillsShSkill::try_new(case["identifier"].as_str().unwrap()).unwrap();
        assert_eq!(address.identifier(), case["canonical"].as_str().unwrap());
        let github = GitHub {
            hit: case["hit"]
                .as_str()
                .map(|id| id.strip_prefix("a/b/").unwrap().to_owned()),
            ..Default::default()
        };
        let package = source
            .fetch(&address, &github, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(package.is_some(), !case["hit"].is_null(), "{}", case["id"]);
        let calls: Vec<String> = github
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|call| {
                call.strip_prefix("fetch:")
                    .map(|path| format!("a/b/{path}"))
            })
            .collect();
        assert_eq!(json!(calls), case["expected_calls"], "{}", case["id"]);
    }
}
