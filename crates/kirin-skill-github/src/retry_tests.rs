use super::*;
use crate::retry::RetryPolicy;
use std::time::UNIX_EPOCH;

#[test]
fn cooldown_observations_never_shorten_a_limit_or_clear_an_invalid_hint() {
    use crate::retry::RateLimit;
    let mut limit = RateLimit::Ready;
    assert!(limit.wait().unwrap().is_none());
    limit.observe(Some(Duration::from_secs(1)));
    let RateLimit::Until(first) = limit else {
        panic!("missing deadline")
    };
    limit.observe(Some(Duration::ZERO));
    assert!(matches!(limit, RateLimit::Until(until) if until == first));
    limit.observe(Some(Duration::from_secs(2)));
    assert!(matches!(limit, RateLimit::Until(until) if until > first));
    limit.observe(None);
    limit.observe(Some(Duration::ZERO));
    assert!(matches!(limit.wait(), Err(Error::Transient)));
    let mut limit = RateLimit::Ready;
    limit.observe(Some(Duration::MAX));
    assert!(matches!(limit.wait(), Err(Error::Transient)));
}

#[tokio::test]
async fn cancelled_call_retains_its_cooldown_until_the_server_delay_expires() {
    let mut fixture = Fixture::start().await;
    fixture.source.deadline = Duration::from_millis(50);
    {
        let mut data = fixture.data.lock().unwrap();
        data.status = Some(429);
        data.response_headers
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("1"));
    }
    let start = tokio::time::Instant::now();
    assert!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await
            .unwrap_err()
            .to_string()
            .contains("deadline")
    );
    fixture.source.deadline = Duration::from_secs(3);
    fixture.data.lock().unwrap().status = None;
    let package = fixture
        .source
        .fetch(&address(0), CancellationToken::new())
        .await
        .unwrap();
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert_eq!(package.files(), &content(0));
    assert_eq!(fixture.data.lock().unwrap().requests.len(), 5);
}

#[tokio::test]
async fn connection_failures_recover_within_the_same_three_attempt_budget() {
    use tokio::io::AsyncReadExt;
    for failures in [1, 2, 3] {
        let mut fixture = Fixture::start().await;
        fixture.server.abort();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        fixture.source.endpoint =
            Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let data = fixture.data.clone();
        let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = dropped.clone();
        fixture.server = tokio::spawn(async move {
            for _ in 0..failures {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0; 1024];
                let n = stream.read(&mut request).await.unwrap();
                assert!(request[..n].starts_with(b"GET /repos/owner/repo/git/trees/"));
                observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                drop(stream);
            }
            axum::serve(listener, Router::new().fallback(handler).with_state(data))
                .await
                .unwrap();
        });
        let result = fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await;
        assert_eq!(dropped.load(std::sync::atomic::Ordering::SeqCst), failures);
        if failures < 3 {
            assert_eq!(result.unwrap().files(), &content(0));
            assert_eq!(fixture.data.lock().unwrap().requests.len(), 4);
        } else {
            assert!(matches!(result, Err(Error::Adapter(_))));
            assert!(fixture.data.lock().unwrap().requests.is_empty());
        }
    }
}

#[tokio::test]
async fn later_calls_cannot_bypass_an_observed_rate_limit() {
    let fixture = Fixture::start().await;
    {
        let mut data = fixture.data.lock().unwrap();
        data.status = Some(429);
        data.response_headers
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("61"));
    }
    for _ in 0..2 {
        assert!(matches!(
            fixture
                .source
                .fetch(&address(0), CancellationToken::new())
                .await,
            Err(Error::Transient)
        ));
    }
    assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
}

#[test]
fn shared_retry_decisions_match_the_pinned_cases_and_documented_differences() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../tests/fixtures/hermes_github_retry.json")).unwrap();
    let policy = RetryPolicy::try_new(Duration::from_secs(1)).unwrap();
    for case in cases {
        let mut waits = vec![];
        let mut status = 0;
        let mut attempts = 0;
        for (attempt, row) in case["responses"].as_array().unwrap().iter().enumerate() {
            attempts += 1;
            status = row["status"].as_u64().unwrap() as u16;
            let wait = if status == 0 {
                policy.transport_wait(attempt)
            } else {
                let mut headers = header::HeaderMap::new();
                for (key, value) in row["headers"].as_object().unwrap() {
                    headers.insert(
                        header::HeaderName::from_bytes(key.as_bytes()).unwrap(),
                        header::HeaderValue::from_str(value.as_str().unwrap()).unwrap(),
                    );
                }
                policy.response_wait(
                    reqwest::StatusCode::from_u16(status).unwrap(),
                    &headers,
                    attempt,
                    UNIX_EPOCH + Duration::from_secs(1_700_000_000),
                )
            };
            if let Some(wait) = wait {
                waits.push(wait.as_secs());
            } else {
                break;
            }
        }
        assert_eq!(
            json!({"waits":waits,"status":status,"attempts":attempts}),
            case["kirin"],
            "{}",
            case["id"]
        );
    }
}

#[tokio::test]
async fn interrupted_response_bodies_are_discarded_before_retry() {
    for failures in [1, 2, 3] {
        let fixture = Fixture::start().await;
        fixture.data.lock().unwrap().broken_bodies = failures;
        let result = fixture
            .source
            .fetch(&address(1), CancellationToken::new())
            .await;
        if failures < 3 {
            assert_eq!(result.unwrap().files(), &content(1));
            assert_eq!(fixture.data.lock().unwrap().requests.len(), 4 + failures);
        } else {
            assert!(matches!(result, Err(Error::Adapter(_))));
            assert_eq!(fixture.data.lock().unwrap().requests.len(), 3);
        }
    }
}

#[tokio::test]
async fn update_checks_recover_the_head_and_keep_the_store_unchanged() {
    let fixture = Fixture::start().await;
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("store")).unwrap();
    let package = fixture
        .source
        .fetch(&address(0), CancellationToken::new())
        .await
        .unwrap();
    store
        .install(
            &ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap(),
            0,
        )
        .unwrap();
    let before = std::fs::read(root.path().join("store/manifest.json")).unwrap();
    {
        let mut data = fixture.data.lock().unwrap();
        data.requests.clear();
        data.head = Some(json!([{"sha":address(1).commit()}]));
        // Both head discovery and the subsequent pinned tree need a retry.
        data.script = [503, 200, 502].into();
    }
    let report = fixture
        .source
        .check_updates(&store, None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.updates()[0].status(), UpdateStatus::UpdateAvailable);
    assert_eq!(report.updates()[0].bundle().unwrap().files(), &content(1));
    assert_eq!(report.store_revision(), 1);
    assert_eq!(
        std::fs::read(root.path().join("store/manifest.json")).unwrap(),
        before
    );
    let (revision, installed) = SkillStore::try_open(root.path().join("store"))
        .unwrap()
        .packages()
        .unwrap();
    assert_eq!(revision, 1);
    assert_eq!(installed[0].files(), &content(0));
    let data = fixture.data.lock().unwrap();
    assert_eq!(data.requests.len(), 7);
    assert_eq!(data.requests[0], data.requests[1]);
    assert_eq!(data.requests[2], data.requests[3]);
}

#[derive(Clone, Debug)]
enum Command {
    FetchInstall {
        version: u8,
        failures: u8,
        stale: bool,
    },
    Remove,
    Reopen,
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn retry_and_install_histories_preserve_the_independent_persistent_model(commands in prop::collection::vec(
        prop_oneof![5 => (0u8..3, 0u8..4, any::<bool>()).prop_map(|(version, failures, stale)| Command::FetchInstall {version, failures, stale}),
            2 => Just(Command::Remove), 1 => Just(Command::Reopen)], 1..17)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let fixture = Fixture::start().await;
            let root = tempfile::tempdir().unwrap();
            let mut store = SkillStore::try_new(root.path().join("store")).unwrap();
            let mut active = None;
            let mut revision = 0u64;
            for (step, command) in commands.iter().enumerate() {
                let before = std::fs::read(root.path().join("store/manifest.json")).unwrap();
                let objects = std::fs::read_dir(root.path().join("store/objects")).unwrap().count();
                let old_revision = revision;
                match *command {
                    Command::FetchInstall {version, failures, stale} => {
                        {
                            let mut data = fixture.data.lock().unwrap();
                            data.requests.clear();
                            data.script = std::iter::repeat_n(503, usize::from(failures)).collect();
                        }
                        let result = fixture.source.fetch(&address(version), CancellationToken::new()).await;
                        let expected_requests = if failures == 3 { 3 } else { 4 + usize::from(failures) };
                        assert_eq!(fixture.data.lock().unwrap().requests.len(), expected_requests, "step {step} {command:?}");
                        if failures == 3 {
                            assert!(matches!(result, Err(Error::Transient)), "step {step} {command:?}");
                        } else {
                            let package = result.unwrap();
                            assert_eq!(package.files(), &content(version));
                            assert_eq!(package.revision(), Some(address(version).commit()));
                            let result = store.install(&ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap(), if stale {revision + 1} else {revision});
                            if stale { assert!(matches!(result, Err(Error::Conflict)), "step {step} {command:?}"); }
                            else {
                                if active != Some(version) { revision += 1; }
                                active = Some(version);
                                assert_eq!(result.unwrap(), revision);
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
                    assert_eq!(std::fs::read_dir(root.path().join("store/objects")).unwrap().count(), objects);
                }
                store = SkillStore::try_open(root.path().join("store")).unwrap();
                let (actual_revision, packages) = store.packages().unwrap();
                assert_eq!(actual_revision, revision, "step {step} {command:?}");
                assert_eq!(packages.len(), usize::from(active.is_some()));
                if let Some(version) = active {
                    assert_eq!(packages[0].files(), &content(version));
                    assert_eq!(packages[0].revision(), Some(address(version).commit()));
                }
            }
        });
    }
}

#[test]
fn retry_policy_validates_backoff_and_honors_server_delay_boundaries() {
    for delay in [Duration::ZERO, Duration::from_millis(1001), Duration::MAX] {
        assert!(RetryPolicy::try_new(delay).is_err());
    }
    let policy = RetryPolicy::try_new(Duration::from_secs(1)).unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let status = reqwest::StatusCode::TOO_MANY_REQUESTS;
    for (raw, expected) in [
        ("0", Some(1)),
        ("3", Some(3)),
        ("60", Some(60)),
        ("61", None),
        ("18446744073709551616", None),
        ("-1", None),
        ("1.5", None),
        ("NaN", None),
        ("", None),
        ("Tue, 14 Nov 2023 22:13:23 GMT", Some(3)),
    ] {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::RETRY_AFTER,
            header::HeaderValue::from_str(raw).unwrap(),
        );
        assert_eq!(
            policy.response_wait(status, &headers, 0, now),
            expected.map(Duration::from_secs),
            "{raw}"
        );
        assert_eq!(policy.response_wait(status, &headers, 2, now), None);
    }
    let mut headers = header::HeaderMap::new();
    headers.insert(
        "x-ratelimit-remaining",
        header::HeaderValue::from_static("0"),
    );
    for (raw, expected) in [
        ("1700000005", Some(5)),
        ("1699999999", Some(1)),
        ("1700000060", Some(60)),
        ("1700000061", None),
        ("+1700000001", None),
        ("bad", None),
        ("18446744073709551615", None),
    ] {
        headers.insert(
            "x-ratelimit-reset",
            header::HeaderValue::from_str(raw).unwrap(),
        );
        assert_eq!(
            policy.response_wait(status, &headers, 0, now),
            expected.map(Duration::from_secs),
            "{raw}"
        );
    }
    assert_eq!(
        policy.response_wait(status, &header::HeaderMap::new(), 0, now),
        Some(Duration::from_secs(60))
    );
    assert_eq!(
        policy.response_wait(status, &header::HeaderMap::new(), 1, now),
        None
    );
}

#[tokio::test]
async fn waiting_is_cancelled_or_deadline_bounded_without_another_request() {
    for hint in [Some("1"), None] {
        let mut fixture = Fixture::start().await;
        {
            let mut data = fixture.data.lock().unwrap();
            data.status = Some(429);
            data.unhinted_rate = true;
            if let Some(raw) = hint {
                data.response_headers
                    .insert(header::RETRY_AFTER, header::HeaderValue::from_static(raw));
            }
        }
        let cancel = CancellationToken::new();
        let selected = address(0);
        let trigger = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel.cancel();
        };
        let (result, _) = tokio::join!(fixture.source.fetch(&selected, cancel.clone()), trigger);
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
        fixture.source.deadline = Duration::from_millis(50);
        let error = fixture
            .source
            .fetch(&selected, CancellationToken::new())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("deadline"));
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
    }
}

#[tokio::test]
async fn oversized_or_malformed_rate_delays_terminate_without_retry() {
    for hint in ["61", "invalid", "999999999999999999999999999999"] {
        let fixture = Fixture::start().await;
        {
            let mut data = fixture.data.lock().unwrap();
            data.status = Some(429);
            data.response_headers.insert(
                header::RETRY_AFTER,
                header::HeaderValue::from_str(hint).unwrap(),
            );
        }
        assert!(matches!(
            fixture
                .source
                .fetch(&address(0), CancellationToken::new())
                .await,
            Err(Error::Transient)
        ));
        assert_eq!(fixture.data.lock().unwrap().requests.len(), 1);
    }
}

#[tokio::test]
async fn retries_recover_without_changing_pinned_requests_or_credentials() {
    for statuses in [vec![503], vec![500, 502], vec![429], vec![503, 200, 502]] {
        let fixture = Fixture::start().await;
        fixture.data.lock().unwrap().script = statuses.clone().into();
        let package = fixture
            .source
            .fetch(&address(1), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(package.files(), &content(1));
        assert_eq!(package.revision(), Some(address(1).commit()));
        let data = fixture.data.lock().unwrap();
        let failed = statuses.iter().filter(|s| **s != 200).count();
        assert_eq!(data.requests.len(), 4 + failed);
        for (url, accept, authorization) in &data.requests {
            assert_eq!(authorization, "Bearer test-secret");
            if url.contains("trees") {
                assert_eq!(
                    url,
                    &format!(
                        "/repos/owner/repo/git/trees/{}?recursive=1",
                        address(1).commit()
                    )
                );
                assert_eq!(accept, "application/vnd.github+json");
            } else {
                assert!(url.starts_with("/repos/owner/repo/git/blobs/"));
                assert_eq!(accept, "application/vnd.github.raw+json");
            }
        }
    }
}

#[tokio::test]
async fn retry_budget_stops_at_three_and_permanent_errors_stop_immediately() {
    for (status, attempts) in [(503, 3), (429, 3), (401, 1), (403, 1), (404, 1), (302, 1)] {
        let fixture = Fixture::start().await;
        fixture.data.lock().unwrap().status = Some(status);
        let error = fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(
            matches!(error, Error::Transient),
            status == 429 || status == 503
        );
        assert_eq!(
            fixture.data.lock().unwrap().requests.len(),
            attempts,
            "{status}"
        );
        assert!(!error.to_string().contains("secret"));
    }
}
