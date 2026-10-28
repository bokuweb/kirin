use super::*;

fn fixture_source(fixture: &Fixture) -> BrowseShSource {
    let mut source = BrowseShSource::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = fixture.source.test_addresses.clone();
    source.base = Url::parse(&format!("{}/", origin(fixture))).unwrap();
    source
}
fn origin(fixture: &Fixture) -> String {
    fixture
        .index
        .index_url()
        .split("/.well-known")
        .next()
        .unwrap()
        .into()
}
fn row(fixture: &Fixture, path: &str, value: &Value) {
    fixture
        .rows
        .lock()
        .unwrap()
        .insert(path.into(), (200, serde_json::to_vec(value).unwrap(), None));
}
fn item() -> Value {
    json!({"slug":"example.org/research-abc", "name":"research", "title":"Evidence search", "description":"Find facts", "tags":["Science", "日本語"], "hostname":"example.org", "category":"education", "sourceUrl":"https://github.com/example/skills/blob/main/SKILL.md", "recommendedMethod":"browser", "proxies":true, "installCount":7})
}
fn body(version: u8) -> String {
    format!("---\nname: research\ndescription: Find facts\n---\nCheck evidence {version}.\n")
}
fn ready(fixture: &Fixture, version: u8) {
    row(fixture, "/api/skills", &json!({"skills":[item()]}));
    row(
        fixture,
        "/api/skills/example.org/research-abc",
        &json!({"skillMdUrl":format!("{}/content.md",origin(fixture))}),
    );
    fixture.rows.lock().unwrap().insert(
        "/content.md".into(),
        (200, body(version).into_bytes(), None),
    );
}

#[test]
fn checked_browse_sh_values_revalidate_serde_and_deadlines() {
    for raw in [
        "example.org/research-abc",
        "browse-sh/example.org/research-abc",
        "research",
    ] {
        let address = BrowseShSkill::try_new(raw).unwrap();
        let restored: BrowseShSkill =
            serde_json::from_value(serde_json::to_value(&address).unwrap()).unwrap();
        assert_eq!(address.slug(), restored.slug());
        assert!(address.identifier().starts_with("browse-sh/"));
    }
    for raw in [
        "",
        "/research",
        "a/../b",
        "a/./b",
        "a//b",
        "a/",
        "a%2fb",
        "a?x=y",
        "a#b",
        "a\\b",
        "a b",
        "https://example.org/a",
    ] {
        assert!(BrowseShSkill::try_new(raw).is_err(), "{raw}");
        assert!(
            serde_json::from_value::<BrowseShSkill>(json!(raw)).is_err(),
            "{raw}"
        );
    }
    assert!(BrowseShSkill::try_new("a".repeat(513)).is_err());
    assert!(BrowseShSource::try_new(Duration::ZERO).is_err());
    assert!(BrowseShSource::try_new(Duration::from_secs(121)).is_err());
    assert_eq!(
        BrowseShSource::try_new(Duration::from_secs(30))
            .unwrap()
            .base
            .as_str(),
        "https://browse.sh/"
    );
}

#[tokio::test]
async fn browse_sh_search_inspect_fetch_preserve_bytes_and_reviewed_provenance() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    ready(&fixture, 1);
    for query in [
        "EVIDENCE",
        "facts",
        "science",
        "日本語",
        "example.org",
        "education",
        "search find",
    ] {
        let entries = source
            .search(query, 1, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(entries.len(), 1, "{query}");
        assert_eq!(entries[0].name(), "research");
        assert_eq!(entries[0].title(), "Evidence search");
        assert_eq!(entries[0].details().install_count(), 7);
        assert!(entries[0].details().proxies());
        assert_eq!(entries[0].details().recommended_method(), "browser");
        let restored: BrowseShEntry =
            serde_json::from_value(serde_json::to_value(&entries[0]).unwrap()).unwrap();
        assert_eq!(restored.address().slug(), "example.org/research-abc");
    }
    let address = BrowseShSkill::try_new("browse-sh/example.org/research-abc").unwrap();
    assert!(
        source
            .inspect(&address, CancellationToken::new())
            .await
            .unwrap()
            .is_some()
    );
    fixture.calls.lock().unwrap().clear();
    let package = source
        .fetch(&address, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        fixture.calls(),
        [
            "/api/skills",
            "/api/skills/example.org/research-abc",
            "/content.md"
        ]
    );
    assert_eq!(package.source().provider(), "browse-sh");
    assert_eq!(
        package.source().identifier(),
        "browse-sh/example.org/research-abc"
    );
    assert_eq!(
        package.files(),
        &BTreeMap::from([("SKILL.md".into(), body(1).into_bytes())])
    );
    let directory = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(directory.path()).unwrap();
    let review = ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap();
    store.install(&review, 0).unwrap();
    assert_eq!(
        SkillStore::try_open(directory.path())
            .unwrap()
            .packages()
            .unwrap()
            .1[0]
            .digest(),
        package.digest()
    );
}

#[tokio::test]
async fn browse_sh_admission_is_complete_and_fetch_rejects_wrong_identity_or_unsafe_urls() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    let address = BrowseShSkill::try_new("example.org/research-abc").unwrap();
    for invalid in [
        json!([]),
        json!({}),
        json!({"skills":false}),
        json!({"skills":[item(),item()]}),
        json!({"skills":[item(),{"slug":"../bad","name":"bad"}]}),
        json!({"skills":[{"slug":"valid","name":"Invalid name"}]}),
        json!({"skills":[{"slug":"valid","name":"valid","tags":[42]}]}),
    ] {
        row(&fixture, "/api/skills", &invalid);
        assert!(matches!(
            source.search("facts", 1, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
    }
    ready(&fixture, 0);
    for url in [
        "http://127.0.0.1/secret",
        "https://user:secret@example.org/SKILL.md",
        "file:///secret",
        "http://localhost/secret",
    ] {
        row(
            &fixture,
            "/api/skills/example.org/research-abc",
            &json!({"skillMdUrl":url}),
        );
        fixture.calls.lock().unwrap().clear();
        assert!(matches!(
            source.fetch(&address, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
        assert_eq!(
            fixture.calls(),
            ["/api/skills", "/api/skills/example.org/research-abc"]
        );
    }
    ready(&fixture, 0);
    fixture.rows.lock().unwrap().insert(
        "/content.md".into(),
        (
            200,
            body(0)
                .replace("name: research", "name: impostor")
                .into_bytes(),
            None,
        ),
    );
    assert!(matches!(
        source.fetch(&address, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    let missing = BrowseShSkill::try_new("missing").unwrap();
    assert!(
        source
            .inspect(&missing, CancellationToken::new())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        source
            .fetch(&missing, CancellationToken::new())
            .await
            .unwrap()
            .is_none()
    );
    fixture.calls.lock().unwrap().clear();
    for (query, limit) in [("", 0), ("", 101), (&"x".repeat(4097), 1)] {
        assert!(matches!(
            source.search(query, limit, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        source.fetch(&address, cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(fixture.calls().is_empty());
}

fn local_url(fixture: &Fixture, raw: &str) -> String {
    let mut url = Url::parse(raw).unwrap();
    url.set_port(Url::parse(&origin(fixture)).unwrap().port())
        .unwrap();
    url.into()
}

#[tokio::test]
async fn shared_pinned_hermes_browse_sh_search_inspect_and_fetch_cases() {
    let cases: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/hermes_browse_sh.json")).unwrap();
    let fixture = Fixture::new().await;
    let mut source = fixture_source(&fixture);
    let addresses = source.http.test_addresses.as_ref().unwrap()["skills.example.org"].clone();
    for host in ["cdn.example.org", "raw.githubusercontent.com"] {
        source
            .http
            .test_addresses
            .as_mut()
            .unwrap()
            .insert(host.into(), addresses.clone());
    }
    for case in cases["search"].as_array().unwrap() {
        row(&fixture, "/api/skills", &json!({"skills":case["catalog"]}));
        fixture.calls.lock().unwrap().clear();
        let entries = source
            .search(
                case["query"].as_str().unwrap(),
                case["limit"].as_u64().unwrap() as usize,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let observed: Vec<Value> = entries.iter().map(|entry| json!({"slug":entry.address().slug(), "name":entry.name(), "description":entry.description(), "tags":entry.tags(), "hostname":entry.details().hostname(), "category":entry.details().category(), "source_url":entry.details().source_url(), "recommended_method":entry.details().recommended_method(), "proxies":entry.details().proxies(), "install_count":entry.details().install_count()})).collect();
        assert_eq!(json!(observed), case["expected"], "{}", case["id"]);
        assert_eq!(fixture.calls(), ["/api/skills"]);
        for entry in entries {
            let inspected = source
                .inspect(entry.address(), CancellationToken::new())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                serde_json::to_value(inspected).unwrap(),
                serde_json::to_value(entry).unwrap()
            );
        }
    }
    for case in cases["fetch"].as_array().unwrap() {
        let address = BrowseShSkill::try_new(case["identifier"].as_str().unwrap()).unwrap();
        let mut catalog = case["catalog"].clone();
        for item in catalog.as_array_mut().unwrap() {
            if let Some(url) = item["sourceUrl"]
                .as_str()
                .filter(|url| url.starts_with("http://raw.githubusercontent.com/"))
            {
                item["sourceUrl"] = json!(local_url(&fixture, url));
            }
        }
        row(&fixture, "/api/skills", &json!({"skills":catalog}));
        let path = format!("/api/skills/{}", address.slug());
        let mut detail = case["detail"].clone();
        if let Some(url) = detail["skillMdUrl"].as_str() {
            detail["skillMdUrl"] = json!(local_url(&fixture, url));
        }
        row(&fixture, &path, &detail);
        let expected_body = case["body"].as_str();
        let text_path = case["text_url"]
            .as_str()
            .map(|url| Url::parse(url).unwrap().path().to_owned());
        if let Some(content) = expected_body {
            fixture.rows.lock().unwrap().insert(
                text_path.clone().unwrap(),
                (200, content.as_bytes().to_vec(), None),
            );
        }
        fixture.calls.lock().unwrap().clear();
        let package = source
            .fetch(&address, CancellationToken::new())
            .await
            .unwrap();
        match expected_body {
            None => {
                assert!(package.is_none());
                assert_eq!(fixture.calls(), ["/api/skills"]);
            }
            Some(content) => {
                let package = package.unwrap();
                assert_eq!(
                    package.files(),
                    &BTreeMap::from([("SKILL.md".into(), content.as_bytes().to_vec())])
                );
                assert_eq!(package.source().identifier(), address.identifier());
                assert_eq!(
                    fixture.calls(),
                    ["/api/skills".to_owned(), path, text_path.unwrap()]
                );
            }
        }
    }
}

#[tokio::test]
async fn malformed_details_redirects_and_untrusted_fallbacks_do_not_yield_packages() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    let address = BrowseShSkill::try_new("example.org/research-abc").unwrap();
    for detail in [
        json!([]),
        json!(false),
        json!({"skillMdUrl":42}),
        json!({"skillMdUrl":""}),
        json!({}),
    ] {
        ready(&fixture, 0);
        row(&fixture, "/api/skills/example.org/research-abc", &detail);
        assert!(matches!(
            source.fetch(&address, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
    }
    for url in [
        "https://raw.githubusercontent.com.evil.example/SKILL.md",
        "https://evil.example/raw.githubusercontent.com/SKILL.md",
        "https://sub.raw.githubusercontent.com/SKILL.md",
    ] {
        let mut value = item();
        value["sourceUrl"] = json!(url);
        row(&fixture, "/api/skills", &json!({"skills":[value]}));
        row(&fixture, "/api/skills/example.org/research-abc", &json!({}));
        fixture.calls.lock().unwrap().clear();
        assert!(matches!(
            source.fetch(&address, CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
        assert_eq!(
            fixture.calls(),
            ["/api/skills", "/api/skills/example.org/research-abc"]
        );
    }
    ready(&fixture, 0);
    fixture.rows.lock().unwrap().insert(
        "/content.md".into(),
        (302, vec![], Some("/redirected".into())),
    );
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/redirected".into(), (200, body(0).into_bytes(), None));
    let package = source
        .fetch(&address, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(package.files()["SKILL.md"], body(0).as_bytes());
    fixture.rows.lock().unwrap().insert(
        "/redirected".into(),
        (302, vec![], Some("http://127.0.0.1/secret".into())),
    );
    assert!(matches!(
        source.fetch(&address, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    ready(&fixture, 0);
    fixture.rows.lock().unwrap().insert(
        "/api/skills/example.org/research-abc".into(),
        (503, vec![], None),
    );
    assert!(matches!(
        source.fetch(&address, CancellationToken::new()).await,
        Err(Error::Adapter(_))
    ));
    ready(&fixture, 0);
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/content.md".into(), (200, vec![255], None));
    assert!(matches!(
        source.fetch(&address, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn constructors_and_wire_conversion_enforce_all_metadata_bounds() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    ready(&fixture, 0);
    let entry = source
        .search("", 1, CancellationToken::new())
        .await
        .unwrap()
        .remove(0);
    let original = serde_json::to_value(entry).unwrap();
    for (field, value) in [
        ("name", json!("not valid")),
        ("title", json!("x".repeat(4097))),
        ("description", json!("x".repeat(32_001))),
        ("tags", json!(vec!["x"; 65])),
        ("tags", json!(["x".repeat(257)])),
        ("tags", json!(["\n"])),
        ("address", json!("../bad")),
        ("unexpected", json!(true)),
    ] {
        let mut wire = original.clone();
        wire[field] = value;
        assert!(
            serde_json::from_value::<BrowseShEntry>(wire).is_err(),
            "{field}"
        );
    }
    for (field, value) in [
        ("hostname", json!("x".repeat(513))),
        ("category", json!("x".repeat(1025))),
        ("source_url", json!("https://user:secret@example.org/a")),
        ("source_url", json!("x".repeat(4097))),
        ("recommended_method", json!("x".repeat(257))),
        ("recommended_method", json!("\n")),
        ("install_count", json!(-1)),
        ("proxies", json!("true")),
        ("unknown", json!(true)),
    ] {
        let mut wire = original.clone();
        wire["details"][field] = value;
        assert!(
            serde_json::from_value::<BrowseShEntry>(wire).is_err(),
            "{field}"
        );
    }
    let details = BrowseShDetails::try_new(
        "x".repeat(512),
        "x".repeat(1024),
        "".into(),
        "x".repeat(256),
        false,
        u64::MAX,
    )
    .unwrap();
    BrowseShEntry::try_new(
        BrowseShSkill::try_new("a".repeat(512)).unwrap(),
        "a".repeat(64),
        "x".repeat(4096),
        "x".repeat(32_000),
        vec!["x".repeat(256); 64],
        details,
    )
    .unwrap();
}

#[tokio::test]
async fn transfer_and_catalog_count_bounds_are_inclusive() {
    let fixture = Fixture::new().await;
    let source = fixture_source(&fixture);
    let address = BrowseShSkill::try_new("example.org/research-abc").unwrap();
    let mut items: Vec<Value> = (0..20_000)
        .map(|n| json!({"slug":format!("entry-{n}"),"name":"research"}))
        .collect();
    row(&fixture, "/api/skills", &json!({"skills":items}));
    assert_eq!(
        source
            .search("", 1, CancellationToken::new())
            .await
            .unwrap()
            .len(),
        1
    );
    items.push(json!({"slug":"extra","name":"research"}));
    row(&fixture, "/api/skills", &json!({"skills":items}));
    assert!(matches!(
        source.search("", 1, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    let mut bytes = br#"{"skills":[]}"#.to_vec();
    bytes.resize(16_000_000, b' ');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/api/skills".into(), (200, bytes.clone(), None));
    assert!(
        source
            .search("", 1, CancellationToken::new())
            .await
            .unwrap()
            .is_empty()
    );
    bytes.push(b' ');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/api/skills".into(), (200, bytes, None));
    assert!(matches!(
        source.search("", 1, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    ready(&fixture, 0);
    let mut bytes =
        serde_json::to_vec(&json!({"skillMdUrl":format!("{}/content.md",origin(&fixture))}))
            .unwrap();
    bytes.resize(1_000_000, b' ');
    fixture.rows.lock().unwrap().insert(
        "/api/skills/example.org/research-abc".into(),
        (200, bytes.clone(), None),
    );
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .unwrap()
            .is_some()
    );
    bytes.push(b' ');
    fixture.rows.lock().unwrap().insert(
        "/api/skills/example.org/research-abc".into(),
        (200, bytes, None),
    );
    assert!(matches!(
        source.fetch(&address, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    ready(&fixture, 0);
    let mut content = body(0).into_bytes();
    content.resize(24_000, b'x');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/content.md".into(), (200, content.clone(), None));
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .unwrap()
            .is_some()
    );
    content.push(b'x');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/content.md".into(), (200, content, None));
    assert!(matches!(
        source.fetch(&address, CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
}

#[derive(Debug, Clone)]
enum Operation {
    Fetch { site: bool, version: u8, fault: u8 },
    Search { fault: u8 },
    Install { stale: bool, approved: bool },
    Remove { stale: bool },
    Reload,
}
#[derive(Debug, Default)]
struct Model {
    candidate: (bool, u8),
    installed: Option<(bool, u8)>,
    revision: u64,
}
#[derive(Debug)]
enum Outcome {
    Ok,
    Invalid,
    Adapter,
    Cancelled,
    Conflict,
}
fn advance(model: &mut Model, op: &Operation) -> Outcome {
    match *op {
        Operation::Fetch {
            site,
            version,
            fault,
        } => match fault {
            0 => {
                model.candidate = (site, version);
                Outcome::Ok
            }
            1 | 2 => Outcome::Invalid,
            3 => Outcome::Adapter,
            4 => Outcome::Cancelled,
            _ => Outcome::Ok,
        },
        Operation::Search { fault } => match fault {
            0 => Outcome::Ok,
            2 => Outcome::Adapter,
            _ => Outcome::Invalid,
        },
        Operation::Install { stale, approved } => {
            if !approved {
                return Outcome::Invalid;
            }
            if stale {
                return Outcome::Conflict;
            }
            if model
                .installed
                .is_some_and(|installed| installed.0 != model.candidate.0)
            {
                return Outcome::Invalid;
            }
            if model.installed != Some(model.candidate) {
                model.installed = Some(model.candidate);
                model.revision += 1;
            }
            Outcome::Ok
        }
        Operation::Remove { stale } => {
            if stale {
                return Outcome::Conflict;
            }
            if model.installed.take().is_some() {
                model.revision += 1;
            }
            Outcome::Ok
        }
        Operation::Reload => Outcome::Ok,
    }
}
fn check<T: std::fmt::Debug>(
    actual: &Result<T>,
    expected: &Outcome,
    step: usize,
    op: &Operation,
    model: &Model,
) {
    assert!(
        matches!(
            (expected, actual),
            (Outcome::Ok, Ok(_))
                | (Outcome::Invalid, Err(Error::Invalid(_)))
                | (Outcome::Adapter, Err(Error::Adapter(_)))
                | (Outcome::Cancelled, Err(Error::Cancelled))
                | (Outcome::Conflict, Err(Error::Conflict))
        ),
        "step {step}: {op:?}, {model:?}, expected {expected:?}, got {actual:?}"
    );
}
fn check_package(package: &kirin_skill_store::SkillPackage, expected: (bool, u8)) {
    assert_eq!(package.name(), "research");
    assert_eq!(package.source().provider(), "browse-sh");
    assert_eq!(
        package.source().identifier(),
        if expected.0 {
            "browse-sh/other.org/research-abc"
        } else {
            "browse-sh/example.org/research-abc"
        }
    );
    assert_eq!(
        package.files(),
        &BTreeMap::from([("SKILL.md".into(), body(expected.1).into_bytes())])
    );
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn persisted_acquire_review_replace_remove_and_reload_histories(operations in prop::collection::vec(prop_oneof![
        6 => (any::<bool>(),0u8..4,prop_oneof![5=>Just(0u8),1=>1u8..6]).prop_map(|(site,version,fault)|Operation::Fetch{site,version,fault}),
        3 => (0u8..4).prop_map(|fault|Operation::Search{fault}),
        4 => (any::<bool>(),any::<bool>()).prop_map(|(stale,approved)|Operation::Install{stale,approved}),
        2 => any::<bool>().prop_map(|stale|Operation::Remove{stale}),
        1 => Just(Operation::Reload),
    ],1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let fixture = Fixture::new().await;
            let source = fixture_source(&fixture);
            ready(&fixture,0);
            let initial = source.fetch(&BrowseShSkill::try_new("example.org/research-abc").unwrap(),CancellationToken::new()).await.unwrap().unwrap();
            let directory = tempfile::tempdir().unwrap();
            let saved = directory.path().join("candidate.json");
            let store_root = directory.path().join("store");
            std::fs::write(&saved,serde_json::to_vec(&initial).unwrap()).unwrap();
            SkillStore::try_new(&store_root).unwrap();
            let mut model = Model::default();
            for (step,op) in operations.iter().enumerate() {
                let before = std::fs::read(&saved).unwrap();
                let candidate: kirin_skill_store::SkillPackage = serde_json::from_slice(&before).unwrap();
                let store = SkillStore::try_open(&store_root).unwrap();
                let revision = model.revision;
                let expected = advance(&mut model,op);
                fixture.calls.lock().unwrap().clear();
                match *op {
                    Operation::Fetch{site,version,fault} => {
                        ready(&fixture,version);
                        let slug = if site {"other.org/research-abc"} else {"example.org/research-abc"};
                        let mut entry = item(); entry["slug"] = json!(slug);
                        row(&fixture,"/api/skills",&json!({"skills":[entry]}));
                        let path = format!("/api/skills/{slug}");
                        row(&fixture,&path,&json!({"skillMdUrl":format!("{}/content.md",origin(&fixture))}));
                        if fault == 1 {row(&fixture,&path,&json!({"skillMdUrl":"http://127.0.0.1/secret"}));}
                        if fault == 2 {fixture.rows.lock().unwrap().insert("/content.md".into(),(200,body(version).replace("name: research","name: impostor").into_bytes(),None));}
                        if fault == 3 {fixture.rows.lock().unwrap().insert(path.clone(),(503,vec![],None));}
                        if fault == 5 {row(&fixture,"/api/skills",&json!({"skills":[]}));}
                        let cancel = CancellationToken::new(); if fault == 4 {cancel.cancel();}
                        let result = source.fetch(&BrowseShSkill::try_new(slug).unwrap(),cancel).await;
                        check(&result,&expected,step,op,&model);
                        let calls = match fault {4=>vec![],5=>vec!["/api/skills".to_owned()],1|3=>vec!["/api/skills".into(),path],_=>vec!["/api/skills".into(),path,"/content.md".into()]};
                        assert_eq!(fixture.calls(),calls,"step {step}: {op:?}");
                        if fault == 5 {assert!(result.as_ref().unwrap().is_none());}
                        if let Ok(Some(package)) = result {std::fs::write(&saved,serde_json::to_vec(&package).unwrap()).unwrap();}
                    },
                    Operation::Search{fault} => {
                        let mut second = item(); second["slug"] = json!(if fault == 1 {"example.org/research-abc"} else {"other.org/research-abc"});
                        if fault == 3 {second["name"] = json!("Bad name");}
                        row(&fixture,"/api/skills",&json!({"skills":[item(),second]}));
                        if fault == 2 {fixture.rows.lock().unwrap().insert("/api/skills".into(),(500,vec![],None));}
                        let result = source.search("SCIENCE",2,CancellationToken::new()).await;
                        check(&result,&expected,step,op,&model);
                        if let Ok(entries) = result {assert_eq!(entries.len(),2);assert_eq!(entries[0].name(),entries[1].name());assert_ne!(entries[0].address(),entries[1].address());}
                        assert_eq!(fixture.calls(),["/api/skills"]);
                    },
                    Operation::Install{stale,approved} => {
                        let digest = if approved {candidate.digest()} else {"0".repeat(64)};
                        let result = ReviewedPackage::try_new(candidate,&digest).and_then(|reviewed|store.install(&reviewed,revision+u64::from(stale)));
                        check(&result,&expected,step,op,&model);
                    },
                    Operation::Remove{stale} => {let result=store.uninstall("research",revision+u64::from(stale));check(&result,&expected,step,op,&model);},
                    Operation::Reload => {
                        let result=serde_json::from_slice::<kirin_skill_store::SkillPackage>(&before).map_err(Error::from);
                        check(&result,&expected,step,op,&model);
                    },
                }
                if !matches!(op,Operation::Fetch{fault:0,..}) {assert_eq!(std::fs::read(&saved).unwrap(),before,"step {step}: {op:?}");}
                let reloaded: kirin_skill_store::SkillPackage = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
                check_package(&reloaded,model.candidate);
                let checked_roundtrip: kirin_skill_store::SkillPackage = serde_json::from_slice(&serde_json::to_vec(&reloaded).unwrap()).unwrap();
                assert_eq!(reloaded.digest(),checked_roundtrip.digest());
                let (actual_revision,packages)=SkillStore::try_open(&store_root).unwrap().packages().unwrap();
                assert_eq!(actual_revision,model.revision,"step {step}: {op:?}, {model:?}");
                assert_eq!(packages.len(),usize::from(model.installed.is_some()));
                if let Some(installed)=model.installed {check_package(&packages[0],installed);}
            }
        });
    }
}
