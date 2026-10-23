use super::*;

const REFS: [&str; 3] = ["main", "heads/feature/research", "tags/v1.0.0"];
const WIRE_REFS: [&str; 3] = ["main", "heads%2Ffeature%2Fresearch", "tags%2Fv1.0.0"];
fn request(slot: u8) -> GitHubSkillRef {
    GitHubSkillRef::try_new(
        "Owner/Repo",
        "skills/research",
        REFS.get(usize::from(slot)).map(|s| (*s).into()),
    )
    .unwrap()
}
fn set_remote(data: &mut Data, slot: u8, version: u8) {
    // Versions 0..2 are commits, 3 is missing, 4 is malformed remote metadata.
    if slot == 3 {
        data.head_status = (version == 3).then_some(404);
        data.head = Some(if version == 4 {
            json!([{"sha":"main"}])
        } else {
            json!([{"sha":address(version).commit()}])
        });
    } else {
        let key = WIRE_REFS[usize::from(slot)].to_owned();
        if version == 3 {
            data.references.remove(&key);
        } else {
            data.references.insert(
                key,
                if version == 4 {
                    json!({"sha":"main"})
                } else {
                    json!({"sha":address(version).commit()})
                },
            );
        }
    }
}

#[test]
fn references_require_checked_construction_and_checked_deserialization() {
    for reference in [
        "main",
        "heads/feature/research",
        "tags/v1.0.0",
        "HEAD",
        "refs/heads/main",
        "heads/調査",
        "release+test",
        "topic#42",
        "topic%2Fname",
        "part./branch",
    ] {
        let request =
            GitHubSkillRef::try_new("Owner/Repo", "skills/research", Some(reference.into()))
                .unwrap();
        assert_eq!(request.repository(), "owner/repo");
        assert_eq!(request.path(), "skills/research");
        assert_eq!(request.reference(), Some(reference));
        let restored: GitHubSkillRef =
            serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
        assert_eq!(restored.reference(), Some(reference));
    }
    for reference in [
        "", "@", "-main", "/main", "main/", "a//b", ".main", "a/.b", "main.", "main..x", "a.lock",
        "a.lock/b", "a@{1}", "main~1", "main^", "a:b", "a?b", "a*b", "a[b", "a\\b", "a b", "a\nb",
        "a\0b", "a\u{7f}b",
    ] {
        assert!(
            matches!(
                GitHubSkillRef::try_new("owner/repo", "", Some(reference.into())),
                Err(Error::Invalid(_))
            ),
            "{reference:?}"
        );
        assert!(
            serde_json::from_value::<GitHubSkillRef>(
                json!({"repository":"owner/repo","path":"","reference":reference})
            )
            .is_err(),
            "{reference:?}"
        );
    }
    assert!(GitHubSkillRef::try_new("owner/repo", "", Some("x".repeat(1024))).is_ok());
    assert!(GitHubSkillRef::try_new("owner/repo", "", Some("語".repeat(342))).is_err());
    assert!(GitHubSkillRef::try_new("owner/repo", "", Some("x".repeat(1025))).is_err());
    assert!(GitHubSkillRef::try_new("owner/repo", "", None).is_ok());
    assert!(GitHubSkillRef::try_new("../repo", "", None).is_err());
    assert!(GitHubSkillRef::try_new("owner/repo", "../skill", None).is_err());
    assert!(
        serde_json::from_value::<GitHubSkillRef>(
            json!({"repository":"owner/repo","path":"","reference":"main","commit":"a".repeat(40)})
        )
        .is_err()
    );
}

#[tokio::test]
async fn reference_characters_remain_one_literal_url_segment() {
    for (reference, encoded) in [
        ("heads/調査", "heads%2F%E8%AA%BF%E6%9F%BB"),
        ("topic#42", "topic%2342"),
        ("topic%2Fname", "topic%252Fname"),
        ("release+test", "release+test"),
    ] {
        let fixture = Fixture::start().await;
        fixture
            .data
            .lock()
            .unwrap()
            .references
            .insert(encoded.into(), json!({"sha":address(0).commit()}));
        let request = GitHubSkillRef::try_new("owner/repo", "", Some(reference.into())).unwrap();
        let resolved = fixture
            .source
            .resolve(&request, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(resolved.commit(), address(0).commit());
        let data = fixture.data.lock().unwrap();
        assert_eq!(data.requests.len(), 1);
        assert_eq!(
            data.requests[0].0,
            format!("/repos/owner/repo/commits/{encoded}?per_page=1")
        );
    }
}

#[tokio::test]
async fn moving_branches_tags_and_defaults_pin_one_commit_before_fetching() {
    for slot in 0..4 {
        let fixture = Fixture::start().await;
        {
            let mut data = fixture.data.lock().unwrap();
            set_remote(&mut data, slot, 0);
            data.advance_ref = true;
            data.advance_head = true;
        }
        let package = fixture
            .source
            .fetch_ref(&request(slot), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(package.files(), &content(0));
        assert_eq!(package.revision(), Some(address(0).commit()));
        let data = fixture.data.lock().unwrap();
        assert_eq!(data.requests.len(), 5);
        let expected = if slot == 3 {
            "/repos/owner/repo/commits?per_page=1".into()
        } else {
            format!(
                "/repos/owner/repo/commits/{}?per_page=1",
                WIRE_REFS[usize::from(slot)]
            )
        };
        assert_eq!(data.requests[0].0, expected);
        assert_eq!(data.requests[0].1, "application/vnd.github+json");
        assert!(data.requests.iter().all(|r| r.2 == "Bearer test-secret"));
        assert_eq!(
            data.requests[1].0,
            format!(
                "/repos/owner/repo/git/trees/{}?recursive=1",
                address(0).commit()
            )
        );
        assert!(
            data.requests[2..]
                .iter()
                .all(|r| r.0.starts_with("/repos/owner/repo/git/blobs/"))
        );
    }
}

#[tokio::test]
async fn resolved_addresses_stay_immutable_across_later_resolution_and_store_reopen() {
    let fixture = Fixture::start().await;
    set_remote(&mut fixture.data.lock().unwrap(), 1, 0);
    let resolved = fixture
        .source
        .resolve(&request(1), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(resolved.repository(), "owner/repo");
    assert_eq!(resolved.path(), "skills/research");
    assert_eq!(resolved.commit(), address(0).commit());
    assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
    set_remote(&mut fixture.data.lock().unwrap(), 1, 1);
    let later = fixture
        .source
        .resolve(&request(1), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(later.commit(), address(1).commit());
    let package = fixture
        .source
        .fetch(&resolved, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(package.files(), &content(0));
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("store")).unwrap();
    assert_eq!(
        store
            .install(
                &ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap(),
                0
            )
            .unwrap(),
        1
    );
    let restored = SkillStore::try_open(root.path().join("store"))
        .unwrap()
        .packages()
        .unwrap();
    assert_eq!(restored.0, 1);
    assert_eq!(restored.1[0].revision(), Some(address(0).commit()));
    assert_eq!(restored.1[0].files(), &content(0));
}

#[tokio::test]
async fn failed_resolution_never_downloads_a_tree_or_uses_response_urls() {
    for value in [
        json!({}),
        json!([]),
        json!({"sha":"main"}),
        json!({"sha":"a".repeat(39)}),
        json!({"sha":"A".repeat(40)}),
        json!({"sha":null}),
        json!({"sha":"a".repeat(40),"padding":"x".repeat(8_000_000)}),
    ] {
        let fixture = Fixture::start().await;
        fixture
            .data
            .lock()
            .unwrap()
            .references
            .insert("main".into(), value);
        let result = fixture
            .source
            .fetch_ref(&request(0), CancellationToken::new())
            .await;
        assert!(matches!(result, Err(Error::Integrity)), "{result:?}");
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
    }
    for status in [302, 401, 403, 404, 422] {
        let fixture = Fixture::start().await;
        {
            let mut data = fixture.data.lock().unwrap();
            set_remote(&mut data, 0, 0);
            data.reference_status = Some(status);
            data.response_headers.insert(
                header::LOCATION,
                header::HeaderValue::from_static("http://127.0.0.1:1/credential-leak"),
            );
        }
        assert!(matches!(
            fixture
                .source
                .fetch_ref(&request(0), CancellationToken::new())
                .await,
            Err(Error::Adapter(_))
        ));
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
    }
}

#[tokio::test]
async fn resolution_retries_keep_the_same_ref_then_pin_the_successful_commit() {
    let fixture = Fixture::start().await;
    {
        let mut data = fixture.data.lock().unwrap();
        set_remote(&mut data, 2, 1);
        data.script = [503, 502].into();
    }
    let package = fixture
        .source
        .fetch_ref(&request(2), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(package.files(), &content(1));
    let data = fixture.data.lock().unwrap();
    assert_eq!(data.requests.len(), 7);
    assert_eq!(data.requests[0], data.requests[1]);
    assert_eq!(data.requests[1], data.requests[2]);
    assert!(data.requests[3].0.contains(address(1).commit()));
}

#[tokio::test]
async fn resolution_and_download_share_cancellation_and_one_deadline() {
    for slot in [0, 3] {
        let mut fixture = Fixture::start().await;
        set_remote(&mut fixture.data.lock().unwrap(), slot, 0);
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            fixture.source.resolve(&request(slot), cancel.clone()).await,
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            fixture.source.fetch_ref(&request(slot), cancel).await,
            Err(Error::Cancelled)
        ));
        assert!(fixture.data.lock().unwrap().requests.is_empty());
        fixture.data.lock().unwrap().head_gate = Some(Arc::new(tokio::sync::Notify::new()));
        fixture.source.deadline = Duration::from_millis(40);
        let error = fixture
            .source
            .resolve(&request(slot), CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Adapter(_)));
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
        fixture.data.lock().unwrap().requests.clear();
        let cancel = CancellationToken::new();
        let request = request(slot);
        let future = fixture.source.fetch_ref(&request, cancel.clone());
        tokio::pin!(future);
        loop {
            tokio::select! {
                result = &mut future => panic!("completed before cancellation: {result:?}"),
                _ = tokio::time::sleep(Duration::from_millis(1)) => {}
            }
            if !fixture.data.lock().unwrap().requests.is_empty() {
                break;
            }
        }
        cancel.cancel();
        assert!(matches!(future.await, Err(Error::Cancelled)));
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
    }
    // Each phase fits a separate timeout, but their sum exceeds this operation's
    // deadline: the timeout must not be reset after resolving the reference.
    let mut fixture = Fixture::start().await;
    let gate = Arc::new(tokio::sync::Notify::new());
    {
        let mut data = fixture.data.lock().unwrap();
        set_remote(&mut data, 0, 0);
        data.head_gate = Some(gate.clone());
    }
    fixture.source.deadline = Duration::from_millis(600);
    let request = request(0);
    let future = fixture.source.fetch_ref(&request, CancellationToken::new());
    tokio::pin!(future);
    loop {
        tokio::select! {
            result = &mut future => panic!("completed before release: {result:?}"),
            _ = tokio::time::sleep(Duration::from_millis(1)) => {}
        }
        if !fixture.data.lock().unwrap().requests.is_empty() {
            break;
        }
    }
    tokio::select! {
        result = &mut future => panic!("completed before release: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(400)) => {}
    }
    // Hold the next request, so only the single outer deadline can stop it.
    fixture.data.lock().unwrap().delay = true;
    gate.notify_one();
    let result = tokio::time::timeout(Duration::from_millis(400), future)
        .await
        .expect("resolution must consume the acquisition deadline");
    assert!(matches!(result, Err(Error::Adapter(_))));
    assert_eq!(fixture.data.lock().unwrap().requests.len(), 2);
}

#[derive(Clone, Debug)]
enum Command {
    Move {
        slot: u8,
        version: u8,
    },
    FetchInstall {
        slot: u8,
        stale: bool,
        cancelled: bool,
    },
    Remove,
    Reopen,
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn mutable_reference_histories_preserve_commits_and_persistent_rejection_atomicity(commands in prop::collection::vec(
        prop_oneof![3 => (0u8..4, 0u8..5).prop_map(|(slot, version)| Command::Move {slot, version}),
            5 => (0u8..4, any::<bool>(), any::<bool>()).prop_map(|(slot, stale, cancelled)| Command::FetchInstall {slot, stale, cancelled}),
            1 => Just(Command::Remove), 1 => Just(Command::Reopen)], 1..17)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let fixture = Fixture::start().await;
            for slot in 0..4 { set_remote(&mut fixture.data.lock().unwrap(), slot, 0); }
            let mut remote = [0u8; 4];
            let mut active = None;
            let mut revision = 0u64;
            let root = tempfile::tempdir().unwrap();
            let mut store = SkillStore::try_new(root.path().join("store")).unwrap();
            for (step, command) in commands.iter().enumerate() {
                let before = std::fs::read(root.path().join("store/manifest.json")).unwrap();
                let objects = std::fs::read_dir(root.path().join("store/objects")).unwrap().count();
                let old_revision = revision;
                fixture.data.lock().unwrap().requests.clear();
                match *command {
                    Command::Move {slot, version} => {
                        remote[usize::from(slot)] = version;
                        set_remote(&mut fixture.data.lock().unwrap(), slot, version);
                    }
                    Command::FetchInstall {slot, stale, cancelled} => {
                        let cancel = CancellationToken::new();
                        if cancelled { cancel.cancel(); }
                        let fetched = fixture.source.fetch_ref(&request(slot), cancel).await;
                        let version = remote[usize::from(slot)];
                        let expected_requests = if cancelled {0} else if version >= 3 {1} else {5};
                        assert_eq!(fixture.data.lock().unwrap().requests.len(), expected_requests, "step {step} {command:?}");
                        if cancelled { assert!(matches!(fetched, Err(Error::Cancelled)), "step {step} {command:?}"); }
                        else if version == 3 { assert!(matches!(fetched, Err(Error::Adapter(_))), "step {step} {command:?}"); }
                        else if version == 4 { assert!(matches!(fetched, Err(Error::Integrity)), "step {step} {command:?}"); }
                        else {
                            let package = fetched.unwrap();
                            assert_eq!(package.files(), &content(version));
                            assert_eq!(package.revision(), Some(address(version).commit()));
                            let result = store.install(&ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap(), if stale { revision + 1 } else { revision });
                            if stale { assert!(matches!(result, Err(Error::Conflict)), "step {step} {command:?}"); }
                            else {
                                if active != Some(version) { revision += 1; }
                                active = Some(version);
                                assert_eq!(result.unwrap(), revision, "step {step} {command:?}");
                            }
                        }
                    }
                    Command::Remove => {
                        if active.take().is_some() { revision += 1; }
                        store.uninstall("research", old_revision).unwrap();
                    }
                    Command::Reopen => (),
                }
                if revision == old_revision {
                    assert_eq!(std::fs::read(root.path().join("store/manifest.json")).unwrap(), before, "step {step} {command:?}");
                    assert_eq!(std::fs::read_dir(root.path().join("store/objects")).unwrap().count(), objects, "step {step} {command:?}");
                }
                store = SkillStore::try_open(root.path().join("store")).unwrap();
                let (actual_revision, packages) = store.packages().unwrap();
                assert_eq!(actual_revision, revision, "step {step} {command:?}");
                assert_eq!(packages.len(), usize::from(active.is_some()), "step {step} {command:?}");
                if let Some(version) = active {
                    assert_eq!(packages[0].revision(), Some(address(version).commit()));
                    assert_eq!(packages[0].files(), &content(version));
                }
            }
        });
    }
}
