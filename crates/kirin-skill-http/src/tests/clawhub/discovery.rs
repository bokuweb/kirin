use super::*;

#[tokio::test]
async fn shared_discovery_cases_match_pinned_search_routes_and_ranking() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/hermes_clawhub_search.json"
    ))
    .unwrap();
    for case in cases.as_array().unwrap() {
        let r = Registry::new().await;
        for (path, value) in case["responses"].as_object().unwrap() {
            r.json(path, value.clone());
        }
        let entries = r
            .source
            .search(
                case["query"].as_str().unwrap(),
                case["limit"].as_u64().unwrap() as usize,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let observed: Vec<_> = entries
            .iter()
            .map(|e| json!({"slug":e.address().slug(), "owner":e.address().owner(), "name":e.name()}))
            .collect();
        assert_eq!(json!(observed), case["expected"], "{}", case["id"]);
        let calls: Vec<_> = r
            .calls()
            .iter()
            .map(|c| c.strip_prefix("/api/v1/").unwrap().to_owned())
            .collect();
        assert_eq!(json!(calls), case["calls"], "{}", case["id"]);
    }
}

#[tokio::test]
async fn partial_catalog_cannot_poison_a_later_complete_read() {
    let r = Registry::new().await;
    r.json(
        "skills?limit=200",
        json!({"items":[{"slug":"alpha"}], "nextCursor":"next"}),
    );
    r.json(
        "skills?limit=200&cursor=next",
        json!({"items":[{"slug":"beta"}]}),
    );
    let partial = r.source.catalog(1, CancellationToken::new()).await.unwrap();
    assert_eq!(partial.stop(), ClawHubCatalogStop::Limit);
    assert_eq!(partial.entries().len(), 1);
    let complete = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    assert_eq!(complete.stop(), ClawHubCatalogStop::Exhausted);
    assert_eq!(complete.entries().len(), 2);
    let count = r.calls().len();
    r.row("skills?limit=200", 500, vec![]);
    let cached = r.source.catalog(1, CancellationToken::new()).await.unwrap();
    assert_eq!(cached.entries().len(), 2);
    assert_eq!(r.calls().len(), count);
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        r.source.catalog(1, token).await,
        Err(Error::Cancelled)
    ));
    assert!(
        r.source
            .catalog(150_001, CancellationToken::new())
            .await
            .is_err()
    );
    for (query, limit) in [("ok", 0), ("ok", 101), ("\n", 1)] {
        assert!(
            r.source
                .search(query, limit, CancellationToken::new())
                .await
                .is_err()
        );
    }
    assert_eq!(r.calls().len(), count);
}

#[tokio::test]
async fn cursor_cycles_and_missing_pages_remain_uncached() {
    let r = Registry::new().await;
    r.json(
        "skills?limit=200",
        json!({"items":[{"slug":"alpha"}], "nextCursor":"next"}),
    );
    r.json(
        "skills?limit=200&cursor=next",
        json!({"items":[{"slug":"beta"}], "nextCursor":"next"}),
    );
    for _ in 0..2 {
        let report = r.source.catalog(0, CancellationToken::new()).await.unwrap();
        assert_eq!(report.stop(), ClawHubCatalogStop::RepeatedCursor);
        assert_eq!(report.entries().len(), 2);
    }
    assert_eq!(r.calls().len(), 4);
    r.row("skills?limit=200&cursor=next", 404, vec![]);
    let report = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    assert_eq!(report.stop(), ClawHubCatalogStop::Unavailable);
    assert_eq!(report.entries().len(), 1);
}

#[tokio::test]
async fn listing_validation_does_not_create_unchecked_addresses_or_cache_bad_pages() {
    let r = Registry::new().await;
    for payload in [
        json!([]),
        json!({"items":{}}),
        json!({"items":[], "nextCursor":4}),
    ] {
        r.json("skills?limit=200", payload);
        assert!(r.source.catalog(0, CancellationToken::new()).await.is_err());
    }
    r.json("skills?limit=200", json!({"items":[null, {"slug":"../escape"}, {"slug":"ok","owner":"../bad"}, {"slug":"good","owner":"alice"}]}));
    let report = r.source.catalog(0, CancellationToken::new()).await.unwrap();
    assert_eq!(report.entries().len(), 1);
    assert_eq!(report.entries()[0].address().identifier(), "@alice/good");
    let encoded = serde_json::to_value(&report).unwrap();
    let roundtrip: ClawHubCatalog = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(roundtrip.entries().len(), 1);
    let mut invalid = encoded;
    invalid["entries"][0]["address"] = json!("../invalid");
    assert!(serde_json::from_value::<ClawHubCatalog>(invalid).is_err());
}

#[test]
fn catalog_construction_and_deserialization_enforce_snapshot_bounds() {
    let entry = ClawHubEntry::try_new(
        ClawHubSkill::try_new("sample").unwrap(),
        "Sample".into(),
        String::new(),
        vec![],
    )
    .unwrap();
    assert!(
        ClawHubCatalog::try_new(
            vec![entry.clone(), entry.clone()],
            ClawHubCatalogStop::Exhausted
        )
        .is_err()
    );
    for value in [
        json!({"entries":[entry.clone(),entry],"stop":"exhausted"}),
        json!({"entries":[],"stop":"complete"}),
        json!({"entries":[],"stop":"exhausted","unchecked":true}),
    ] {
        assert!(serde_json::from_value::<ClawHubCatalog>(value).is_err());
    }
    // Every row is individually legal; retaining them together exceeds 64 MiB.
    let entries = (0..2_100)
        .map(|n| {
            ClawHubEntry::try_new(
                ClawHubSkill::try_new(format!("s{n}")).unwrap(),
                "Name".into(),
                "x".repeat(32_000),
                vec![],
            )
            .unwrap()
        })
        .collect();
    assert!(ClawHubCatalog::try_new(entries, ClawHubCatalogStop::Exhausted).is_err());
}

#[tokio::test]
async fn stopped_page_requests_obey_walk_budget_deadline_and_cancellation_without_caching() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    for mode in ["budget", "deadline", "cancel"] {
        let entered = Arc::new(tokio::sync::Notify::new());
        let stalled = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let notice = entered.clone();
        let pending = stalled.clone();
        let observed = calls.clone();
        let app = Router::new().fallback(get(move || {
            let notice = notice.clone();
            let pending = pending.clone();
            let observed = observed.clone();
            async move {
                observed.fetch_add(1, Ordering::SeqCst);
                if pending.load(Ordering::SeqCst) {
                    notice.notify_one();
                    std::future::pending::<()>().await;
                }
                axum::Json(json!({"items":[{"slug":"recovered"}]}))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut source =
            ClawHubSource::try_new(Duration::from_secs(if mode == "deadline" { 1 } else { 30 }))
                .unwrap();
        source.base = Url::parse(&format!(
            "http://skills.example.org:{}/api/v1/",
            address.port()
        ))
        .unwrap();
        source.http.test_addresses = Some(BTreeMap::from([(
            "skills.example.org".into(),
            vec![address],
        )]));
        let cancel = CancellationToken::new();
        let walk = source.catalog(1, cancel.clone());
        tokio::pin!(walk);
        tokio::select! {
            _ = entered.notified() => (),
            result = &mut walk => panic!("walk ended before page request: {result:?}"),
        }
        if mode == "cancel" {
            cancel.cancel();
        } else {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(if mode == "deadline" { 2 } else { 13 }))
                .await;
            tokio::time::resume();
        }
        let result = tokio::time::timeout(Duration::from_secs(2), &mut walk)
            .await
            .unwrap();
        match mode {
            "budget" => {
                let report = result.unwrap();
                assert_eq!(report.stop(), ClawHubCatalogStop::Budget);
                assert!(report.entries().is_empty());
            }
            "cancel" => assert!(matches!(result, Err(Error::Cancelled))),
            _ => assert!(
                matches!(result, Err(Error::Adapter(message)) if message == "well-known acquisition deadline")
            ),
        }
        stalled.store(false, Ordering::SeqCst);
        let report = source.catalog(1, CancellationToken::new()).await.unwrap();
        assert_eq!(report.stop(), ClawHubCatalogStop::Exhausted);
        assert_eq!(report.entries()[0].address().slug(), "recovered");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        server.abort();
    }
}

#[derive(Clone, Debug)]
enum Command {
    Complete(u8),
    Partial(u8),
    Corrupt,
    Read,
    Cancel,
    Expire,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        1 => (1..4u8).prop_map(Command::Complete),
        1 => (1..4u8).prop_map(Command::Partial),
        1 => Just(Command::Corrupt),
        4 => Just(Command::Read),
        1 => Just(Command::Cancel),
        1 => Just(Command::Expire),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn catalog_history_preserves_complete_snapshots_and_rejects_partial_cache_writes(commands in prop::collection::vec(command(), 1..25)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let r = Registry::new().await;
            let mut origin = Some((1u8, false));
            let mut cached = None;
            r.json("skills?limit=200", json!({"items":[{"slug":"v1"}]}));
            for (step, command) in commands.iter().enumerate() {
                let before = r.calls().len();
                match command {
                    Command::Complete(n) | Command::Partial(n) => {
                        let partial = matches!(command, Command::Partial(_));
                        origin = Some((*n, partial));
                        let rows: Vec<_> = (1..=*n).map(|i| json!({"slug":format!("v{i}")})).collect();
                        r.json("skills?limit=200", json!({"items":rows, "nextCursor":if partial {Some("next")} else {None}}));
                    }
                    Command::Corrupt => {
                        origin = None;
                        r.row("skills?limit=200", 200, b"{".to_vec());
                    }
                    Command::Expire => {
                        tokio::time::pause();
                        tokio::time::advance(Duration::from_secs(21_601)).await;
                        tokio::time::resume();
                        cached = None;
                    }
                    Command::Cancel => {
                        let token = CancellationToken::new(); token.cancel();
                        prop_assert!(matches!(r.source.catalog(1, token).await, Err(Error::Cancelled)), "step {step}: {command:?}");
                        prop_assert_eq!(r.calls().len(), before);
                    }
                    Command::Read => {
                        let expected = cached.map(|n| (n, false)).or(origin);
                        let result = r.source.catalog(1, CancellationToken::new()).await;
                        prop_assert_eq!(r.calls().len() - before, usize::from(cached.is_none()), "step {}: {:?}", step, command);
                        match expected {
                            None => prop_assert!(result.is_err(), "step {step}: {command:?}"),
                            Some((n, partial)) => {
                                let report = result.unwrap();
                                let slugs: Vec<_> = report.entries().iter().map(|e| e.address().slug().to_owned()).collect();
                                prop_assert_eq!(slugs, (1..=n).map(|i| format!("v{i}")).collect::<Vec<_>>(), "step {}: {:?}", step, command);
                                prop_assert_eq!(report.stop(), if partial { ClawHubCatalogStop::Limit } else { ClawHubCatalogStop::Exhausted });
                                if !partial { cached = Some(n); }
                            }
                        }
                    }
                }
            }
            Ok(())
        })?;
    }
}
