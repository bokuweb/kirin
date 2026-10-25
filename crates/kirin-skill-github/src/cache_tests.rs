use super::*;
#[derive(Default)]
struct MemoryCache(Mutex<BTreeMap<CatalogCacheKey, (u64, Value)>>);
#[async_trait::async_trait]
impl CatalogCache for MemoryCache {
    async fn load(&self, key: &CatalogCacheKey, now: u64) -> Result<Option<GitHubCatalog>> {
        Ok(self.0.lock().unwrap().get(key).and_then(|(at, value)| {
            now.checked_sub(*at)
                .filter(|age| *age <= 3600)
                .and_then(|_| serde_json::from_value(value.clone()).ok())
        }))
    }
    async fn store(
        &self,
        key: &CatalogCacheKey,
        catalog: &GitHubCatalog,
        observed_at: u64,
    ) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .insert(key.clone(), (observed_at, serde_json::to_value(catalog)?));
        Ok(())
    }
}

fn parent(version: u8) -> GitHubSkill {
    GitHubSkill::try_new("owner/repo", "skills", address(version).commit()).unwrap()
}
fn tap(bucket: Option<&str>) -> GitHubTap {
    GitHubTap::try_new_ref(
        GitHubSkillRef::try_new("owner/repo", "skills", None).unwrap(),
        bucket.map(str::to_owned),
    )
    .unwrap()
}

#[test]
fn cached_catalogs_reenter_checked_constructors() {
    let parent = GitHubSkill::try_new("owner/repo", "skills", address(0).commit()).unwrap();
    let entry = GitHubCatalogEntry::try_new(
        address(0),
        "---\nname: research\ndescription: Research\n---\nInstructions",
    )
    .unwrap();
    let catalog = GitHubCatalog::try_new(parent, vec![entry]).unwrap();
    let encoded = serde_json::to_value(&catalog).unwrap();
    let restored: GitHubCatalog = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), encoded);
    for (pointer, replacement) in [
        ("/entries/0/name", json!("../invalid")),
        ("/entries/0/description", json!("")),
        ("/entries/0/tags", json!([""])),
        ("/entries/0/provider", json!("OpenAI")),
        ("/entries/0/category", json!("bad\nlabel")),
        ("/entries/0/address/commit", json!("main")),
        ("/entries/0/address/path", json!("other/research")),
    ] {
        let mut invalid = encoded.clone();
        *invalid.pointer_mut(pointer).unwrap() = replacement;
        assert!(
            serde_json::from_value::<GitHubCatalog>(invalid).is_err(),
            "{pointer}"
        );
    }
    let mut invalid = encoded;
    let duplicate = invalid["entries"][0].clone();
    invalid["entries"].as_array_mut().unwrap().push(duplicate);
    assert!(serde_json::from_value::<GitHubCatalog>(invalid).is_err());
    let source = "---\nname: research\ndescription: |\n  First: line\n  Second line\nmetadata:\n  hermes:\n    tags: ['tag: quoted', '日本語']\n---\nInstructions";
    let entry = GitHubCatalogEntry::try_new(
        GitHubSkill::try_new("openai/skills", "skills/research", address(0).commit()).unwrap(),
        source,
    )
    .unwrap()
    .with_bucket(Some("Science"));
    let encoded = serde_json::to_value(entry).unwrap();
    let restored: GitHubCatalogEntry = serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), encoded);
}

#[test]
fn cache_keys_are_bounded_checked_digests() {
    assert!(CatalogCacheKey::try_new("a".repeat(64)).is_ok());
    for invalid in [
        "../cache".into(),
        "A".repeat(64),
        "a".repeat(63),
        "a".repeat(65),
    ] {
        assert!(CatalogCacheKey::try_new(invalid).is_err());
    }
}

#[test]
fn cache_identity_separates_credentials_revision_bucket_and_endpoint() {
    let a = GitHubSource::try_new(Some("token-a")).unwrap();
    let b = GitHubSource::try_new(Some("token-b")).unwrap();
    let mut anonymous = GitHubSource::try_new(None).unwrap();
    let key = a.catalog_cache_key(&tap(None)).unwrap();
    for other in [
        b.catalog_cache_key(&tap(None)).unwrap(),
        anonymous.catalog_cache_key(&tap(None)).unwrap(),
        a.catalog_cache_key(&tap(Some("science"))).unwrap(),
        a.catalog_cache_key(&GitHubTap::try_new(parent(0), None).unwrap())
            .unwrap(),
    ] {
        assert_ne!(key, other);
    }
    assert_eq!(
        key,
        GitHubSource::try_new(Some("token-a"))
            .unwrap()
            .catalog_cache_key(&tap(None))
            .unwrap()
    );
    let original = anonymous.catalog_cache_key(&tap(None)).unwrap();
    anonymous.endpoint = Url::parse("https://example.invalid/").unwrap();
    assert_ne!(original, anonymous.catalog_cache_key(&tap(None)).unwrap());
}

#[tokio::test]
async fn cached_discovery_reuses_metadata_expires_and_never_replaces_fetch() {
    let mut fixture = Fixture::start().await;
    let cache = Arc::new(MemoryCache::default());
    fixture.source.catalog_cache = Some(cache.clone());
    let request = GitHubSkillRef::try_new("owner/repo", "skills", None).unwrap();
    let first = fixture
        .source
        .catalog_ref(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first.address().commit(), address(0).commit());
    fixture.data.lock().unwrap().head = Some(json!([{"sha":address(1).commit()}]));
    fixture.data.lock().unwrap().requests.clear();
    // A different query and limit reuse the complete catalog, not an earlier search result.
    let search = GitHubSearch::try_new(
        vec![tap(None)],
        SkillQuery::try_new("absent", 1).unwrap(),
        None,
    )
    .unwrap();
    assert!(
        fixture
            .source
            .search_taps(&search, CancellationToken::new())
            .await
            .unwrap()
            .entries()
            .is_empty()
    );
    let warm = fixture
        .source
        .catalog_ref(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(warm.address().commit(), address(0).commit());
    assert!(fixture.data.lock().unwrap().requests.is_empty());
    let fetched = fixture
        .source
        .fetch(warm.entries()[0].address(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(fetched.files(), &content(0));
    assert!(!fixture.data.lock().unwrap().requests.is_empty());
    for (at, _) in cache.0.lock().unwrap().values_mut() {
        *at = 0;
    }
    let fresh = fixture
        .source
        .catalog_ref(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(fresh.address().commit(), address(1).commit());
    for (_, value) in cache.0.lock().unwrap().values_mut() {
        *value = json!("broken");
    }
    fixture.data.lock().unwrap().head = Some(json!([{"sha":address(0).commit()}]));
    let recovered = fixture
        .source
        .catalog_ref(&request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(recovered.address().commit(), address(0).commit());
    assert_eq!(first.address().commit(), address(0).commit());
}

#[tokio::test]
async fn cache_cannot_substitute_a_different_scope_or_commit() {
    let mut fixture = Fixture::start().await;
    let cache = Arc::new(MemoryCache::default());
    fixture.source.catalog_cache = Some(cache.clone());
    let selected = GitHubTap::try_new(parent(0), None).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for wrong_address in [
        parent(1),
        GitHubSkill::try_new("other/repo", "skills", parent(0).commit()).unwrap(),
        GitHubSkill::try_new("owner/repo", "other", parent(0).commit()).unwrap(),
    ] {
        let wrong = GitHubCatalog::try_new(wrong_address, vec![]).unwrap();
        cache
            .store(
                &fixture.source.catalog_cache_key(&selected).unwrap(),
                &wrong,
                now,
            )
            .await
            .unwrap();
        let actual = fixture
            .source
            .catalog(&parent(0), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(actual.address().commit(), address(0).commit());
        assert_eq!(actual.entries().len(), 1);
    }
}

#[tokio::test]
async fn cached_scopes_of_one_reference_cannot_mix_commits_in_a_search() {
    let mut fixture = Fixture::start().await;
    let cache = Arc::new(MemoryCache::default());
    fixture.source.catalog_cache = Some(cache.clone());
    let taps = vec![tap(Some("first")), tap(Some("second"))];
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (i, tap) in taps.iter().enumerate() {
        let catalog = GitHubCatalog::try_new(
            parent(i as u8),
            vec![
                GitHubCatalogEntry::try_new(
                    address(i as u8),
                    "---\nname: research\ndescription: Research\n---\nInstructions",
                )
                .unwrap(),
            ],
        )
        .unwrap();
        cache
            .store(
                &fixture.source.catalog_cache_key(tap).unwrap(),
                &catalog,
                now,
            )
            .await
            .unwrap();
    }
    let search = GitHubSearch::try_new(taps, SkillQuery::try_new("", 10).unwrap(), None).unwrap();
    let report = fixture
        .source
        .search_taps(&search, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.entries().len(), 1);
    assert_eq!(report.entries()[0].category(), Some("first"));
    for observation in report.observations() {
        let TapOutcome::Observed {
            address: observed, ..
        } = observation.outcome()
        else {
            panic!("not observed")
        };
        assert_eq!(observed.commit(), address(0).commit());
    }
    assert!(fixture.data.lock().unwrap().requests.is_empty());
}

struct FaultCache {
    calls: std::sync::atomic::AtomicUsize,
    pending: bool,
}
#[async_trait::async_trait]
impl CatalogCache for FaultCache {
    async fn load(&self, _: &CatalogCacheKey, _: u64) -> Result<Option<GitHubCatalog>> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.pending {
            std::future::pending().await
        } else {
            Err(Error::Integrity)
        }
    }
    async fn store(&self, _: &CatalogCacheKey, _: &GitHubCatalog, _: u64) -> Result<()> {
        self.calls
            .fetch_add(10, std::sync::atomic::Ordering::SeqCst);
        Err(Error::Integrity)
    }
}
#[tokio::test]
async fn cache_adapter_errors_do_not_replace_a_valid_remote_catalog() {
    let mut fixture = Fixture::start().await;
    let cache = Arc::new(FaultCache {
        calls: Default::default(),
        pending: false,
    });
    fixture.source.catalog_cache = Some(cache.clone());
    let actual = fixture
        .source
        .catalog(&parent(0), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(actual.entries().len(), 1);
    assert_eq!(cache.calls.load(std::sync::atomic::Ordering::SeqCst), 11);
}
#[tokio::test]
async fn cache_lookups_respect_provider_filter_cancellation_and_whole_call_deadline() {
    let mut fixture = Fixture::start().await;
    let cache = Arc::new(FaultCache {
        calls: Default::default(),
        pending: true,
    });
    fixture.source.catalog_cache = Some(cache.clone());
    let search = GitHubSearch::try_new(
        vec![tap(None)],
        SkillQuery::try_new("", 10).unwrap(),
        Some("OpenAI".into()),
    )
    .unwrap();
    let report = fixture
        .source
        .search_taps(&search, CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(
        report.observations()[0].outcome(),
        TapOutcome::SkippedProvider
    ));
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        fixture.source.catalog(&parent(0), cancel).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(cache.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    fixture.source.deadline = Duration::from_millis(30);
    assert!(matches!(
        fixture
            .source
            .catalog(&parent(0), CancellationToken::new())
            .await,
        Err(Error::Adapter(_))
    ));
    assert_eq!(cache.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(fixture.data.lock().unwrap().requests.is_empty());
}
