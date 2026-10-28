use super::*;
use kirin_skill_github::CatalogCacheKey;

#[derive(Default)]
struct SearchCache {
    searches: Mutex<BTreeMap<String, CachedClawHubSearch>>,
    fail: bool,
}
#[async_trait::async_trait]
impl ClawHubCatalogCache for SearchCache {
    async fn load(&self, _: &CatalogCacheKey) -> Result<Option<CachedClawHubCatalog>> {
        Ok(None)
    }
    async fn store(&self, _: &CatalogCacheKey, _: &CachedClawHubCatalog) -> Result<()> {
        Ok(())
    }
    async fn load_search(&self, key: &CatalogCacheKey) -> Result<Option<CachedClawHubSearch>> {
        if self.fail {
            return Err(Error::Adapter("test cache read".into()));
        }
        Ok(self.searches.lock().unwrap().get(key.as_str()).cloned())
    }
    async fn store_search(&self, key: &CatalogCacheKey, value: &CachedClawHubSearch) -> Result<()> {
        if self.fail {
            return Err(Error::Adapter("test cache write".into()));
        }
        self.searches
            .lock()
            .unwrap()
            .insert(key.as_str().into(), value.clone());
        Ok(())
    }
}
fn reopen(r: &mut Registry, cache: Arc<SearchCache>) {
    let mut source = ClawHubSource::try_new(Duration::from_secs(5)).unwrap();
    source.base = r.source.base.clone();
    source.http.test_addresses = r.source.http.test_addresses.clone();
    r.source = source.try_with_catalog_cache(cache).unwrap();
}
fn saved(at: u64, slug: &str) -> CachedClawHubSearch {
    CachedClawHubSearch::try_new(
        at,
        vec![
            ClawHubEntry::try_new(
                ClawHubSkill::try_new(slug).unwrap(),
                slug.into(),
                String::new(),
                vec![],
            )
            .unwrap(),
        ],
    )
    .unwrap()
}
fn epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[tokio::test]
async fn catalog_search_reuses_finalized_results_after_reopen_without_caching_inspection() {
    let mut r = Registry::new().await;
    let cache = Arc::new(SearchCache::default());
    reopen(&mut r, cache.clone());
    r.json("skills?limit=200", json!({"items":[{"slug":"notes"}]}));
    r.json(
        "skills/notes",
        json!({"slug":"notes","displayName":"Original"}),
    );
    let first = r
        .source
        .search("notes", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first[0].name(), "Original");
    assert_eq!(r.calls().len(), 2);
    r.calls.lock().unwrap().clear();
    reopen(&mut r, cache.clone());
    r.json(
        "skills/notes",
        json!({"slug":"notes","displayName":"Fresh"}),
    );
    let hit = r
        .source
        .search(" notes ", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(hit[0].name(), "Original");
    assert!(r.calls().is_empty());
    let inspected = r
        .source
        .inspect(
            &ClawHubSkill::try_new("notes").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(inspected.name(), "Fresh");
    assert_eq!(r.calls().len(), 1);
    r.calls.lock().unwrap().clear();
    let miss = r
        .source
        .search("notes", 1, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(miss[0].name(), "Fresh");
    assert_eq!(r.calls().len(), 2, "limit is part of cache identity");
}

#[tokio::test]
async fn listing_cache_revalidates_details_and_direct_multiword_lookup_precedes_cache() {
    let mut r = Registry::new().await;
    let cache = Arc::new(SearchCache::default());
    reopen(&mut r, cache.clone());
    let listing = r
        .source
        .search_cache_key("notes", 2, ClawHubSearchKind::Listing)
        .unwrap();
    cache
        .searches
        .lock()
        .unwrap()
        .insert(listing.as_str().into(), saved(epoch(), "notes"));
    r.json("skills?limit=200", json!({"items":[]}));
    r.json(
        "skills/notes",
        json!({"slug":"notes","displayName":"Revalidated"}),
    );
    let hit = r
        .source
        .search("notes", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(hit[0].name(), "Revalidated");
    assert_eq!(
        r.calls(),
        vec!["/api/v1/skills?limit=200", "/api/v1/skills/notes"]
    );
    let catalog = r
        .source
        .search_cache_key("multi word", 2, ClawHubSearchKind::Catalog)
        .unwrap();
    cache
        .searches
        .lock()
        .unwrap()
        .insert(catalog.as_str().into(), saved(epoch(), "saved"));
    r.json(
        "skills/multi-word-agent",
        json!({"slug":"multi-word-agent","displayName":"Direct"}),
    );
    r.calls.lock().unwrap().clear();
    let direct = r
        .source
        .search("multi word", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(direct[0].name(), "Direct");
    assert_eq!(r.calls(), vec!["/api/v1/skills/multi-word-agent"]);
}

#[tokio::test]
async fn expired_and_future_search_cache_reads_fall_back_without_reusing_stale_results() {
    for at in [epoch() - 21_601, epoch() + 60] {
        let mut r = Registry::new().await;
        let cache = Arc::new(SearchCache::default());
        reopen(&mut r, cache.clone());
        let key = r
            .source
            .search_cache_key("notes", 2, ClawHubSearchKind::Catalog)
            .unwrap();
        cache
            .searches
            .lock()
            .unwrap()
            .insert(key.as_str().into(), saved(at, "stale"));
        r.json("skills?limit=200", json!({"items":[{"slug":"notes"}]}));
        r.json(
            "skills/notes",
            json!({"slug":"notes","displayName":"Fresh"}),
        );
        let result = r
            .source
            .search("notes", 2, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result[0].name(), "Fresh");
        assert_eq!(r.calls().len(), 2);
        assert_eq!(
            cache.searches.lock().unwrap()[key.as_str()].entries()[0]
                .address()
                .slug(),
            "notes"
        );
    }
}

#[test]
fn checked_search_snapshots_and_keys_reject_invalid_inputs() {
    let source = ClawHubSource::try_new(Duration::from_secs(1)).unwrap();
    let key = source
        .search_cache_key(" notes ", 2, ClawHubSearchKind::Catalog)
        .unwrap();
    assert_eq!(
        key,
        source
            .search_cache_key("notes", 2, ClawHubSearchKind::Catalog)
            .unwrap()
    );
    assert_ne!(
        key,
        source
            .search_cache_key("notes", 2, ClawHubSearchKind::Listing)
            .unwrap()
    );
    for (query, limit) in [("notes", 0), ("notes", 101), ("bad\nquery", 2)] {
        assert!(
            source
                .search_cache_key(query, limit, ClawHubSearchKind::Catalog)
                .is_err()
        );
    }
    let mut another = ClawHubSource::try_new(Duration::from_secs(1)).unwrap();
    another.base = Url::parse("https://other.example.org/api/v1/").unwrap();
    assert_ne!(
        key,
        another
            .search_cache_key("notes", 2, ClawHubSearchKind::Catalog)
            .unwrap()
    );
    let value = saved(0, "notes");
    assert!(CachedClawHubSearch::try_new(u64::MAX, vec![]).is_err());
    let entries: Vec<_> = (0..101)
        .map(|n| saved(0, &format!("skill-{n}")).entries()[0].clone())
        .collect();
    assert!(CachedClawHubSearch::try_new(0, entries.clone()).is_err());
    assert!(CachedClawHubSearch::try_new(0, entries[..100].to_vec()).is_ok());
    assert!(CachedClawHubSearch::try_new(0, vec![value.entries()[0].clone(); 2]).is_err());
    let mut json = serde_json::to_value(value).unwrap();
    json["extra"] = json!(true);
    assert!(serde_json::from_value::<CachedClawHubSearch>(json).is_err());
}

#[tokio::test]
async fn cache_read_and_write_failures_preserve_discovery() {
    let mut r = Registry::new().await;
    reopen(
        &mut r,
        Arc::new(SearchCache {
            fail: true,
            ..Default::default()
        }),
    );
    r.json("skills?limit=200", json!({"items":[{"slug":"notes"}]}));
    r.json(
        "skills/notes",
        json!({"slug":"notes","displayName":"Current"}),
    );
    let result = r
        .source
        .search("notes", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result[0].name(), "Current");
    assert_eq!(r.calls().len(), 2);
}

#[tokio::test]
async fn empty_catalog_query_hit_skips_catalog_and_populates_revalidated_listing_cache() {
    let mut r = Registry::new().await;
    let cache = Arc::new(SearchCache::default());
    reopen(&mut r, cache.clone());
    let key = r
        .source
        .search_cache_key("notes", 2, ClawHubSearchKind::Catalog)
        .unwrap();
    cache.searches.lock().unwrap().insert(
        key.as_str().into(),
        CachedClawHubSearch::try_new(epoch(), vec![]).unwrap(),
    );
    r.json(
        "skills?search=notes&limit=2",
        json!({"items":[{"slug":"notes"}]}),
    );
    r.json(
        "skills/notes",
        json!({"slug":"notes","displayName":"Original"}),
    );
    let first = r
        .source
        .search("notes", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first[0].name(), "Original");
    assert_eq!(
        r.calls(),
        vec![
            "/api/v1/skills?search=notes&limit=2",
            "/api/v1/skills/notes"
        ]
    );
    r.calls.lock().unwrap().clear();
    reopen(&mut r, cache);
    r.json(
        "skills/notes",
        json!({"slug":"notes","displayName":"Updated"}),
    );
    let second = r
        .source
        .search("notes", 2, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(second[0].name(), "Updated");
    assert_eq!(r.calls(), vec!["/api/v1/skills/notes"]);
}

#[tokio::test]
async fn shared_pinned_reference_query_cache_histories_match() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/hermes_clawhub_search_cache.json"
    ))
    .unwrap();
    for case in cases.as_array().unwrap() {
        let mut r = Registry::new().await;
        let cache = Arc::new(SearchCache::default());
        reopen(&mut r, cache.clone());
        for row in case["cache"].as_array().unwrap() {
            let kind = match row["kind"].as_str().unwrap() {
                "catalog" => ClawHubSearchKind::Catalog,
                "listing" => ClawHubSearchKind::Listing,
                _ => panic!("fixture kind"),
            };
            let key = r
                .source
                .search_cache_key(
                    row["query"].as_str().unwrap(),
                    row["limit"].as_u64().unwrap() as usize,
                    kind,
                )
                .unwrap();
            let entries = row["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| {
                    ClawHubEntry::try_new(
                        ClawHubSkill::try_new(item["slug"].as_str().unwrap()).unwrap(),
                        item["displayName"].as_str().unwrap().into(),
                        String::new(),
                        vec![],
                    )
                    .unwrap()
                })
                .collect();
            cache.searches.lock().unwrap().insert(
                key.as_str().into(),
                CachedClawHubSearch::try_new(epoch(), entries).unwrap(),
            );
        }
        for step in case["steps"].as_array().unwrap() {
            // A fresh source makes these histories cross-instance, rather than
            // accidentally relying on the in-memory full-catalog cache.
            reopen(&mut r, cache.clone());
            r.rows.lock().unwrap().clear();
            r.calls.lock().unwrap().clear();
            for (path, value) in step["responses"].as_object().unwrap() {
                r.json(path, value.clone());
            }
            let result = r
                .source
                .search(
                    step["query"].as_str().unwrap(),
                    step["limit"].as_u64().unwrap() as usize,
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            let observed: Vec<_> = result.iter().map(|entry| json!({"slug":entry.address().slug(), "owner":entry.address().owner(), "name":entry.name()})).collect();
            assert_eq!(json!(observed), step["expected"], "{}", case["id"]);
            let calls: Vec<_> = r
                .calls()
                .into_iter()
                .map(|path| path.strip_prefix("/api/v1/").unwrap().to_owned())
                .collect();
            assert_eq!(json!(calls), step["calls"], "{}", case["id"]);
        }
    }
}
