use super::*;
use std::collections::VecDeque;
use std::future::Future;
use tokio::time::Instant;

type Script = Arc<Mutex<VecDeque<Value>>>;
type Observed = Arc<Mutex<Vec<(String, Instant)>>>;
struct RetryRegistry {
    source: ClawHubSource,
    rows: Script,
    observed: Observed,
    task: tokio::task::JoinHandle<()>,
}
impl RetryRegistry {
    async fn new(zip: bool, rows: Vec<Value>) -> Self {
        let fallback = rows.iter().any(|row| row["fallback"] == true);
        let rows: Script = Arc::new(Mutex::new(rows.into()));
        let observed: Observed = Default::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let script = rows.clone();
        let calls = observed.clone();
        let app = Router::new().fallback(get(move |request: Request<Body>| {
            let script = script.clone();
            let calls = calls.clone();
            async move {
                let path = request.uri().path_and_query().unwrap().as_str().to_owned();
                if zip && path == "/api/v1/skills/research" {
                    return Response::builder()
                        .body(Body::from(r#"{"latestVersion":{"version":"v1"}}"#))
                        .unwrap();
                }
                if zip && !path.starts_with("/api/v1/download?") {
                    if fallback && path == "/api/v1/skills/research/versions/v1" {
                        return Response::builder()
                            .body(Body::from(
                                serde_json::to_vec(
                                    &json!({"version":"v1", "files":{"SKILL.md":SKILL}}),
                                )
                                .unwrap(),
                            ))
                            .unwrap();
                    }
                    return Response::builder().status(404).body(Body::empty()).unwrap();
                }
                calls.lock().unwrap().push((path, Instant::now()));
                let row = script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(json!({"status":500}));
                let status = row["status"].as_u64().unwrap();
                let mut response =
                    Response::builder().status(if status == 0 { 200 } else { status as u16 });
                if let Some(after) = row["retry_after"].as_str() {
                    response = response.header("retry-after", after);
                }
                if let Some(location) = row["location"].as_str() {
                    response = response.header("location", location);
                }
                if row["oversized"] == true {
                    return response
                        .body(Body::from(vec![b'x'; 26 * 1024 * 1024]))
                        .unwrap();
                }
                if row["malformed"] == true {
                    return response.body(Body::from("{")).unwrap();
                }
                // A truncated response exercises a transport failure.
                if status == 0 {
                    return response
                        .header("content-length", "1024")
                        .body(Body::from("x"))
                        .unwrap();
                }
                let bytes = if zip && status == 200 {
                    archive(&[("SKILL.md", SKILL.as_bytes())])
                } else {
                    serde_json::to_vec(&row["data"]).unwrap()
                };
                response.body(Body::from(bytes)).unwrap()
            }
        }));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut source = ClawHubSource::try_new(Duration::from_secs(120)).unwrap();
        source.base = Url::parse(&format!(
            "http://skills.example.org:{}/api/v1/",
            address.port()
        ))
        .unwrap();
        source.http.test_addresses = Some(BTreeMap::from([(
            "skills.example.org".into(),
            vec![address],
        )]));
        Self {
            source,
            rows,
            observed,
            task,
        }
    }
}
impl Drop for RetryRegistry {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Let loopback I/O progress on a real clock, then advance the retry clock in
/// small increments. Pausing for the entire test can auto-expire socket timers.
pub(super) async fn drive<T>(operation: impl Future<Output = T>) -> T {
    tokio::pin!(operation);
    for _ in 0..1_000 {
        tokio::select! {
            biased;
            result = &mut operation => return result,
            _ = tokio::time::sleep(Duration::from_millis(2)) => {
                tokio::time::pause();
                tokio::time::advance(Duration::from_millis(250)).await;
                tokio::time::resume();
            }
        }
    }
    panic!("operation exceeded the deterministic retry test budget")
}

fn fixtures() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/hermes_clawhub_retries.json"
    ))
    .unwrap()
}
fn assert_requests(case: &Value, observed: &[(String, Instant)]) {
    assert_eq!(
        observed.len(),
        case["rows"].as_array().unwrap().len(),
        "{}",
        case["id"]
    );
    // Each reference sleep separates the corresponding pair of attempts. Page
    // successes in multi-page walks add request pairs with no retry delay.
    let rows = case["rows"].as_array().unwrap();
    let mut waits = case["delays"].as_array().unwrap().iter();
    for (n, pair) in observed.windows(2).enumerate() {
        if rows[n]["status"] != 200 {
            let expected = waits.next().unwrap().as_f64().unwrap();
            let elapsed = pair[1].1.duration_since(pair[0].1).as_secs_f64();
            assert!(
                elapsed >= expected,
                "{}: retry {n} occurred early: {elapsed} < {expected}",
                case["id"]
            );
            assert!(
                elapsed < expected + 1.0,
                "{}: retry {n} waited too long: {elapsed}",
                case["id"]
            );
            assert_eq!(pair[0].0, pair[1].0, "retry must retain the same URL");
        }
    }
    assert!(waits.next().is_none());
}

#[tokio::test]
async fn shared_catalog_retry_histories_match_pinned_attempts_delays_and_results() {
    for case in fixtures()["catalog"].as_array().unwrap() {
        let r = RetryRegistry::new(false, case["rows"].as_array().unwrap().clone()).await;
        let report = drive(r.source.catalog(
            case["max_items"].as_u64().unwrap() as usize,
            CancellationToken::new(),
        ))
        .await
        .unwrap();
        let slugs: Vec<_> = report
            .entries()
            .iter()
            .map(|e| e.address().slug())
            .collect();
        assert_eq!(json!(slugs), case["slugs"], "{}", case["id"]);
        assert_eq!(serde_json::to_value(report.stop()).unwrap(), case["stop"]);
        assert_requests(case, &r.observed.lock().unwrap());
        assert!(r.rows.lock().unwrap().is_empty());
        let count = r.observed.lock().unwrap().len();
        r.rows
            .lock()
            .unwrap()
            .push_back(json!({"status":200,"data":{"items":[{"slug":"fresh"}]}}));
        let next = drive(r.source.catalog(0, CancellationToken::new()))
            .await
            .unwrap();
        if case["stop"] == "exhausted" {
            assert_eq!(r.observed.lock().unwrap().len(), count);
            assert_eq!(next.entries().len(), report.entries().len());
        } else {
            assert_eq!(r.observed.lock().unwrap().len(), count + 1);
            assert_eq!(next.entries()[0].address().slug(), "fresh");
        }
    }
}

#[tokio::test]
async fn shared_zip_retry_histories_match_pinned_attempts_delays_and_fallback() {
    for case in fixtures()["zip"].as_array().unwrap() {
        let r = RetryRegistry::new(true, case["rows"].as_array().unwrap().clone()).await;
        let id = ClawHubSkill::try_new("research").unwrap();
        let package = drive(r.source.fetch(&id, CancellationToken::new()))
            .await
            .unwrap();
        assert_eq!(
            package.is_some(),
            case["success"].as_bool().unwrap(),
            "{}",
            case["id"]
        );
        assert_requests(case, &r.observed.lock().unwrap());
        assert!(r.rows.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn validation_failures_never_retry_or_enter_the_catalog_cache() {
    for zip in [false, true] {
        let mut cases = vec![
            json!({"status":302,"location":"http://127.0.0.1/private"}),
            json!({"status":200,"oversized":true}),
        ];
        if !zip {
            cases.extend([
                json!({"status":200,"malformed":true}),
                json!({"status":200,"data":[]}),
            ]);
        }
        for row in cases {
            let r = RetryRegistry::new(zip, vec![row]).await;
            if zip {
                assert!(matches!(
                    drive(r.source.fetch(
                        &ClawHubSkill::try_new("research").unwrap(),
                        CancellationToken::new()
                    ))
                    .await,
                    Err(Error::Invalid(_))
                ));
            } else {
                assert!(matches!(
                    drive(r.source.catalog(1, CancellationToken::new())).await,
                    Err(Error::Invalid(_))
                ));
                r.rows
                    .lock()
                    .unwrap()
                    .push_back(json!({"status":200,"data":{"items":[{"slug":"recovered"}]}}));
                let report = r.source.catalog(1, CancellationToken::new()).await.unwrap();
                assert_eq!(report.entries()[0].address().slug(), "recovered");
            }
            assert_eq!(r.observed.lock().unwrap().len(), if zip { 1 } else { 2 });
        }
    }
}

#[tokio::test]
async fn backoff_is_cancelled_or_deadlined_without_later_requests_or_cache_writes() {
    for zip in [false, true] {
        for cancel_during_wait in [false, true] {
            let mut r =
                RetryRegistry::new(zip, vec![json!({"status":429,"retry_after":"15"})]).await;
            r.source.http.deadline = Duration::from_secs(1);
            let cancel = CancellationToken::new();
            let id = ClawHubSkill::try_new("research").unwrap();
            let operation = async {
                if zip {
                    r.source.fetch(&id, cancel.clone()).await.map(|_| ())
                } else {
                    r.source.catalog(0, cancel.clone()).await.map(|_| ())
                }
            };
            tokio::pin!(operation);
            // Both retries wait at least two seconds. Let the response be read
            // and the backoff start without advancing the clock first.
            tokio::select! {
                biased;
                result = &mut operation => panic!("ended before backoff: {result:?}"),
                _ = tokio::time::sleep(Duration::from_millis(30)) => (),
            }
            assert_eq!(r.observed.lock().unwrap().len(), 1);
            if cancel_during_wait {
                cancel.cancel();
            }
            let result = drive(&mut operation).await;
            if cancel_during_wait {
                assert!(matches!(result, Err(Error::Cancelled)));
            } else {
                assert!(
                    matches!(result, Err(Error::Adapter(message)) if message == "well-known acquisition deadline")
                );
            }
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(30)).await;
            tokio::time::resume();
            assert_eq!(r.observed.lock().unwrap().len(), 1);
            r.rows
                .lock()
                .unwrap()
                .push_back(json!({"status":200,"data":{"items":[{"slug":"recovered"}]}}));
            if zip {
                assert!(
                    r.source
                        .fetch(&id, CancellationToken::new())
                        .await
                        .unwrap()
                        .is_some()
                );
            } else {
                assert_eq!(
                    r.source
                        .catalog(1, CancellationToken::new())
                        .await
                        .unwrap()
                        .entries()[0]
                        .address()
                        .slug(),
                    "recovered"
                );
            }
            assert_eq!(r.observed.lock().unwrap().len(), 2);
        }
    }
}

#[derive(Clone, Debug)]
enum RetryCommand {
    Read {
        failures: u8,
        partial: bool,
        status: u16,
    },
    Corrupt,
    Cancel,
    Expire,
}
fn retry_command() -> impl proptest::strategy::Strategy<Value = RetryCommand> {
    use proptest::prelude::*;
    prop_oneof![
        6 => (0..=5u8, any::<bool>(), prop::sample::select(vec![0u16, 404, 429, 500, 503]))
            .prop_map(|(failures, partial, status)| RetryCommand::Read { failures, partial, status }),
        1 => Just(RetryCommand::Corrupt),
        1 => Just(RetryCommand::Cancel),
        2 => Just(RetryCommand::Expire),
    ]
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]
    #[test]
    fn retry_histories_only_publish_complete_snapshots(commands in proptest::collection::vec(retry_command(), 1..25)) {
        use proptest::prelude::*;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let r = RetryRegistry::new(false, vec![]).await;
            // The independent model stores only the last complete version.
            // A partial/unavailable/rejected operation cannot replace it.
            let mut cached: Option<String> = None;
            for (step, command) in commands.iter().enumerate() {
                let before = r.observed.lock().unwrap().len();
                match command {
                    RetryCommand::Expire => {
                        tokio::time::pause();
                        tokio::time::advance(Duration::from_secs(21_601)).await;
                        tokio::time::resume();
                        cached = None;
                    }
                    RetryCommand::Cancel => {
                        let token = CancellationToken::new(); token.cancel();
                        prop_assert!(matches!(r.source.catalog(1, token).await, Err(Error::Cancelled)), "step {step}: {command:?}");
                        prop_assert_eq!(r.observed.lock().unwrap().len(), before);
                    }
                    RetryCommand::Corrupt | RetryCommand::Read { .. } => {
                        let slug = format!("version-{step}");
                        let (failures, partial, status) = match command {
                            RetryCommand::Read { failures, partial, status } => (*failures as usize, *partial, *status),
                            _ => (0, false, 200),
                        };
                        let corrupt = matches!(command, RetryCommand::Corrupt);
                        let mut rows: Vec<_> = (0..failures).map(|_| json!({"status":status})).collect();
                        rows.push(if corrupt { json!({"status":200,"malformed":true}) }
                            else { json!({"status":200,"data":{"items":[{"slug":slug}],"nextCursor":if partial { Some("next") } else { None }}}) });
                        let row_count = rows.len();
                        *r.rows.lock().unwrap() = rows.into();
                        let expected_requests = if cached.is_some() { 0 } else { row_count.min(5) };
                        let result = drive(r.source.catalog(1, CancellationToken::new())).await;
                        prop_assert_eq!(r.observed.lock().unwrap().len() - before, expected_requests, "step {}: {:?}", step, command);
                        prop_assert_eq!(r.rows.lock().unwrap().len(), row_count - expected_requests, "step {}: {:?}", step, command);
                        if cached.is_none() && corrupt {
                            prop_assert!(matches!(result, Err(Error::Invalid(_))), "step {step}: {command:?}");
                        } else {
                            let report = result.unwrap();
                            let expected_slug = cached.clone().or_else(|| (failures < 5).then_some(slug.clone()));
                            prop_assert_eq!(report.entries().first().map(|e| e.address().slug()), expected_slug.as_deref(), "step {}: {:?}", step, command);
                            let stop = if cached.is_some() { ClawHubCatalogStop::Exhausted }
                                else if failures == 5 { ClawHubCatalogStop::Unavailable }
                                else if partial { ClawHubCatalogStop::Limit }
                                else { ClawHubCatalogStop::Exhausted };
                            prop_assert_eq!(report.stop(), stop, "step {}: {:?}", step, command);
                            if cached.is_none() && failures < 5 && !partial { cached = Some(slug); }
                        }
                    }
                }
            }
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn exhausted_or_failed_zip_uses_checked_version_files() {
    for status in [0, 404, 429, 503] {
        let rows =
            vec![json!({"status":status,"fallback":true}); if status == 429 { 3 } else { 1 }];
        let r = RetryRegistry::new(true, rows).await;
        let id = ClawHubSkill::try_new("research").unwrap();
        let package = drive(r.source.fetch(&id, CancellationToken::new()))
            .await
            .unwrap()
            .unwrap();
        assert!(package.files().contains_key("SKILL.md"));
        assert_eq!(
            r.observed.lock().unwrap().len(),
            if status == 429 { 3 } else { 1 }
        );
        assert!(r.rows.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn interactive_budget_bounds_failure_resets_and_retry_waits() {
    let mut rows = vec![];
    for page in 0..32 {
        rows.push(json!({"status":503}));
        rows.push(json!({"status":200,"data":{"items":[{"slug":format!("page-{page}")}],"nextCursor":format!("cursor-{page}")}}));
    }
    let r = RetryRegistry::new(false, rows).await;
    let start = Instant::now();
    let report = drive(r.source.catalog(100, CancellationToken::new()))
        .await
        .unwrap();
    assert_eq!(report.stop(), ClawHubCatalogStop::Budget);
    assert!(!report.entries().is_empty());
    assert!(start.elapsed() < Duration::from_secs(13));
    let count = r.observed.lock().unwrap().len();
    assert!(count < 64);
    *r.rows.lock().unwrap() =
        vec![json!({"status":200,"data":{"items":[{"slug":"recovered"}]}})].into();
    let report = r.source.catalog(1, CancellationToken::new()).await.unwrap();
    assert_eq!(report.entries()[0].address().slug(), "recovered");
    assert_eq!(r.observed.lock().unwrap().len(), count + 1);
}

#[tokio::test]
async fn nonfinite_retry_after_is_malformed_and_huge_finite_values_are_capped() {
    for (header, seconds) in [("NaN", 5), ("inf", 5), ("-inf", 5), ("1e300", 15)] {
        let case = json!({"id":header,"rows":[{"status":429,"retry_after":header},{"status":200}],"delays":[seconds]});
        let r = RetryRegistry::new(true, case["rows"].as_array().unwrap().clone()).await;
        let id = ClawHubSkill::try_new("research").unwrap();
        assert!(
            drive(r.source.fetch(&id, CancellationToken::new()))
                .await
                .unwrap()
                .is_some()
        );
        assert_requests(&case, &r.observed.lock().unwrap());
    }
}
