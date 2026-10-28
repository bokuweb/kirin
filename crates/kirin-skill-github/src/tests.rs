use super::*;
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, Response},
};
use kirin_skill_store::{ReviewedPackage, SkillStore};
use kirin_skills::SkillProvider;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[path = "cache_tests.rs"]
mod cache_tests;

#[path = "locate_tests.rs"]
mod locate_tests;

fn blob(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()));
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}
fn content(version: u8) -> BTreeMap<String, Vec<u8>> {
    // A different immutable revision can contain exactly the same skill bytes.
    let version = if version == 2 { 0 } else { version };
    BTreeMap::from([
        (
            "SKILL.md".into(),
            format!("---\nname: research\ndescription: Research\n---\nRemote {version}\r\n")
                .into_bytes(),
        ),
        ("assets/raw.bin".into(), vec![0, 255, version]),
        (
            "references/guide.txt".into(),
            b"Exact reference\r\n".to_vec(),
        ),
    ])
}
fn address(version: u8) -> GitHubSkill {
    GitHubSkill::try_new("Owner/Repo", "skills/research", format!("{version:040x}")).unwrap()
}
fn tree(version: u8) -> Value {
    let entries: Vec<_> = content(version).iter().map(|(path, bytes)| json!({
        "path":format!("skills/research/{path}"), "mode":"100644", "type":"blob", "sha":blob(bytes), "size":bytes.len()
    })).chain([json!({"path":"skills/research", "mode":"040000", "type":"tree", "sha":"a".repeat(40)}),
        // An unrelated skill's symlink must not affect acquisition of this directory.
        json!({"path":"skills/other/link", "mode":"120000", "type":"blob", "sha":"b".repeat(40), "size":10})]).collect();
    json!({"sha":"c".repeat(40), "truncated":false, "tree":entries})
}
#[derive(Default)]
struct Data {
    trees: BTreeMap<String, Value>,
    blobs: BTreeMap<String, Vec<u8>>,
    requests: Vec<(String, String, String)>,
    script: std::collections::VecDeque<u16>,
    response_headers: header::HeaderMap,
    unhinted_rate: bool,
    broken_bodies: usize,
    status: Option<u16>,
    missing: bool,
    corrupt: bool,
    delay: bool,
    streamed: bool,
    quota_exhausted: bool,
    head: Option<Value>,
    references: BTreeMap<String, Value>,
    advance_ref: bool,
    reference_status: Option<u16>,
    head_status: Option<u16>,
    advance_head: bool,
    head_gate: Option<Arc<tokio::sync::Notify>>,
    blob_gate: Option<Arc<tokio::sync::Notify>>,
    repository_aliases: BTreeSet<String>,
}
struct Fixture {
    source: GitHubSource,
    data: Arc<Mutex<Data>>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn start() -> Self {
        let mut data = Data::default();
        for version in 0..3 {
            data.trees
                .insert(address(version).commit().to_owned(), tree(version));
            for bytes in content(version).into_values() {
                data.blobs.insert(blob(&bytes), bytes);
            }
        }
        let data = Arc::new(Mutex::new(data));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let app = Router::new().fallback(handler).with_state(data.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            header::HeaderValue::from_static("Bearer test-secret"),
        );
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .default_headers(headers)
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        Self {
            source: GitHubSource {
                client,
                catalog_cache: None,
                credential_scope: kirin_core::digest(b"fixture credential"),
                endpoint,
                deadline: Duration::from_secs(3),
                retry: crate::retry::RetryPolicy::try_new(Duration::from_millis(1)).unwrap(),
                rate_limit: Mutex::new(crate::retry::RateLimit::Ready),
            },
            data,
            server,
        }
    }
}
async fn handler(State(data): State<Arc<Mutex<Data>>>, request: Request<Body>) -> Response<Body> {
    let gate = if request
        .uri()
        .path()
        .starts_with("/repos/owner/repo/commits")
    {
        data.lock().unwrap().head_gate.clone()
    } else if request
        .uri()
        .path()
        .starts_with("/repos/owner/repo/git/blobs/")
    {
        data.lock().unwrap().blob_gate.clone()
    } else {
        None
    };
    let (status, bytes, delayed, streamed) = {
        let mut data = data.lock().unwrap();
        let requested_path = request.uri().path();
        let path = data
            .repository_aliases
            .iter()
            .find_map(|repository| {
                requested_path
                    .strip_prefix(&format!("/repos/{repository}/"))
                    .map(|suffix| format!("/repos/owner/repo/{suffix}"))
            })
            .unwrap_or_else(|| requested_path.to_owned());
        let path = path.as_str();
        data.requests.push((
            request.uri().to_string(),
            request
                .headers()
                .get(header::ACCEPT)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
            request
                .headers()
                .get(header::AUTHORIZATION)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
        ));
        if let Some(status) = data
            .script
            .pop_front()
            .or(data.status)
            .filter(|s| *s != 200)
        {
            (
                status,
                b"secret error body".to_vec(),
                data.delay,
                data.streamed,
            )
        } else if path == "/repos/owner/repo/commits" {
            let head = data
                .head
                .clone()
                .unwrap_or_else(|| json!([{"sha":address(0).commit()}]));
            if data.advance_head {
                data.head = Some(json!([{"sha":address(2).commit()}]));
            }
            (
                data.head_status.unwrap_or(200),
                serde_json::to_vec(&head).unwrap(),
                data.delay,
                data.streamed,
            )
        } else if let Some(reference) = path.strip_prefix("/repos/owner/repo/commits/") {
            let value = data.references.get(reference).cloned();
            if data.advance_ref && value.is_some() {
                data.references
                    .insert(reference.into(), json!({"sha":address(2).commit()}));
            }
            match value {
                Some(value) => (
                    data.reference_status.unwrap_or(200),
                    serde_json::to_vec(&value).unwrap(),
                    data.delay,
                    data.streamed,
                ),
                None => (404, vec![], false, false),
            }
        } else if let Some(commit) = path.strip_prefix("/repos/owner/repo/git/trees/") {
            match data.trees.get(commit) {
                Some(tree) => (
                    200,
                    serde_json::to_vec(tree).unwrap(),
                    data.delay,
                    data.streamed,
                ),
                None => (404, vec![], false, false),
            }
        } else if let Some(hash) = path.strip_prefix("/repos/owner/repo/git/blobs/") {
            if data.missing {
                (404, vec![], false, false)
            } else {
                match data.blobs.get(hash) {
                    Some(bytes) => (
                        200,
                        if data.corrupt {
                            vec![b'!'; bytes.len()]
                        } else {
                            bytes.clone()
                        },
                        data.delay,
                        data.streamed,
                    ),
                    None => (404, vec![], false, false),
                }
            }
        } else {
            (404, vec![], false, false)
        }
    };
    if let Some(gate) = gate {
        gate.notified().await;
    }
    if delayed {
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    let broken = {
        let mut data = data.lock().unwrap();
        if status == 200 && data.broken_bodies > 0 {
            data.broken_bodies -= 1;
            true
        } else {
            false
        }
    };
    let body = if broken {
        use futures::StreamExt;
        let prefix = bytes[..bytes.len().min(3)].to_vec();
        Body::from_stream(
            futures::stream::once(async move { Ok::<_, std::io::Error>(prefix) }).chain(
                futures::stream::once(async {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    Err::<Vec<u8>, _>(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        "fixture",
                    ))
                }),
            ),
        )
    } else if streamed {
        Body::from_stream(futures::stream::iter(
            bytes
                .chunks(3)
                .map(|b| Ok::<_, std::io::Error>(b.to_vec()))
                .collect::<Vec<_>>(),
        ))
    } else {
        Body::from(bytes)
    };
    let data = data.lock().unwrap();
    let exhausted = data.quota_exhausted;
    let mut response = Response::builder()
        .status(status)
        .header("X-RateLimit-Remaining", if exhausted { "0" } else { "60" })
        .header("Location", "/must-never-follow")
        .body(body)
        .unwrap();
    if !data.unhinted_rate && (status == 429 || status == 403 && exhausted) {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("0"));
    }
    response.headers_mut().extend(data.response_headers.clone());
    response
}

#[path = "updates_tests.rs"]
mod updates;

#[path = "retry_tests.rs"]
mod retry;

#[test]
fn checked_addresses_and_tokens_reject_unpinned_or_ambiguous_inputs() {
    for repo in [
        "",
        "a",
        "a/b/c",
        "../repo",
        "a/..",
        "https://github.com/a/b",
        "a/b?token=x",
        "a/b#x",
        "a/b%2fx",
        "a/",
        "a\\b/c",
        "a.b/c",
        "a_b/c",
        "-a/b",
    ] {
        assert!(
            GitHubSkill::try_new(repo, "skills/research", "a".repeat(40)).is_err(),
            "{repo}"
        );
    }
    for path in [
        "../escape",
        "/absolute",
        "a/../b",
        "a//b",
        "a\\b",
        "a?x",
        "NUL",
        "a%2fb",
    ] {
        assert!(
            GitHubSkill::try_new("a/b", path, "a".repeat(40)).is_err(),
            "{path}"
        );
    }
    for commit in ["main", "HEAD", "a", &"A".repeat(40), &"g".repeat(40)] {
        assert!(GitHubSkill::try_new("a/b", "", commit).is_err());
    }
    let data = serde_json::to_value(address(1)).unwrap();
    let mut invalid = data.clone();
    invalid["commit"] = json!("main");
    assert!(serde_json::from_value::<GitHubSkill>(invalid).is_err());
    let roundtrip: GitHubSkill = serde_json::from_value(data).unwrap();
    assert_eq!(roundtrip.repository(), "owner/repo");
    for token in ["", "a b", "x\nx", "日本語", &"x".repeat(4097)] {
        assert!(GitHubSource::try_new(Some(token)).is_err());
    }
    assert!(GitHubSource::try_new(None).is_ok());
}

#[tokio::test]
async fn pinned_complete_byte_preserving_fetch_is_reviewed_and_installed_separately() {
    let fixture = Fixture::start().await;
    let package = fixture
        .source
        .fetch(&address(1), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(package.files(), &content(1));
    assert_eq!(package.revision(), Some(address(1).commit()));
    assert_eq!(package.source().identifier(), "owner/repo/skills/research");
    let requests = &fixture.data.lock().unwrap().requests;
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[0].0,
        format!(
            "/repos/owner/repo/git/trees/{}?recursive=1",
            address(1).commit()
        )
    );
    assert!(
        requests[1..]
            .iter()
            .all(|r| r.0.starts_with("/repos/owner/repo/git/blobs/")
                && r.1 == "application/vnd.github.raw+json")
    );
    assert!(requests.iter().all(|r| r.2 == "Bearer test-secret"));
    let dir = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(dir.path()).unwrap();
    let digest = package.digest();
    store
        .install(&ReviewedPackage::try_new(package, &digest).unwrap(), 0)
        .unwrap();
    assert_eq!(
        SkillStore::try_open(dir.path())
            .unwrap()
            .list()
            .unwrap()
            .candidates()
            .len(),
        1
    );
}

#[tokio::test]
async fn rejects_redirects_errors_missing_and_hash_mismatched_blobs_without_partial_package() {
    let fixture = Fixture::start().await;
    for status in [301, 302, 307, 401, 403, 404, 429, 500] {
        fixture.data.lock().unwrap().status = Some(status);
        let error = fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(
            matches!(error, Error::Transient),
            status == 429 || status >= 500
        );
        assert!(!error.to_string().contains("secret"));
    }
    assert_eq!(
        fixture.data.lock().unwrap().requests.len(),
        12,
        "no redirect follow-up requests"
    );
    {
        let mut data = fixture.data.lock().unwrap();
        data.status = None;
        data.missing = true;
    }
    assert!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await
            .is_err()
    );
    {
        let mut data = fixture.data.lock().unwrap();
        data.missing = false;
        data.corrupt = true;
    }
    assert!(matches!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
}

#[tokio::test]
async fn untrusted_tree_shapes_and_declared_limits_fail_before_blob_download() {
    let fixture = Fixture::start().await;
    let original = tree(0);
    let mut variants = vec![];
    let mut t = original.clone();
    t["truncated"] = json!(true);
    variants.push(t);
    let mut t = original.clone();
    t.as_object_mut().unwrap().remove("truncated");
    variants.push(t);
    for (key, value) in [
        ("mode", json!("120000")),
        ("mode", json!("160000")),
        ("sha", json!("invalid")),
        ("size", json!(1_000_001)),
        ("size", Value::Null),
        ("path", json!("skills/research/../escape")),
        ("type", json!("commit")),
    ] {
        let mut t = original.clone();
        t["tree"][0][key] = value;
        variants.push(t);
    }
    let mut t = original.clone();
    let duplicate = t["tree"][0].clone();
    t["tree"].as_array_mut().unwrap().push(duplicate);
    variants.push(t);
    let mut t = original.clone();
    t["tree"][3]["mode"] = json!("120000");
    variants.push(t);
    let mut t = original.clone();
    t["tree"]
        .as_array_mut()
        .unwrap()
        .retain(|e| !e["path"].as_str().unwrap().ends_with("SKILL.md"));
    variants.push(t);
    for variant in variants {
        let before = {
            let mut data = fixture.data.lock().unwrap();
            data.trees.insert(address(0).commit().to_owned(), variant);
            data.requests.len()
        };
        assert!(
            fixture
                .source
                .fetch(&address(0), CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(fixture.data.lock().unwrap().requests.len(), before + 1);
    }
}

#[tokio::test]
async fn streamed_body_limit_cancellation_and_whole_acquisition_deadline_are_enforced() {
    let mut fixture = Fixture::start().await;
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        fixture.source.fetch(&address(0), cancelled).await,
        Err(Error::Cancelled)
    ));
    assert!(fixture.data.lock().unwrap().requests.is_empty());
    {
        let mut data = fixture.data.lock().unwrap();
        data.delay = true;
    }
    let cancel = CancellationToken::new();
    let selected = address(0);
    let future = fixture.source.fetch(&selected, cancel.clone());
    let trigger = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
    };
    let (result, _) = tokio::join!(future, trigger);
    assert!(matches!(result, Err(Error::Cancelled)));
    fixture.source.deadline = Duration::from_millis(20);
    assert!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await
            .unwrap_err()
            .to_string()
            .contains("deadline")
    );
    {
        let mut data = fixture.data.lock().unwrap();
        data.delay = false;
        data.streamed = true;
        let hash = blob(&content(0)["assets/raw.bin"]);
        data.blobs
            .get_mut(&hash)
            .unwrap()
            .extend_from_slice(b"overflow");
    }
    fixture.source.deadline = Duration::from_secs(3);
    assert!(matches!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
}

#[derive(Debug, Clone)]
enum Operation {
    Install(u8),
    FailedFetch(u8),
    Stale(u8),
    Remove,
    Reopen,
}
fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![4 => (0u8..3).prop_map(Operation::Install), 2 => (0u8..3).prop_map(Operation::FailedFetch),
        1 => (0u8..3).prop_map(Operation::Stale), 2 => Just(Operation::Remove), 1 => Just(Operation::Reopen)]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn remote_acquisition_and_persisted_lifecycle_follow_an_independent_model(operations in prop::collection::vec(operation(), 1..25)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let fixture = Fixture::start().await;
            let dir = tempfile::tempdir().unwrap();
            let mut store = SkillStore::try_new(dir.path()).unwrap();
            let mut revision = 0u64;
            let mut installed: Option<u8> = None;
            for (step, operation) in operations.iter().enumerate() {
                let before = std::fs::read(dir.path().join("manifest.json")).unwrap();
                let mut changed = false;
                match *operation {
                    Operation::Install(version) | Operation::Stale(version) => {
                        let package = fixture.source.fetch(&address(version), CancellationToken::new()).await.unwrap();
                        let digest = package.digest();
                        let package = ReviewedPackage::try_new(package, &digest).unwrap();
                        let stale = matches!(operation, Operation::Stale(_));
                        let result = store.install(&package, if stale { revision + 1 } else { revision });
                        if stale { assert!(matches!(result, Err(Error::Conflict)), "step {step}: {operation:?}"); }
                        else {
                            changed = installed != Some(version);
                            if changed { revision += 1; installed = Some(version); }
                            assert_eq!(result.unwrap(), revision, "step {step}: {operation:?}");
                        }
                    }
                    Operation::FailedFetch(version) => {
                        fixture.data.lock().unwrap().missing = true;
                        assert!(fixture.source.fetch(&address(version), CancellationToken::new()).await.is_err());
                        fixture.data.lock().unwrap().missing = false;
                    }
                    Operation::Remove => {
                        changed = installed.is_some();
                        if changed { installed = None; revision += 1; }
                        assert_eq!(store.uninstall("research", revision - u64::from(changed)).unwrap(), revision);
                    }
                    Operation::Reopen => (),
                }
                if !changed { assert_eq!(std::fs::read(dir.path().join("manifest.json")).unwrap(), before, "step {step}: {operation:?}"); }
                store = SkillStore::try_open(dir.path()).unwrap();
                let snapshot = store.snapshot().unwrap();
                assert_eq!(snapshot.revision(), revision, "step {step}: {operation:?}");
                assert_eq!(snapshot.packages().len(), usize::from(installed.is_some()));
                if let Some(version) = installed {
                    let entry = &snapshot.packages()["research"];
                    assert_eq!(entry.source().identifier(), "owner/repo/skills/research");
                    let package = SkillPackage::read_json(dir.path().join("objects").join(entry.digest()).join("package.json")).unwrap();
                    assert_eq!(package.revision(), Some(address(version).commit()));
                    assert_eq!(package.files(), &content(version));
                }
            }
        });
    }
}

#[tokio::test]
async fn repository_root_layout_and_equal_bytes_at_different_commits_preserve_provenance() {
    let fixture = Fixture::start().await;
    let first = fixture
        .source
        .fetch(&address(0), CancellationToken::new())
        .await
        .unwrap();
    let second = fixture
        .source
        .fetch(&address(2), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(first.files(), second.files());
    assert_ne!(first.digest(), second.digest());
    let mut root_tree = tree(0);
    root_tree["tree"]
        .as_array_mut()
        .unwrap()
        .retain_mut(|entry| {
            let path = entry["path"].as_str().unwrap();
            if let Some(relative) = path.strip_prefix("skills/research/") {
                entry["path"] = json!(relative.to_owned());
                true
            } else {
                false
            }
        });
    fixture
        .data
        .lock()
        .unwrap()
        .trees
        .insert(address(0).commit().to_owned(), root_tree);
    let root = GitHubSkill::try_new("OWNER/REPO", "", address(0).commit()).unwrap();
    let package = fixture
        .source
        .fetch(&root, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(package.source().identifier(), "owner/repo");
    assert_eq!(package.files(), &content(0));
}

#[tokio::test]
async fn aggregate_size_count_and_known_length_limits_are_enforced() {
    let fixture = Fixture::start().await;
    let mut too_large = tree(0);
    for i in 0..3 {
        too_large["tree"][i]["size"] = json!(900_000);
    }
    let mut too_many = tree(0);
    for i in 0..129 {
        too_many["tree"]
            .as_array_mut()
            .unwrap()
            .push(json!({"path":format!("skills/research/assets/{i}.txt"),
        "type":"blob", "mode":"100644", "sha":blob(b""), "size":0}));
    }
    for variant in [too_large, too_many] {
        let before = {
            let mut data = fixture.data.lock().unwrap();
            data.trees.insert(address(0).commit().to_owned(), variant);
            data.requests.len()
        };
        assert!(matches!(
            fixture
                .source
                .fetch(&address(0), CancellationToken::new())
                .await,
            Err(Error::Integrity)
        ));
        assert_eq!(fixture.data.lock().unwrap().requests.len(), before + 1);
    }
    {
        let mut data = fixture.data.lock().unwrap();
        data.trees.insert(address(0).commit().to_owned(), tree(0));
        let hash = blob(&content(0)["assets/raw.bin"]);
        data.blobs.get_mut(&hash).unwrap().push(0);
    }
    assert!(matches!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
}

#[tokio::test]
async fn protocol_errors_distinguish_exhausted_quota_from_forbidden_access() {
    let fixture = Fixture::start().await;
    {
        let mut data = fixture.data.lock().unwrap();
        data.status = Some(403);
        data.quota_exhausted = true;
    }
    assert!(matches!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await,
        Err(Error::Transient)
    ));
    fixture.data.lock().unwrap().quota_exhausted = false;
    assert!(matches!(
        fixture
            .source
            .fetch(&address(0), CancellationToken::new())
            .await,
        Err(Error::Adapter(_))
    ));
}

#[tokio::test]
async fn protocol_errors_do_not_echo_untrusted_success_response_values() {
    let fixture = Fixture::start().await;
    fixture.data.lock().unwrap().trees.insert(
        address(0).commit().to_owned(),
        json!({"sha":"a".repeat(40), "truncated":false,
        "tree":"sensitive-remote-payload"}),
    );
    let error = fixture
        .source
        .fetch(&address(0), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("sensitive-remote-payload"));
    assert!(matches!(error, Error::Integrity));
}

#[path = "catalog_tests.rs"]
mod catalog_tests;
#[path = "refs_tests.rs"]
mod refs_tests;

#[path = "taps_tests.rs"]
mod taps_tests;
