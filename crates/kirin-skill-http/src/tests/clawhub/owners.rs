use super::retries::drive;
use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::Instant;

type Scripts = Arc<Mutex<BTreeMap<String, VecDeque<Value>>>>;
type Requests = Arc<Mutex<Vec<(String, Instant)>>>;
struct OwnersRegistry {
    source: ClawHubSource,
    scripts: Scripts,
    requests: Requests,
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}
struct Active(Arc<AtomicUsize>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl OwnersRegistry {
    async fn new() -> Self {
        let scripts: Scripts = Default::default();
        let requests: Requests = Default::default();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (rows, observed, count, maximum) = (
            scripts.clone(),
            requests.clone(),
            active.clone(),
            peak.clone(),
        );
        let app = Router::new().fallback(get(move |request: Request<Body>| {
            let (rows, observed, count, maximum) = (
                rows.clone(),
                observed.clone(),
                count.clone(),
                maximum.clone(),
            );
            async move {
                let path = request.uri().path_and_query().unwrap().as_str().to_owned();
                let n = count.fetch_add(1, Ordering::SeqCst) + 1;
                maximum.fetch_max(n, Ordering::SeqCst);
                let _active = Active(count);
                let row = rows
                    .lock()
                    .unwrap()
                    .get_mut(&path)
                    .and_then(VecDeque::pop_front)
                    .unwrap_or(json!({"status":404}));
                if let Some(ms) = row["observe_wait_ms"].as_u64() {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                observed.lock().unwrap().push((path, Instant::now()));
                if let Some(ms) = row["wait_ms"].as_u64() {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                let status = row["status"].as_u64().unwrap();
                let mut response =
                    Response::builder().status(if status == 0 { 200 } else { status as u16 });
                if let Some(after) = row["retry_after"].as_str() {
                    response = response.header("retry-after", after);
                }
                if let Some(location) = row["location"].as_str() {
                    response = response.header("location", location);
                }
                if status == 0 {
                    return response
                        .header("content-length", "1024")
                        .body(Body::from("x"))
                        .unwrap();
                }
                let bytes = if row["malformed"] == true {
                    b"{".to_vec()
                } else if row["oversized"] == true {
                    vec![b'x'; 4_000_001]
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
            scripts,
            requests,
            active,
            peak,
            task,
        }
    }
    fn script(&self, slug: &str, rows: Vec<Value>) {
        self.scripts
            .lock()
            .unwrap()
            .insert(format!("/api/v1/skills/{slug}"), rows.into());
    }
}
impl Drop for OwnersRegistry {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn catalog(slugs: &[&str]) -> ClawHubCatalog {
    ClawHubCatalog::try_new(
        slugs
            .iter()
            .map(|slug| {
                ClawHubEntry::try_new(
                    ClawHubSkill::try_new(slug).unwrap(),
                    format!("Name {slug}"),
                    "Description".into(),
                    vec!["tag".into()],
                )
                .unwrap()
            })
            .collect(),
        ClawHubCatalogStop::Limit,
    )
    .unwrap()
}
fn options(workers: usize, ms: u64) -> ClawHubOwnerOptions {
    ClawHubOwnerOptions::try_new(workers, Duration::from_millis(ms)).unwrap()
}

#[tokio::test]
async fn shared_owner_retry_histories_match_pinned_attempts_delays_and_results() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/hermes_clawhub_owners.json"
    ))
    .unwrap();
    for case in cases.as_array().unwrap() {
        let r = OwnersRegistry::new().await;
        r.script("research", case["rows"].as_array().unwrap().clone());
        let original = catalog(&["research"]);
        let report = drive(r.source.enrich_owners(
            &original,
            &options(1, 110_000),
            CancellationToken::new(),
        ))
        .await
        .unwrap();
        let entry = &report.catalog().entries()[0];
        assert_eq!(
            json!(entry.address().owner()),
            case["owner"],
            "{}",
            case["id"]
        );
        assert_eq!(report.processed(), 1);
        assert_eq!(report.eligible(), 1);
        assert_eq!(report.enriched(), usize::from(case["owner"].is_string()));
        assert_eq!(report.stop(), ClawHubOwnerStop::Exhausted);
        assert_eq!(entry.name(), original.entries()[0].name());
        assert_eq!(entry.description(), original.entries()[0].description());
        assert_eq!(entry.tags(), original.entries()[0].tags());
        assert!(original.entries()[0].address().owner().is_none());
        let calls = r.requests.lock().unwrap();
        assert_eq!(
            calls.len(),
            case["rows"].as_array().unwrap().len(),
            "{}",
            case["id"]
        );
        for (pair, delay) in calls.windows(2).zip(case["delays"].as_array().unwrap()) {
            let expected = delay.as_f64().unwrap();
            let actual = pair[1].1.duration_since(pair[0].1).as_secs_f64();
            assert!(
                actual >= expected && actual < expected + 1.0,
                "{}: {actual} vs {expected}",
                case["id"]
            );
            assert_eq!(pair[0].0, pair[1].0);
        }
        assert!(r.scripts.lock().unwrap().values().all(VecDeque::is_empty));
    }
}

#[test]
fn owner_options_and_reports_cannot_deserialize_invalid_states() {
    for (workers, ms) in [(0, 1), (31, 1), (1, 0), (1, 120_001)] {
        assert!(ClawHubOwnerOptions::try_new(workers, Duration::from_millis(ms)).is_err());
        assert!(
            serde_json::from_value::<ClawHubOwnerOptions>(
                json!({"max_workers":workers,"budget_ms":ms})
            )
            .is_err()
        );
    }
    let valid = serde_json::to_value(options(30, 120_000)).unwrap();
    assert!(serde_json::from_value::<ClawHubOwnerOptions>(valid).is_ok());
    let base = json!({"catalog":catalog(&["research"]),"eligible":1,"processed":1,"enriched":0,"stop":"exhausted"});
    assert!(serde_json::from_value::<ClawHubOwnerReport>(base.clone()).is_ok());
    for (key, value) in [
        ("processed", json!(2)),
        ("enriched", json!(1)),
        ("eligible", json!(0)),
        ("stop", json!("failure_limit")),
        ("stop", json!("budget")),
    ] {
        let mut bad = base.clone();
        bad[key] = value;
        assert!(
            serde_json::from_value::<ClawHubOwnerReport>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

#[tokio::test]
async fn owner_workers_are_bounded_and_existing_owners_are_skipped() {
    let r = OwnersRegistry::new().await;
    let original = catalog(&["one", "@known/two", "three", "four", "five"]);
    for slug in ["one", "three", "four", "five"] {
        r.script(slug, vec![json!({"status":200,"wait_ms":if slug == "one" {80} else {10},"data":{"owner":format!("owner-{slug}")}})]);
    }
    let report = r
        .source
        .enrich_owners(&original, &options(2, 5_000), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (report.eligible(), report.processed(), report.enriched()),
        (4, 4, 4)
    );
    assert_eq!(r.peak.load(Ordering::SeqCst), 2);
    assert_eq!(r.active.load(Ordering::SeqCst), 0);
    assert_eq!(r.requests.lock().unwrap().len(), 4);
    assert_eq!(
        report.catalog().entries()[1].address().identifier(),
        "@known/two"
    );
    assert_eq!(report.catalog().stop(), original.stop());
    for entry in report.catalog().entries() {
        let expected = if entry.address().slug() == "two" {
            "known".into()
        } else {
            format!("owner-{}", entry.address().slug())
        };
        assert_eq!(entry.address().owner(), Some(expected.as_str()));
    }
}

#[tokio::test]
async fn owner_request_timeout_retries_after_twenty_seconds() {
    let r = OwnersRegistry::new().await;
    r.script(
        "research",
        vec![
            json!({"status":200,"observe_wait_ms":1000,"wait_ms":30_000,"data":{"owner":"stale"}}),
            json!({"status":200,"data":{"owner":"alice"}}),
        ],
    );
    // The timeout starts before transport setup, rather than when the server
    // eventually observes the first request. Delaying that observation must
    // not shorten the measured twenty-second timeout plus two-second backoff.
    let started = Instant::now();
    let report = drive(r.source.enrich_owners(
        &catalog(&["research"]),
        &options(1, 60_000),
        CancellationToken::new(),
    ))
    .await
    .unwrap();
    assert_eq!(
        report.catalog().entries()[0].address().owner(),
        Some("alice")
    );
    assert_eq!(report.enriched(), 1);
    let calls = r.requests.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let elapsed = calls[1].1.duration_since(started).as_secs_f64();
    assert!((22.0..23.0).contains(&elapsed), "{elapsed}");
}

#[tokio::test]
async fn shared_owner_batch_skip_cutoff_and_reset_histories() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/hermes_clawhub_owner_batches.json"
    ))
    .unwrap();
    for case in cases.as_array().unwrap() {
        let r = OwnersRegistry::new().await;
        let known: Vec<_> = case["known"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as usize)
            .collect();
        let successes: Vec<_> = case["success"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as usize)
            .collect();
        let slugs: Vec<_> = (0..case["count"].as_u64().unwrap() as usize)
            .map(|i| {
                if known.contains(&i) {
                    format!("@known/skill-{i}")
                } else {
                    format!("skill-{i}")
                }
            })
            .collect();
        let original = catalog(&slugs.iter().map(String::as_str).collect::<Vec<_>>());
        for i in &successes {
            r.script(
                &format!("skill-{i}"),
                vec![json!({"status":200,"data":{"owner":"alice"}})],
            );
        }
        let report = r
            .source
            .enrich_owners(&original, &options(1, 10_000), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(serde_json::to_value(report.stop()).unwrap(), case["stop"]);
        assert_eq!(json!(report.processed()), case["processed"]);
        assert_eq!(json!(report.enriched()), case["enriched"]);
        assert_eq!(r.requests.lock().unwrap().len(), report.processed());
        for (i, entry) in report.catalog().entries().iter().enumerate() {
            let expected = if known.contains(&i) {
                Some("known")
            } else if successes.contains(&i) {
                Some("alice")
            } else {
                None
            };
            assert_eq!(
                entry.address().owner(),
                expected,
                "{} entry {i}",
                case["id"]
            );
        }
    }
}

#[tokio::test]
async fn owner_budget_cancel_deadline_and_rejections_do_not_start_later_requests() {
    for mode in [
        "budget", "cancel", "deadline", "redirect", "size", "owner", "slug",
    ] {
        let mut r = OwnersRegistry::new().await;
        let row = match mode {
            "redirect" => json!({"status":302,"location":"http://127.0.0.1/private"}),
            "size" => json!({"status":200,"oversized":true}),
            "owner" => json!({"status":200,"data":{"owner":"../outside"}}),
            "slug" => json!({"status":200,"data":{"slug":"other","owner":"alice"}}),
            _ => json!({"status":429,"retry_after":"99999999999999999999999999"}),
        };
        r.script(
            "research",
            vec![row, json!({"status":200,"data":{"owner":"alice"}})],
        );
        if mode == "deadline" {
            r.source.http.deadline = Duration::from_millis(100);
        }
        let original = catalog(&["research", "later"]);
        let token = CancellationToken::new();
        let opts = options(1, if mode == "budget" { 100 } else { 110_000 });
        let operation = r.source.enrich_owners(&original, &opts, token.clone());
        tokio::pin!(operation);
        if ["budget", "cancel", "deadline"].contains(&mode) {
            tokio::select! {
                biased;
                value = &mut operation => panic!("completed before first request: {mode}: {value:?}"),
                _ = tokio::time::sleep(Duration::from_millis(30)) => {}
            }
        }
        // Cancellation must win when requested.
        if mode == "cancel" {
            token.cancel();
        }
        let result = drive(operation).await;
        match mode {
            "budget" => {
                let report = result.unwrap();
                assert_eq!(report.stop(), ClawHubOwnerStop::Budget);
                assert_eq!(report.processed(), 0);
            }
            "cancel" => assert!(matches!(result, Err(Error::Cancelled))),
            "deadline" => assert!(matches!(result, Err(Error::Adapter(_)))),
            "slug" => assert!(matches!(result, Err(Error::Integrity))),
            _ => assert!(matches!(result, Err(Error::Invalid(_)))),
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(200)).await;
        tokio::time::resume();
        assert_eq!(r.requests.lock().unwrap().len(), 1, "{mode}");
        assert!(
            original
                .entries()
                .iter()
                .all(|e| e.address().owner().is_none())
        );
    }
}

#[tokio::test]
async fn owner_budget_retains_completed_entries_without_changing_catalog_cache() {
    let r = OwnersRegistry::new().await;
    r.scripts.lock().unwrap().insert("/api/v1/skills?limit=200".into(), vec![json!({"status":200,"data":{"items":[{"slug":"one"},{"slug":"two"}],"nextCursor":null}})].into());
    let original = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    r.script("one", vec![json!({"status":200,"data":{"owner":"alice"}})]);
    r.script(
        "two",
        vec![
            json!({"status":429,"retry_after":"10"}),
            json!({"status":200,"data":{"owner":"bob"}}),
        ],
    );
    let report = drive(r.source.enrich_owners(
        &original,
        &options(1, 1_000),
        CancellationToken::new(),
    ))
    .await
    .unwrap();
    assert_eq!((report.processed(), report.enriched()), (1, 1));
    assert_eq!(report.stop(), ClawHubOwnerStop::Budget);
    assert_eq!(
        report.catalog().entries()[0].address().owner(),
        Some("alice")
    );
    assert!(report.catalog().entries()[1].address().owner().is_none());
    let calls = r.requests.lock().unwrap().len();
    let cached = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    assert!(
        cached
            .entries()
            .iter()
            .all(|e| e.address().owner().is_none())
    );
    assert_eq!(r.requests.lock().unwrap().len(), calls);
    let recovered = r
        .source
        .enrich_owners(
            report.catalog(),
            &options(1, 5_000),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            recovered.eligible(),
            recovered.processed(),
            recovered.enriched()
        ),
        (1, 1, 1)
    );
    assert_eq!(
        recovered.catalog().entries()[1].address().owner(),
        Some("bob")
    );
}

#[derive(Debug, Clone)]
enum OwnerCommand {
    Enrich { successes: u8, transient: bool },
    PreCancel,
    Reset,
}

#[test]
fn owner_histories_match_an_independent_model_after_every_command() {
    use proptest::prelude::*;
    let commands = prop::collection::vec(
        prop_oneof![
            6 => (0u8..8,any::<bool>()).prop_map(|(successes,transient)|OwnerCommand::Enrich{successes,transient}),
            1 => Just(OwnerCommand::PreCancel),
            1 => Just(OwnerCommand::Reset),
        ],
        1..17,
    );
    let mut runner = proptest::test_runner::TestRunner::new(proptest::test_runner::Config {
        cases: 48,
        ..Default::default()
    });
    runner
        .run(&commands, |history| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let r = OwnersRegistry::new().await;
                    let mut current = catalog(&["one", "two", "@known/three"]);
                    // The model is only the expected owners. It does not call any
                    // production parser, enrichment, HTTP or cache transition helper.
                    let mut expected = [None, None, Some("known")];
                    for (step, command) in history.iter().enumerate() {
                        let before = serde_json::to_value(&current).unwrap();
                        let calls = r.requests.lock().unwrap().len();
                        match command {
                            OwnerCommand::Reset => {
                                current = catalog(&["one", "two", "@known/three"]);
                                expected = [None, None, Some("known")];
                            }
                            OwnerCommand::PreCancel => {
                                let token = CancellationToken::new();
                                token.cancel();
                                let result = r
                                    .source
                                    .enrich_owners(&current, &options(2, 60_000), token)
                                    .await;
                                prop_assert!(
                                    matches!(result, Err(Error::Cancelled)),
                                    "step {step}: {command:?}"
                                );
                                prop_assert_eq!(serde_json::to_value(&current).unwrap(), before);
                                prop_assert_eq!(r.requests.lock().unwrap().len(), calls);
                            }
                            OwnerCommand::Enrich {
                                successes,
                                transient,
                            } => {
                                let eligible =
                                    expected.iter().filter(|owner| owner.is_none()).count();
                                let mut enriched = 0;
                                for (i, (slug, owner)) in ["one", "two", "three"]
                                    .iter()
                                    .zip(expected.iter_mut())
                                    .enumerate()
                                {
                                    if owner.is_some() {
                                        continue;
                                    }
                                    let success = successes & (1 << i) != 0;
                                    let mut rows = vec![];
                                    if *transient {
                                        rows.push(json!({"status":503}));
                                    }
                                    rows.push(if success {
                                        json!({"status":200,"data":{"owner":"alice"}})
                                    } else {
                                        json!({"status":404})
                                    });
                                    r.script(slug, rows);
                                    if success {
                                        *owner = Some("alice");
                                        enriched += 1;
                                    }
                                }
                                let report = drive(r.source.enrich_owners(
                                    &current,
                                    &options(2, 60_000),
                                    CancellationToken::new(),
                                ))
                                .await
                                .unwrap();
                                prop_assert_eq!(
                                    (report.eligible(), report.processed(), report.enriched()),
                                    (eligible, eligible, enriched),
                                    "step {}: {:?}",
                                    step,
                                    command
                                );
                                prop_assert_eq!(report.stop(), ClawHubOwnerStop::Exhausted);
                                prop_assert_eq!(serde_json::to_value(&current).unwrap(), before);
                                prop_assert_eq!(
                                    r.requests.lock().unwrap().len() - calls,
                                    eligible * (1 + usize::from(*transient))
                                );
                                prop_assert!(
                                    r.scripts.lock().unwrap().values().all(VecDeque::is_empty)
                                );
                                let encoded = serde_json::to_value(&report).unwrap();
                                let decoded: ClawHubOwnerReport =
                                    serde_json::from_value(encoded).unwrap();
                                current = decoded.catalog().clone();
                            }
                        }
                        let actual: Vec<_> = current
                            .entries()
                            .iter()
                            .map(|e| e.address().owner())
                            .collect();
                        prop_assert_eq!(actual, expected.to_vec(), "step {}: {:?}", step, command);
                        prop_assert_eq!(current.stop(), ClawHubCatalogStop::Limit);
                    }
                    Ok(())
                })
        })
        .unwrap();
}
