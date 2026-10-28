use super::transport::{checked_addresses, public_ip};
use super::*;
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, Response, StatusCode},
    routing::get,
};
use kirin_skill_store::{ReviewedPackage, SkillStore};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

mod browse_sh;
mod central_index;
mod clawhub;
mod lobehub;
mod skills_sh;
mod url_draft_stateful;
#[path = "url_tests.rs"]
mod url_tests;

const SKILL: &str =
    "---\nname: research\ndescription: Research things\n---\nRead references/guide.md";
type Rows = Arc<Mutex<BTreeMap<String, (u16, Vec<u8>, Option<String>)>>>;
type Calls = Arc<Mutex<Vec<String>>>;

struct Fixture {
    source: WellKnownSource,
    index: WellKnownIndex,
    rows: Rows,
    calls: Calls,
    task: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn new() -> Self {
        let rows = Arc::new(Mutex::new(BTreeMap::new()));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .fallback(get(
                |State((rows, calls)): State<(Rows, Calls)>, request: Request<Body>| async move {
                    let path = request.uri().path().to_owned();
                    calls.lock().unwrap().push(path.clone());
                    let row = rows.lock().unwrap().get(&path).cloned();
                    let (status, body, location) = row.unwrap_or((404, vec![], None));
                    let mut response =
                        Response::builder().status(StatusCode::from_u16(status).unwrap());
                    if let Some(location) = location {
                        response = response.header("location", location);
                    }
                    response.body(Body::from(body)).unwrap()
                },
            ))
            .with_state((rows.clone(), calls.clone()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let index =
            WellKnownIndex::try_new(format!("http://skills.example.org:{}", address.port()))
                .unwrap();
        let mut source = WellKnownSource::try_new(Duration::from_secs(5)).unwrap();
        source.test_addresses = Some(BTreeMap::from([(
            "skills.example.org".into(),
            vec![address],
        )]));
        let fixture = Self {
            source,
            index,
            rows,
            calls,
            task,
        };
        fixture.manifest(json!({"skills":[{"name":"research", "description":"Research", "files":["SKILL.md","references/guide.md","assets/picture.bin"]}]}));
        fixture.row("/research/SKILL.md", SKILL.as_bytes());
        fixture.row("/research/references/guide.md", b"Guide");
        fixture.row("/research/assets/picture.bin", &[0, 255, 128]);
        fixture
    }
    fn row(&self, path: &str, bytes: &[u8]) {
        self.rows.lock().unwrap().insert(
            format!("/.well-known/skills{path}"),
            (200, bytes.to_vec(), None),
        );
    }
    fn manifest(&self, value: Value) {
        self.row("/index.json", &serde_json::to_vec(&value).unwrap());
    }
    fn address(&self) -> WellKnownSkill {
        WellKnownSkill::try_new(self.index.clone(), "research").unwrap()
    }
    async fn fetch(&self) -> kirin_core::Result<kirin_skill_store::SkillPackage> {
        self.source
            .fetch(&self.address(), CancellationToken::new())
            .await
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn search_filters_the_entire_checked_catalog_before_limiting() {
    let fixture = Fixture::new().await;
    fixture.manifest(json!({"skills":[
        {"name":"first", "description":"Other", "files":["SKILL.md"]},
        {"name":"research", "description":"Late UNIQUE match", "files":["SKILL.md"]}
    ]}));
    let entries = fixture
        .source
        .search(&fixture.index, "unique", 1, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].address().name(), "research");
    fixture.manifest(json!({"skills":[
        {"name":"research", "description":"match", "files":["SKILL.md"]},
        {"name":"bad", "description":"unrelated", "files":["../escape"]}
    ]}));
    assert!(
        fixture
            .source
            .search(&fixture.index, "match", 1, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fixture.calls().len(), 2);
    assert!(
        fixture
            .source
            .search(&fixture.index, "bad\n", 1, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fixture.calls().len(), 2);
}

#[tokio::test]
async fn shared_pinned_reference_normalization_and_fetch_cases() {
    let cases: Value =
        serde_json::from_str(include_str!("../tests/fixtures/hermes_well_known.json")).unwrap();
    for case in cases["normalization"].as_array().unwrap() {
        let index = WellKnownIndex::try_new(case["input"].as_str().unwrap()).unwrap();
        assert_eq!(index.index_url(), case["index"].as_str().unwrap());
    }
    for case in cases["fetch"].as_array().unwrap() {
        let fixture = Fixture::new().await;
        fixture.rows.lock().unwrap().clear();
        fixture.manifest(json!({"skills":case["skills"]}));
        for (path, content) in case["files"].as_object().unwrap() {
            fixture.row(&format!("/{path}"), content.as_str().unwrap().as_bytes());
        }
        let result = fixture.fetch().await;
        assert_eq!(
            result.is_ok(),
            case["kirin"]["ok"].as_bool().unwrap(),
            "{}: {result:?}",
            case["id"]
        );
        let paths: Vec<_> = fixture
            .calls()
            .into_iter()
            .map(|path| path.strip_prefix("/.well-known/skills").unwrap().to_owned())
            .collect();
        assert_eq!(json!(paths), case["kirin"]["paths"], "{}", case["id"]);
    }
}

#[tokio::test]
async fn cross_origin_redirects_use_checked_dns_and_keep_the_selected_index_base() {
    let mut fixture = Fixture::new().await;
    let addresses = fixture.source.test_addresses.as_ref().unwrap()["skills.example.org"].clone();
    let port = addresses[0].port();
    fixture
        .source
        .test_addresses
        .as_mut()
        .unwrap()
        .insert("assets.example.net".into(), addresses);
    fixture.rows.lock().unwrap().insert(
        "/.well-known/skills/research/assets/picture.bin".into(),
        (
            307,
            vec![],
            Some(format!("http://assets.example.net:{port}/binary")),
        ),
    );
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/binary".into(), (200, vec![0, 128, 255], None));
    let package = fixture.fetch().await.unwrap();
    assert_eq!(package.files()["assets/picture.bin"], [0, 128, 255]);
    assert!(package.source().identifier().contains("skills.example.org"));
    assert_eq!(fixture.calls().last().unwrap(), "/binary");
}

#[tokio::test]
async fn duplicate_wire_fields_and_invalid_cached_entries_cannot_bypass_validation() {
    let fixture = Fixture::new().await;
    for bytes in [
        br#"{"skills":[],"skills":[{"name":"research"}]}"#.as_slice(),
        br#"{"skills":[{"name":"research","name":"other"}]}"#.as_slice(),
        br#"{"skills":[{"name":"research","files":["SKILL.md"],"files":[]}]}"#.as_slice(),
    ] {
        fixture.row("/index.json", bytes);
        assert!(fixture.fetch().await.is_err());
    }
    let address = fixture.address();
    for files in [
        json!(["SKILL.md", "../private"]),
        json!(["SKILL.md", "assets/a", "assets/A"]),
        json!([]),
    ] {
        assert!(
            serde_json::from_value::<WellKnownEntry>(
                json!({"address":address,"description":"Metadata", "files":files})
            )
            .is_err()
        );
    }
}

#[tokio::test]
async fn bounded_redirects_recheck_each_target_and_keep_package_origin() {
    let fixture = Fixture::new().await;
    fixture.rows.lock().unwrap().insert(
        "/.well-known/skills/index.json".into(),
        (302, vec![], Some("/relocated/index.json".into())),
    );
    fixture.rows.lock().unwrap().insert(
        "/relocated/index.json".into(),
        (200, br#"{"skills":[{"name":"research"}]}"#.to_vec(), None),
    );
    let package = fixture.fetch().await.unwrap();
    assert!(
        package
            .source()
            .identifier()
            .contains("/.well-known/skills/research")
    );
    assert_eq!(
        fixture.calls(),
        [
            "/.well-known/skills/index.json",
            "/relocated/index.json",
            "/.well-known/skills/research/SKILL.md"
        ]
    );
    for location in [
        "http://127.0.0.1/secret",
        "http://user:password@skills.example.org/x",
        "file:///secret",
        "http://[::ffff:127.0.0.1]/secret",
    ] {
        fixture.calls.lock().unwrap().clear();
        fixture
            .rows
            .lock()
            .unwrap()
            .get_mut("/.well-known/skills/index.json")
            .unwrap()
            .2 = Some(location.into());
        assert!(fixture.fetch().await.is_err(), "{location}");
        assert_eq!(fixture.calls().len(), 1);
    }
    fixture.calls.lock().unwrap().clear();
    fixture
        .rows
        .lock()
        .unwrap()
        .get_mut("/.well-known/skills/index.json")
        .unwrap()
        .2 = Some("/loop".into());
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/loop".into(), (302, vec![], Some("/loop".into())));
    assert!(fixture.fetch().await.is_err());
    assert_eq!(fixture.calls().len(), 6);
}

/// Raw wire responses exercise EOF and chunk limits without an HTTP library
/// repairing the deliberately malformed response or adding Content-Length.
async fn wire_response(
    bytes: Vec<u8>,
    stall: bool,
    deadline: Duration,
    cancel_after_headers: bool,
) -> kirin_core::Result<Vec<WellKnownEntry>> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (sent, received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket.write_all(&bytes).await.unwrap();
        let _ = sent.send(());
        if stall {
            std::future::pending::<()>().await;
        }
    });
    let mut source = WellKnownSource::try_new(deadline).unwrap();
    source.test_addresses = Some(BTreeMap::from([(
        "skills.example.org".into(),
        vec![address],
    )]));
    let index =
        WellKnownIndex::try_new(format!("http://skills.example.org:{}", address.port())).unwrap();
    let token = CancellationToken::new();
    let cancellation = if cancel_after_headers {
        let token = token.clone();
        Some(tokio::spawn(async move {
            received.await.unwrap();
            token.cancel();
        }))
    } else {
        None
    };
    let result = source.catalog(&index, 10, token).await;
    if let Some(task) = cancellation {
        task.await.unwrap();
    }
    server.abort();
    result
}

#[tokio::test]
async fn premature_eof_chunk_overflow_and_stalled_bodies_are_bounded() {
    for response in [
        b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{}".to_vec(),
        b"HTTP/1.1 200 OK\r\nContent-Length: 1000001\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nbad\r\n0\r\n\r\n".to_vec(),
        {
            let mut bytes =
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nf4241\r\n".to_vec();
            bytes.extend(vec![b' '; 1_000_001]);
            bytes.extend_from_slice(b"\r\n0\r\n\r\n");
            bytes
        },
    ] {
        assert!(
            wire_response(response, false, Duration::from_secs(5), false)
                .await
                .is_err()
        );
    }
    let response = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_vec();
    assert!(matches!(
        wire_response(response.clone(), true, Duration::from_secs(5), true).await,
        Err(kirin_core::Error::Cancelled)
    ));
    assert!(
        matches!(wire_response(response, true, Duration::from_millis(100), false).await, Err(kirin_core::Error::Adapter(message)) if message == "well-known acquisition deadline")
    );
}

#[tokio::test]
async fn exact_and_excessive_file_and_bundle_limits_are_checked() {
    for (size, valid) in [(1_000_000, true), (1_000_001, false)] {
        let fixture = Fixture::new().await;
        fixture.row("/research/assets/picture.bin", &vec![0; size]);
        assert_eq!(fixture.fetch().await.is_ok(), valid);
    }
    let fixture = Fixture::new().await;
    fixture.row("/research/references/guide.md", &vec![b'a'; 32_001]);
    assert!(fixture.fetch().await.is_err());
    assert_eq!(
        fixture.calls().len(),
        3,
        "stop before reading the next asset"
    );
    let fixture = Fixture::new().await;
    fixture.manifest(
        json!({"skills":[{"name":"research","files":["SKILL.md","assets/one","assets/two"]}]}),
    );
    fixture.row("/research/assets/one", &vec![0; 1_000_000]);
    fixture.row("/research/assets/two", &vec![0; 1_000_000 - SKILL.len()]);
    assert!(fixture.fetch().await.is_ok());
    fixture.row("/research/assets/two", &vec![0; 1_000_001 - SKILL.len()]);
    assert!(fixture.fetch().await.is_err());
}

#[derive(Debug, Clone)]
enum Command {
    Acquire { version: u8, fault: u8 },
    Install { stale: bool, correct_digest: bool },
    Remove { stale: bool },
    Reopen,
}
#[derive(Default, Debug)]
struct Model {
    candidate: Option<u8>,
    installed: Option<u8>,
    revision: u64,
}

#[test]
fn normalization_length_limits_preserve_serialization_round_trips() {
    let root = "https://skills.example.org/";
    let suffix = "/.well-known/skills/index.json";
    for canonical_len in [1799usize, 1800, 1801] {
        let input = format!(
            "{root}{}",
            "a".repeat(canonical_len - root.len() - suffix.len())
        );
        let result = WellKnownIndex::try_new(&input);
        assert_eq!(result.is_ok(), canonical_len <= 1800, "{canonical_len}");
        if let Ok(index) = result {
            assert_eq!(index.index_url().len(), canonical_len);
            let restored: WellKnownIndex =
                serde_json::from_value(serde_json::to_value(&index).unwrap()).unwrap();
            assert_eq!(restored.index_url(), index.index_url());
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn acquisition_review_and_reopen_histories(commands in prop::collection::vec(prop_oneof![
        5 => (0u8..4, prop_oneof![5 => Just(0u8), 1 => 1u8..5]).prop_map(|(version, fault)| Command::Acquire { version, fault }),
        4 => (prop_oneof![3 => Just(false), 1 => Just(true)], prop_oneof![3 => Just(true), 1 => Just(false)]).prop_map(|(stale, correct_digest)| Command::Install { stale, correct_digest }),
        2 => any::<bool>().prop_map(|stale| Command::Remove { stale }),
        1 => Just(Command::Reopen),
    ], 1..25)) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        for direct in [false, true] {
        runtime.block_on(async {
            let fixture = Fixture::new().await;
            let url = direct.then(|| url_tests::url_fixture(&fixture));
            let instructions = if direct { format!("{SKILL}\nRead assets/version.bin") } else { SKILL.into() };
            let row = |path: &str, bytes: &[u8]| {
                if direct { fixture.rows.lock().unwrap().insert(path.into(), (200, bytes.to_vec(), None)); }
                else { fixture.row(path, bytes); }
            };
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("managed");
            let mut store = SkillStore::try_new(&root).unwrap();
            let mut candidate: Option<kirin_skill_store::SkillPackage> = None;
            let mut model = Model::default();
            for (step, command) in commands.iter().enumerate() {
                match command {
                    Command::Acquire { version, fault } => {
                        fixture.manifest(json!({"skills":[{"name":"research","files":["SKILL.md","references/guide.md","assets/version.bin"]}]}));
                        row("/research/SKILL.md", instructions.as_bytes());
                        row("/research/references/guide.md", b"Guide");
                        row("/research/assets/version.bin", &[*version]);
                        match fault {
                            1 if direct => { fixture.rows.lock().unwrap().insert("/research/references/guide.md".into(), (500, vec![], None)); },
                            1 => { fixture.rows.lock().unwrap().remove("/.well-known/skills/research/references/guide.md"); },
                            2 => row("/research/SKILL.md", b"---\nname: Bad\ndescription: Other\n---\nBody"),
                            3 if direct => row("/research/SKILL.md", b"---\nname: research\ndescription: Other\n---\nRead references/%2e%2e/secret"),
                            3 => fixture.manifest(json!({"skills":[{"name":"research","files":["SKILL.md","../secret"]}]})),
                            _ => {},
                        }
                        let cancel = CancellationToken::new(); if *fault == 4 { cancel.cancel(); }
                        let result = if let Some((source, address)) = &url {
                            source.fetch(address, cancel).await.map(UrlFetch::into_package)
                        } else { fixture.source.fetch(&fixture.address(), cancel).await };
                        assert_eq!(result.is_ok(), *fault == 0, "direct={direct}, step {step}: {command:?}, {model:?}: {result:?}");
                        if let Ok(package) = result { candidate = Some(package); model.candidate = Some(*version); }
                    }
                    Command::Install { stale, correct_digest } => {
                        if let Some(package) = &candidate {
                            let digest = if *correct_digest { package.digest() } else { "0".repeat(64) };
                            let reviewed = ReviewedPackage::try_new(package.clone(), &digest);
                            assert_eq!(reviewed.is_ok(), *correct_digest);
                            if let Ok(reviewed) = reviewed {
                                let expected = model.revision + u64::from(*stale);
                                let result = store.install(&reviewed, expected);
                                if *stale { assert!(matches!(result, Err(kirin_core::Error::Conflict))); }
                                else {
                                    if model.installed != model.candidate { model.revision += 1; model.installed = model.candidate; }
                                    assert_eq!(result.unwrap(), model.revision);
                                }
                            }
                        }
                    }
                    Command::Remove { stale } => {
                        let result = store.uninstall("research", model.revision + u64::from(*stale));
                        if *stale { assert!(matches!(result, Err(kirin_core::Error::Conflict))); }
                        else {
                            if model.installed.take().is_some() { model.revision += 1; }
                            assert_eq!(result.unwrap(), model.revision);
                        }
                    }
                    Command::Reopen => { store = SkillStore::try_open(&root).unwrap(); }
                }
                if let Some(version) = model.candidate {
                    assert_eq!(candidate.as_ref().unwrap().files()["assets/version.bin"], [version]);
                }
                let (revision, packages) = SkillStore::try_open(&root).unwrap().packages().unwrap();
                assert_eq!(revision, model.revision, "step {step}: {command:?}, {model:?}");
                assert_eq!(packages.len(), usize::from(model.installed.is_some()), "step {step}: {command:?}, {model:?}");
                if let Some(version) = model.installed {
                    assert_eq!(packages[0].name(), "research");
                    assert_eq!(packages[0].files()["assets/version.bin"], [version], "step {step}: {command:?}, {model:?}");
                    assert_eq!(packages[0].files()["SKILL.md"], instructions.as_bytes());
                    assert_eq!(packages[0].files()["references/guide.md"], b"Guide");
                    assert_eq!(packages[0].source().provider(), if direct { "url" } else { "well-known" });
                }
            }
        });
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[test]
fn checked_addresses_reject_credentials_local_hosts_and_ambiguous_paths() {
    for input in [
        "",
        " file:///skill",
        "file:///skill",
        "http://localhost",
        "http://127.0.0.1",
        "http://[::1]",
        "http://2130706433",
        "http://10.0.0.1",
        "https://user:pass@skills.example.org",
        "https://skills.example.org/#name",
        "https://skills.example.org/?token=secret",
        "https://skills.example.org/a/../b",
        "https://skills.example.org/%2e%2e",
        "https://skills.example.org/a\\b",
        "https://skills.example.org:0",
    ] {
        assert!(WellKnownIndex::try_new(input).is_err(), "{input}");
        assert!(
            serde_json::from_value::<WellKnownIndex>(json!(input)).is_err(),
            "{input}"
        );
    }
    let index = WellKnownIndex::try_new("https://skills.example.org").unwrap();
    for name in ["", "../bad", "A", "a_b", "a--b", "-a", "a-", "SKILL.md"] {
        assert!(
            WellKnownSkill::try_new(index.clone(), name).is_err(),
            "{name}"
        );
        assert!(
            serde_json::from_value::<WellKnownSkill>(json!({"index":index,"name":name})).is_err()
        );
    }
    assert!(WellKnownSource::try_new(Duration::ZERO).is_err());
    assert!(WellKnownSource::try_new(Duration::from_secs(121)).is_err());
}

#[test]
fn dns_answers_reject_mixed_private_ranges_and_non_unicast() {
    for ip in [
        "0.1.2.3",
        "10.1.2.3",
        "100.64.0.1",
        "127.1.2.3",
        "169.254.169.254",
        "172.31.2.3",
        "192.168.0.1",
        "192.0.2.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:8.8.8.8",
        "fc00::1",
        "fe80::1",
        "ff02::1",
        "2001:db8::1",
        "2002:0808:0808::1",
        "3fff::1",
    ] {
        let ip: std::net::IpAddr = ip.parse().unwrap();
        assert!(!public_ip(ip), "{ip}");
        assert!(
            checked_addresses(vec![
                "8.8.8.8:443".parse().unwrap(),
                std::net::SocketAddr::new(ip, 443)
            ])
            .is_err()
        );
    }
    for ip in [
        "8.8.8.8",
        "1.1.1.1",
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
    ] {
        assert!(public_ip(ip.parse().unwrap()), "{ip}");
    }
    assert!(checked_addresses(vec![]).is_err());
    assert!(checked_addresses(vec!["8.8.8.8:443".parse().unwrap(); 33]).is_err());
}

#[tokio::test]
async fn discovery_is_metadata_only_and_fetch_preserves_reviewed_binary_bytes() {
    let fixture = Fixture::new().await;
    let catalog = fixture
        .source
        .catalog(&fixture.index, 10, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0].address().name(), "research");
    assert_eq!(fixture.calls(), ["/.well-known/skills/index.json"]);
    let package = fixture.fetch().await.unwrap();
    assert_eq!(package.files()["assets/picture.bin"], [0, 255, 128]);
    assert_eq!(package.source().provider(), "well-known");
    assert_eq!(
        package.source().identifier(),
        format!("well-known:{}/research", fixture.index.base_url())
    );
    assert!(package.revision().is_none());
    let temp = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(temp.path().join("managed")).unwrap();
    assert!(store.snapshot().unwrap().packages().is_empty());
    assert!(ReviewedPackage::try_new(package.clone(), &"0".repeat(64)).is_err());
    let reviewed = ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap();
    store.install(&reviewed, 0).unwrap();
    assert_eq!(
        SkillStore::try_open(temp.path().join("managed"))
            .unwrap()
            .snapshot()
            .unwrap()
            .packages()
            .len(),
        1
    );
}

#[tokio::test]
async fn manifest_paths_and_all_entries_are_checked_before_file_requests() {
    for files in [
        json!(["SKILL.md", "../escape"]),
        json!(["SKILL.md", "assets/a", "assets/A"]),
        json!(["SKILL.md", "SKILL.md"]),
        json!(["references/a.md"]),
        json!(["SKILL.md", "references/a.md", "references/a.md/child"]),
        json!(["SKILL.md", "references/AUX.txt"]),
        json!(["SKILL.md", "%2e%2e/secret"]),
    ] {
        let fixture = Fixture::new().await;
        fixture.manifest(json!({"skills":[{"name":"research", "files":files}]}));
        assert!(fixture.fetch().await.is_err(), "{files}");
        assert_eq!(fixture.calls(), ["/.well-known/skills/index.json"]);
    }
    for manifest in [
        json!({"skills":[{"name":"research"},{"name":"research"}]}),
        json!({"skills":[{"name":"research"},{"name":"../escape"}]}),
        json!({"skills":"wrong"}),
        json!({"skills":[{"name":"research", "files":false}]}),
    ] {
        let fixture = Fixture::new().await;
        fixture.manifest(manifest);
        assert!(
            fixture
                .source
                .catalog(&fixture.index, 1, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(fixture.calls().len(), 1);
    }
}

#[tokio::test]
async fn missing_file_name_mismatch_and_failed_status_never_produce_packages() {
    let fixture = Fixture::new().await;
    fixture
        .rows
        .lock()
        .unwrap()
        .remove("/.well-known/skills/research/references/guide.md");
    assert!(fixture.fetch().await.is_err());
    let fixture = Fixture::new().await;
    fixture.row(
        "/research/SKILL.md",
        SKILL.replace("name: research", "name: other").as_bytes(),
    );
    assert!(fixture.fetch().await.is_err());
    let fixture = Fixture::new().await;
    fixture
        .rows
        .lock()
        .unwrap()
        .get_mut("/.well-known/skills/index.json")
        .unwrap()
        .0 = 201;
    assert!(fixture.fetch().await.is_err());
    assert_eq!(fixture.calls().len(), 1);
}

#[tokio::test]
async fn pre_cancelled_and_invalid_limit_operations_issue_no_requests() {
    let fixture = Fixture::new().await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        fixture.source.fetch(&fixture.address(), cancel).await,
        Err(kirin_core::Error::Cancelled)
    ));
    for limit in [0, 101, usize::MAX] {
        assert!(
            fixture
                .source
                .catalog(&fixture.index, limit, CancellationToken::new())
                .await
                .is_err()
        );
    }
    assert!(fixture.calls().is_empty());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn accepted_addresses_round_trip_and_never_change_origin(name in "[a-z][a-z0-9]{0,24}", prefix in "[a-z]{1,16}") {
        let input = format!("https://skills.example.org/{prefix}");
        let index = WellKnownIndex::try_new(input).unwrap();
        let address = WellKnownSkill::try_new(index.clone(), &name).unwrap();
        let roundtrip: WellKnownSkill = serde_json::from_value(serde_json::to_value(&address).unwrap()).unwrap();
        prop_assert_eq!(roundtrip.name(), name);
        prop_assert_eq!(roundtrip.index().index_url(), index.index_url());
        let source = address.source().unwrap();
        let url = reqwest::Url::parse(&source.identifier()[11..]).unwrap();
        prop_assert_eq!(url.host_str(), Some("skills.example.org"));
    }
}
