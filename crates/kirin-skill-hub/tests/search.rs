use async_trait::async_trait;
use kirin_core::{Error, Result};
use kirin_skill_hub::*;
use serde_json::json;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn meta(id: &str, name: &str, trust: DiscoveryTrust) -> SkillMeta {
    SkillMeta::try_new(
        name.into(),
        "Description".into(),
        "github".into(),
        id.into(),
        trust,
        None,
    )
    .unwrap()
}
struct Source {
    descriptor: SourceDescriptor,
    delay: Duration,
    entries: Vec<SkillMeta>,
    fail: bool,
    calls: Arc<Mutex<Vec<String>>>,
    live: Arc<AtomicUsize>,
}
struct Active(Arc<AtomicUsize>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
#[async_trait]
impl SearchSource for Source {
    fn descriptor(&self) -> &SourceDescriptor {
        &self.descriptor
    }
    async fn search(
        &self,
        request: &SearchRequest,
        _: CancellationToken,
    ) -> Result<Vec<SkillMeta>> {
        self.calls.lock().unwrap().push(self.descriptor.id().into());
        self.live.fetch_add(1, Ordering::SeqCst);
        let _active = Active(self.live.clone());
        tokio::time::sleep(self.delay).await;
        if self.fail {
            return Err(Error::Adapter("PRIVATE remote error".into()));
        }
        Ok(self
            .entries
            .iter()
            .filter(|e| request.accepts_provider(e))
            .take(request.per_source_limit())
            .cloned()
            .collect())
    }
}
fn source(
    id: &str,
    ms: u64,
    entries: Vec<SkillMeta>,
    calls: &Arc<Mutex<Vec<String>>>,
    live: &Arc<AtomicUsize>,
) -> Arc<dyn SearchSource> {
    Arc::new(Source {
        descriptor: SourceDescriptor::try_new(id, false).unwrap(),
        delay: Duration::from_millis(ms),
        entries,
        fail: false,
        calls: calls.clone(),
        live: live.clone(),
    })
}
fn request(limit: usize) -> SearchRequest {
    SearchRequest::try_new("".into(), limit, 50, SearchFilter::all()).unwrap()
}

struct UnfilteredSource {
    descriptor: SourceDescriptor,
    entries: Vec<SkillMeta>,
}
#[async_trait]
impl SearchSource for UnfilteredSource {
    fn descriptor(&self) -> &SourceDescriptor {
        &self.descriptor
    }
    async fn search(&self, _: &SearchRequest, _: CancellationToken) -> Result<Vec<SkillMeta>> {
        Ok(self.entries.clone())
    }
}

#[tokio::test]
async fn adapter_contract_violations_cannot_bypass_limits_or_provider_filters() {
    let labelled = |id: &str, provider: Option<&str>| {
        SkillMeta::try_new(
            id.into(),
            String::new(),
            "github".into(),
            id.into(),
            DiscoveryTrust::Community,
            provider.map(str::to_owned),
        )
        .unwrap()
    };
    let source = |id: &str, entries| {
        Arc::new(UnfilteredSource {
            descriptor: SourceDescriptor::try_new(id, false).unwrap(),
            entries,
        }) as Arc<dyn SearchSource>
    };
    let hub = SkillHub::try_new(
        vec![
            source(
                "oversized",
                vec![
                    labelled("a", None),
                    labelled("b", None),
                    labelled("c", None),
                ],
            ),
            source(
                "unfiltered",
                vec![
                    labelled("wrong", Some("Other")),
                    labelled("right", Some("OpenAI")),
                ],
            ),
        ],
        Duration::from_secs(1),
    )
    .unwrap();
    let request = SearchRequest::try_new(
        String::new(),
        10,
        2,
        SearchFilter::try_new_provider("openai").unwrap(),
    )
    .unwrap();
    let report = hub
        .search(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        report
            .entries()
            .iter()
            .map(|e| e.identifier())
            .collect::<Vec<_>>(),
        ["right"]
    );
    assert!(matches!(
        report.observations()[0].outcome(),
        SearchOutcome::Failed
    ));
    assert!(matches!(
        report.observations()[1].outcome(),
        SearchOutcome::Completed { count: 1 }
    ));
}
#[tokio::test(start_paused = true)]
async fn completion_order_trust_deduplication_and_partial_deadline() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let live = Arc::new(AtomicUsize::new(0));
    let sources = vec![
        source(
            "github",
            30,
            vec![
                meta("same", "later", DiscoveryTrust::Trusted),
                meta("other", "same name", DiscoveryTrust::Community),
            ],
            &calls,
            &live,
        ),
        source(
            "lobehub",
            10,
            vec![
                meta("same", "first", DiscoveryTrust::Community),
                meta("different", "same name", DiscoveryTrust::Builtin),
            ],
            &calls,
            &live,
        ),
        source("browse-sh", 500, vec![], &calls, &live),
    ];
    let hub = SkillHub::try_new(sources, Duration::from_millis(100)).unwrap();
    let report = hub
        .search(&request(10), CancellationToken::new())
        .await
        .unwrap();
    let found: Vec<_> = report
        .entries()
        .iter()
        .map(|e| (e.identifier(), e.name()))
        .collect();
    assert_eq!(
        found,
        [
            ("different", "same name"),
            ("same", "later"),
            ("other", "same name")
        ]
    );
    assert!(matches!(
        report.observations()[2].outcome(),
        SearchOutcome::TimedOut
    ));
    assert_eq!(live.load(Ordering::SeqCst), 0);
    assert_eq!(calls.lock().unwrap().len(), 3);
}
#[tokio::test(start_paused = true)]
async fn cancellation_drops_running_sources_and_does_not_return_partial_success() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let live = Arc::new(AtomicUsize::new(0));
    let hub = SkillHub::try_new(
        vec![source("github", 500, vec![], &calls, &live)],
        Duration::from_secs(30),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let worker = tokio::spawn(async move { hub.search(&request(10), stop).await });
    tokio::task::yield_now().await;
    assert_eq!(live.load(Ordering::SeqCst), 1);
    cancel.cancel();
    assert!(matches!(worker.await.unwrap(), Err(Error::Cancelled)));
    assert_eq!(live.load(Ordering::SeqCst), 0);
    let pre = CancellationToken::new();
    pre.cancel();
    let hub = SkillHub::try_new(
        vec![source("github", 0, vec![], &calls, &live)],
        Duration::from_secs(1),
    )
    .unwrap();
    assert!(matches!(
        hub.search(&request(10), pre).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(calls.lock().unwrap().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn failure_is_observable_without_remote_error_text() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let live = Arc::new(AtomicUsize::new(0));
    let bad = Source {
        descriptor: SourceDescriptor::try_new("github", false).unwrap(),
        delay: Duration::ZERO,
        entries: vec![],
        fail: true,
        calls: calls.clone(),
        live: live.clone(),
    };
    let hub = SkillHub::try_new(
        vec![
            Arc::new(bad),
            source(
                "browse-sh",
                0,
                vec![meta("ok", "ok", DiscoveryTrust::Community)],
                &calls,
                &live,
            ),
        ],
        Duration::from_secs(1),
    )
    .unwrap();
    let report = hub
        .search(&request(10), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.entries().len(), 1);
    assert!(matches!(
        report.observations()[0].outcome(),
        SearchOutcome::Failed
    ));
    assert!(!serde_json::to_string(&report).unwrap().contains("PRIVATE"));
}
#[test]
fn constructors_and_serde_cannot_admit_invalid_discovery_state() {
    for id in ["", "ALL", "has/slash", "has space", "bad\n"] {
        assert!(SourceDescriptor::try_new(id, false).is_err());
    }
    assert!(SourceDescriptor::try_new("github", true).is_err());
    for (query, limit, per) in [
        ("x\n".into(), 10, 50),
        ("x".repeat(1025), 10, 50),
        ("".into(), 0, 50),
        ("".into(), 101, 50),
        ("".into(), 10, 0),
        ("".into(), 10, 101),
    ] {
        assert!(SearchRequest::try_new(query, limit, per, SearchFilter::all()).is_err());
    }
    let good = serde_json::to_value(meta("id", "name", DiscoveryTrust::Community)).unwrap();
    for (key, value) in [
        ("identifier", json!("")),
        ("name", json!("")),
        ("source", json!("bad source")),
        ("provider", json!(" ")),
        ("trust_level", json!("root")),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        assert!(serde_json::from_value::<SkillMeta>(bad).is_err(), "{key}");
    }
    let good: SkillMeta = serde_json::from_value(good).unwrap();
    assert_eq!(good.identifier(), "id");
    // Unicode lowercasing can expand the byte length; validate the stored form.
    assert!(SearchFilter::try_new_provider("İ".repeat(64)).is_err());
    assert!(SearchFilter::try_new_source("all").is_err());
    for value in [
        json!({"kind":"source","value":"bad/source"}),
        json!({"kind":"provider","value":" "}),
        json!({"kind":"all","extra":true}),
    ] {
        assert!(serde_json::from_value::<SearchFilter>(value).is_err());
    }
    let good_request = SearchRequest::try_new(
        "x".repeat(1024),
        100,
        100,
        SearchFilter::try_new_provider(" OpenAI ").unwrap(),
    )
    .unwrap();
    let wire = serde_json::to_value(&good_request).unwrap();
    let roundtrip: SearchRequest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(roundtrip.provider(), Some("openai"));
    for (key, value) in [
        ("limit", json!(0)),
        ("per_source_limit", json!(101)),
        ("query", json!("bad\n")),
    ] {
        let mut bad = wire.clone();
        bad[key] = value;
        assert!(serde_json::from_value::<SearchRequest>(bad).is_err());
    }
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let live = Arc::new(AtomicUsize::new(0));
    assert!(SkillHub::try_new(vec![], Duration::from_secs(1)).is_err());
    assert!(
        SkillHub::try_new(
            vec![
                source("github", 0, vec![], &calls, &live),
                source("github", 0, vec![], &calls, &live)
            ],
            Duration::from_secs(1)
        )
        .is_err()
    );
    assert!(
        SkillHub::try_new(
            vec![source("github", 0, vec![], &calls, &live)],
            Duration::ZERO
        )
        .is_err()
    );
}

#[tokio::test(start_paused = true)]
async fn concurrency_is_bounded_and_deadline_drops_running_and_queued_work() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let live = Arc::new(AtomicUsize::new(0));
    let sources = (0..12)
        .map(|i| source(&format!("source-{i}"), 5_000, vec![], &calls, &live))
        .collect();
    let hub = SkillHub::try_new(sources, Duration::from_secs(1)).unwrap();
    let worker =
        tokio::spawn(async move { hub.search(&request(10), CancellationToken::new()).await });
    tokio::task::yield_now().await;
    assert_eq!(live.load(Ordering::SeqCst), 8);
    assert_eq!(calls.lock().unwrap().len(), 8);
    let report = worker.await.unwrap().unwrap();
    assert_eq!(report.observations().len(), 12);
    assert!(
        report
            .observations()
            .iter()
            .all(|o| matches!(o.outcome(), SearchOutcome::TimedOut))
    );
    assert_eq!(live.load(Ordering::SeqCst), 0);
    assert_eq!(calls.lock().unwrap().len(), 8);
}

#[tokio::test(start_paused = true)]
async fn failed_index_fallback_cannot_extend_the_overall_deadline() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let live = Arc::new(AtomicUsize::new(0));
    let index = Source {
        descriptor: SourceDescriptor::try_new("hermes-index", true).unwrap(),
        delay: Duration::from_secs(2),
        entries: vec![],
        fail: true,
        calls: calls.clone(),
        live: live.clone(),
    };
    let hub = SkillHub::try_new(
        vec![
            Arc::new(index),
            source("clawhub", 90_000, vec![], &calls, &live),
        ],
        Duration::from_secs(3),
    )
    .unwrap();
    let start = tokio::time::Instant::now();
    let report = hub
        .search(
            &SearchRequest::try_new("missing".into(), 10, 50, SearchFilter::all()).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(3));
    assert_eq!(*calls.lock().unwrap(), ["hermes-index", "clawhub"]);
    assert!(matches!(
        report.observations()[0].outcome(),
        SearchOutcome::Failed
    ));
    assert_eq!(
        report.observations()[1].phase(),
        Some(SearchPhase::Fallback)
    );
    assert!(matches!(
        report.observations()[1].outcome(),
        SearchOutcome::TimedOut
    ));
    assert_eq!(live.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn actual_pinned_hermes_routing_fallback_and_merge_fixtures() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/hermes_discovery.json")).unwrap();
    for case in cases {
        let calls: Arc<Mutex<Vec<String>>> = Arc::default();
        let live = Arc::new(AtomicUsize::new(0));
        let (sources, filter, query, limit): (Vec<Arc<dyn SearchSource>>, _, _, _) = if case["kind"]
            == "routing"
        {
            let sources = case["sources"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    let id = s["id"].as_str().unwrap();
                    let count = case["counts"][id].as_u64();
                    let entries = (0..count.unwrap_or(0))
                        .map(|n| meta(&format!("{id}-{n}"), "found", DiscoveryTrust::Community))
                        .collect();
                    Arc::new(Source {
                        descriptor: SourceDescriptor::try_new(
                            id,
                            s["available"].as_bool().unwrap_or(false),
                        )
                        .unwrap(),
                        delay: Duration::from_millis(if id == "hermes-index" && count.is_none() {
                            50_000
                        } else {
                            1
                        }),
                        entries,
                        fail: false,
                        calls: calls.clone(),
                        live: live.clone(),
                    }) as Arc<dyn SearchSource>
                })
                .collect();
            let selected = case["filter"].as_str().unwrap();
            let filter = match selected {
                "all" => SearchFilter::all(),
                "openai" | "nvidia" => SearchFilter::try_new_provider(selected).unwrap(),
                id => SearchFilter::try_new_source(id).unwrap(),
            };
            (
                sources,
                filter,
                case["query"].as_str().unwrap().to_owned(),
                10,
            )
        } else {
            let entries: Vec<SkillMeta> = serde_json::from_value(case["entries"].clone()).unwrap();
            (
                vec![source("github", 0, entries, &calls, &live)],
                SearchFilter::all(),
                String::new(),
                case["limit"].as_u64().unwrap() as usize,
            )
        };
        let request = SearchRequest::try_new(query, limit, 50, filter).unwrap();
        let report = SkillHub::try_new(sources, Duration::from_secs(30))
            .unwrap()
            .search(&request, CancellationToken::new())
            .await
            .unwrap();
        if case["kind"] == "routing" {
            let phase = |want| {
                report
                    .observations()
                    .iter()
                    .filter(|o| o.phase() == Some(want))
                    .map(|o| o.source())
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                json!({"active":phase(SearchPhase::Primary), "fallback":phase(SearchPhase::Fallback)}),
                case["expected"],
                "{}",
                case["id"]
            );
        } else {
            assert_eq!(
                json!(
                    report
                        .entries()
                        .iter()
                        .map(|e| e.description())
                        .collect::<Vec<_>>()
                ),
                case["expected"],
                "{}",
                case["id"]
            );
        }
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn fallback_has_eight_second_budget_and_never_retries_github_or_browse() {
    let calls: Arc<Mutex<Vec<String>>> = Arc::default();
    let live = Arc::new(AtomicUsize::new(0));
    let index = Source {
        descriptor: SourceDescriptor::try_new("hermes-index", true).unwrap(),
        delay: Duration::from_secs(1),
        entries: vec![],
        fail: false,
        calls: calls.clone(),
        live: live.clone(),
    };
    let hub = SkillHub::try_new(
        vec![
            Arc::new(index),
            source("github", 0, vec![], &calls, &live),
            source("clawhub", 90_000, vec![], &calls, &live),
            source("browse-sh", 10, vec![], &calls, &live),
        ],
        Duration::from_secs(30),
    )
    .unwrap();
    let start = tokio::time::Instant::now();
    let request = SearchRequest::try_new("missing".into(), 10, 50, SearchFilter::all()).unwrap();
    let report = hub
        .search(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(start.elapsed(), Duration::from_secs(9));
    assert_eq!(
        *calls.lock().unwrap(),
        ["hermes-index", "browse-sh", "clawhub"]
    );
    assert!(matches!(
        report.observations()[1].outcome(),
        SearchOutcome::Skipped
    ));
    assert!(matches!(
        report.observations()[2].outcome(),
        SearchOutcome::TimedOut
    ));
    assert_eq!(live.load(Ordering::SeqCst), 0);
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(96))]
    #[test]
    fn merging_preserves_identifiers_best_trust_first_ties_and_limits(
        rows in proptest::collection::vec((0u8..10, 0u8..3), 0..60), limit in 1usize..21
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            tokio::time::pause();
            let calls: Arc<Mutex<Vec<String>>> = Arc::default(); let live = Arc::new(AtomicUsize::new(0));
            let mut groups = [Vec::new(), Vec::new(), Vec::new()];
            for (i, &(id, trust)) in rows.iter().enumerate() {
                let trust = [DiscoveryTrust::Community, DiscoveryTrust::Trusted, DiscoveryTrust::Builtin][trust as usize];
                groups[i % 3].push(SkillMeta::try_new("shared name".into(), i.to_string(), "github".into(), id.to_string(), trust, None).unwrap());
            }
            let sources = groups.iter().enumerate().map(|(i, entries)| source(&format!("source-{i}"), (3-i) as u64 * 10, entries.clone(), &calls, &live)).collect();
            let report = SkillHub::try_new(sources, Duration::from_secs(1)).unwrap().search(&request(limit), CancellationToken::new()).await.unwrap();
            // Independent small oracle: first-occurrence identifier order, then
            // the earliest maximum-trust member of each equivalence class.
            let order: Vec<_> = groups.into_iter().rev().flatten().collect();
            let mut ids = Vec::new();
            for e in &order { if !ids.contains(&e.identifier()) { ids.push(e.identifier()); } }
            let mut expected: Vec<_> = ids.into_iter().map(|id| {
                let candidates: Vec<_> = order.iter().filter(|e| e.identifier() == id).collect();
                let highest = candidates.iter().map(|e| e.trust_level()).max().unwrap();
                *candidates.iter().find(|e| e.trust_level() == highest).unwrap()
            }).collect();
            expected.sort_by_key(|e| std::cmp::Reverse(e.trust_level())); expected.truncate(limit);
            assert_eq!(report.entries().iter().map(|e| e.description()).collect::<Vec<_>>(), expected.iter().map(|e| e.description()).collect::<Vec<_>>());
            assert_eq!(live.load(Ordering::SeqCst), 0);
        });
    }
}
