use super::*;
use std::io::{Cursor, Write};

mod cache;
mod discovery;
mod owners;
mod retries;
mod search_cache;

struct Registry {
    source: ClawHubSource,
    rows: Rows,
    calls: Calls,
    task: tokio::task::JoinHandle<()>,
}
impl Registry {
    async fn new() -> Self {
        let rows: Rows = Default::default();
        let calls: Calls = Default::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .fallback(get(
                |State((rows, calls)): State<(Rows, Calls)>, request: Request<Body>| async move {
                    let key = request.uri().path_and_query().unwrap().as_str().to_owned();
                    calls.lock().unwrap().push(key.clone());
                    let (status, bytes, location) = rows
                        .lock()
                        .unwrap()
                        .get(&key)
                        .cloned()
                        .unwrap_or((404, vec![], None));
                    let mut response = Response::builder().status(status);
                    if let Some(location) = location {
                        response = response.header("location", location);
                    }
                    response.body(Body::from(bytes)).unwrap()
                },
            ))
            .with_state((rows.clone(), calls.clone()));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut source = ClawHubSource::try_new(Duration::from_secs(5)).unwrap();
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
            calls,
            task,
        }
    }
    fn row(&self, path: &str, status: u16, bytes: Vec<u8>) {
        self.rows
            .lock()
            .unwrap()
            .insert(format!("/api/v1/{path}"), (status, bytes, None));
    }
    fn json(&self, path: &str, value: Value) {
        self.row(path, 200, serde_json::to_vec(&value).unwrap());
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    async fn fetch(&self, id: &str) -> Result<Option<SkillPackage>> {
        self.source
            .fetch(&ClawHubSkill::try_new(id)?, CancellationToken::new())
            .await
    }
}
impl Drop for Registry {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes) in files {
        zip.start_file(
            *path,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[tokio::test]
async fn shared_pinned_reference_identity_and_version_fallback_cases() {
    let cases: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/hermes_clawhub.json")).unwrap();
    for case in cases["identifiers"].as_array().unwrap() {
        let observed = ClawHubSkill::try_new(case["input"].as_str().unwrap())
            .ok()
            .map(|id| json!([id.slug(), id.owner()]));
        assert_eq!(observed.unwrap_or(Value::Null), case["expected"]);
    }
    for case in cases["fetch"].as_array().unwrap() {
        let r = Registry::new().await;
        let mut expected_calls = vec![];
        for call in case["calls"].as_array().unwrap() {
            let path = call["path"].as_str().unwrap();
            let mut url = r.source.base.join(path).unwrap();
            for key in ["slug", "version", "owner"] {
                if let Some(value) = call["params"][key].as_str() {
                    url.query_pairs_mut().append_pair(key, value);
                }
            }
            let key = url.as_str().strip_prefix(r.source.base.as_str()).unwrap();
            expected_calls.push(format!("/api/v1/{key}"));
            if path == "download" {
                if let Some(files) = case["zip_files"].as_object() {
                    let files: Vec<_> = files
                        .iter()
                        .map(|(p, v)| (p.as_str(), v.as_str().unwrap().as_bytes()))
                        .collect();
                    r.row(key, 200, archive(&files));
                }
            } else if let Some(data) = case["responses"].get(path) {
                r.json(key, data.clone());
            }
        }
        let result = r.fetch(case["identifier"].as_str().unwrap()).await.unwrap();
        if case["expected"].is_null() {
            assert!(result.is_none(), "{}", case["id"]);
        } else {
            let result = result.unwrap();
            let source = format!(
                "{}@{}",
                case["expected"]["identifier"].as_str().unwrap(),
                case["version"].as_str().unwrap()
            );
            assert_eq!(result.source().identifier(), source);
            let files: BTreeMap<_, _> = case["expected"]["files"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap().as_bytes().to_vec()))
                .collect();
            assert_eq!(result.files(), &files);
        }
        assert_eq!(r.calls(), expected_calls, "{}", case["id"]);
    }
}

#[test]
fn checked_identifiers_follow_owner_aware_reference_forms() {
    for (input, slug, owner) in [
        ("research", "research", None),
        ("clawhub/research", "research", None),
        ("@Owner/research", "research", Some("Owner")),
        ("clawhub/@Owner/research", "research", Some("Owner")),
        ("Owner/skills/research", "research", Some("Owner")),
        (" Owner/SKILLS/research/ ", "research", Some("Owner")),
    ] {
        let id = ClawHubSkill::try_new(input).unwrap();
        assert_eq!(id.slug(), slug);
        assert_eq!(id.owner(), owner);
        let replay: ClawHubSkill =
            serde_json::from_value(serde_json::to_value(&id).unwrap()).unwrap();
        assert_eq!(id, replay);
    }
    for input in [
        "",
        "owner/research",
        "owner/repo/research",
        "../x",
        "a?owner=b",
        "@a/b#x",
        "@a/é",
        "a\nb",
        "a%2fb",
    ] {
        assert!(ClawHubSkill::try_new(input).is_err(), "{input}");
        assert!(serde_json::from_value::<ClawHubSkill>(json!(input)).is_err());
    }
    assert!(ClawHubSource::try_new(Duration::ZERO).is_err());
}

#[tokio::test]
async fn zip_fetch_keeps_owner_version_and_manifest_identity_without_installing() {
    let r = Registry::new().await;
    r.json("skills/research?owner=Owner", json!({"skill":{"slug":"research","displayName":"Research","summary":"A skill"},"owner":{"handle":"owner"},"latestVersion":{"version":"1.2.3+build.4"}}));
    r.row(
        "download?slug=research&version=1.2.3%2Bbuild.4&owner=Owner",
        200,
        archive(&[
            ("SKILL.md", SKILL.as_bytes()),
            ("references/guide.md", b"Guide"),
            ("assets/binary.bin", &[255, 0]),
            ("../outside", b"skip"),
        ]),
    );
    let package = r.fetch("clawhub/@Owner/research").await.unwrap().unwrap();
    assert_eq!(package.name(), "research");
    assert_eq!(
        package.source(),
        &PackageSource::try_new("clawhub", "@Owner/research@1.2.3+build.4").unwrap()
    );
    assert_eq!(package.files().len(), 2);
    assert_eq!(
        r.calls(),
        vec![
            "/api/v1/skills/research?owner=Owner",
            "/api/v1/download?slug=research&version=1.2.3%2Bbuild.4&owner=Owner"
        ]
    );
}

#[tokio::test]
async fn missing_owner_stays_scoped_and_all_version_resolution_routes_work() {
    for detail in [
        json!({"latestVersion":{"version":"v1"}}),
        json!({"tags":{"latest":"v1"}}),
        json!({}),
    ] {
        for versions in [
            json!({"items":[{"version":"v1"}]}),
            json!([{"version":"v1"}]),
        ] {
            let r = Registry::new().await;
            r.json("skills/research?owner=alice", detail.clone());
            r.json("skills/research/versions?owner=alice", versions);
            r.json(
                "skills/research/versions/v1?owner=alice",
                json!({"version":{"files":{"SKILL.md":SKILL,"references/guide.md":"Guide"}}}),
            );
            let package = r.fetch("@alice/research").await.unwrap().unwrap();
            assert_eq!(package.source().identifier(), "@alice/research@v1");
            assert!(r.calls().iter().all(|path| path.ends_with("owner=alice")));
        }
    }
}

#[tokio::test]
async fn inspection_enriches_owner_and_cannot_deserialize_invalid_metadata() {
    let r = Registry::new().await;
    r.json("skills/research", json!({"skill":{"slug":"research","displayName":"Research","summary":"Useful","tags":{"latest":"1","rust":"1"}},"owner":{"handle":"alice"}}));
    let entry = r
        .source
        .inspect(
            &ClawHubSkill::try_new("research").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(entry.address().identifier(), "@alice/research");
    assert_eq!(entry.name(), "Research");
    assert_eq!(entry.description(), "Useful");
    assert_eq!(entry.tags(), &["rust"]);
    let value = serde_json::to_value(&entry).unwrap();
    let _: ClawHubEntry = serde_json::from_value(value.clone()).unwrap();
    let mut invalid = value;
    invalid["name"] = json!("");
    assert!(serde_json::from_value::<ClawHubEntry>(invalid).is_err());
}

#[tokio::test]
async fn wrong_owner_or_slug_never_becomes_a_package() {
    let r = Registry::new().await;
    r.json(
        "skills/research?owner=alice",
        json!({"owner":"mallory","latestVersion":{"version":"v1"}}),
    );
    assert!(r.fetch("@alice/research").await.unwrap().is_none());
    assert_eq!(r.calls().len(), 1);
    r.json(
        "skills/research?owner=alice",
        json!({"slug":"other","owner":"alice","latestVersion":{"version":"v1"}}),
    );
    assert!(r.fetch("@alice/research").await.is_err());
    assert_eq!(r.calls().len(), 2);
}

#[tokio::test]
async fn inline_and_raw_fallback_validate_paths_before_contacting_remote_hosts() {
    let r = Registry::new().await;
    r.json(
        "skills/research",
        json!({"owner":"alice","latestVersion":{"version":"v1"}}),
    );
    r.row(
        "download?slug=research&version=v1&owner=alice",
        200,
        b"not a zip".to_vec(),
    );
    let raw = r.source.base.join("raw").unwrap().to_string();
    r.row("raw", 200, b"Guide".to_vec());
    r.json("skills/research/versions/v1?owner=alice", json!({"files":[{"path":"SKILL.md","content":SKILL},{"name":"references/guide.md","downloadUrl":raw}]}));
    assert_eq!(r.fetch("research").await.unwrap().unwrap().files().len(), 2);
    r.json(
        "skills/research/versions/v1?owner=alice",
        json!({"files":[{"path":"../outside","rawUrl":"http://127.0.0.1/private"}]}),
    );
    let before = r.calls().len();
    assert!(r.fetch("research").await.is_err());
    assert_eq!(r.calls().len() - before, 3);
}

#[tokio::test]
async fn absence_is_distinct_from_bad_metadata_http_errors_and_cancellation() {
    let r = Registry::new().await;
    assert!(r.fetch("research").await.unwrap().is_none());
    for (status, bytes) in [
        (200, b"not json".to_vec()),
        (200, b"[]".to_vec()),
        (409, vec![]),
        (429, vec![]),
        (500, vec![]),
    ] {
        r.row("skills/research", status, bytes);
        assert!(r.fetch("research").await.is_err());
    }
    let cancel = CancellationToken::new();
    cancel.cancel();
    let before = r.calls().len();
    assert!(matches!(
        r.source
            .fetch(&ClawHubSkill::try_new("research").unwrap(), cancel)
            .await,
        Err(Error::Cancelled)
    ));
    assert_eq!(r.calls().len(), before);
}

#[tokio::test]
async fn duplicate_members_and_case_collisions_are_rejected_and_large_members_skipped() {
    let r = Registry::new().await;
    r.json("skills/research", json!({"latestVersion":{"version":"v1"}}));
    for files in [
        vec![
            ("SKILL.md", SKILL.as_bytes()),
            ("skill.md", SKILL.as_bytes()),
        ],
        vec![
            ("SKILL.md", SKILL.as_bytes()),
            ("references/guide.md", b"Guide"),
            ("references/Guide.md", b"Other"),
        ],
    ] {
        r.row("download?slug=research&version=v1", 200, archive(&files));
        assert!(r.fetch("research").await.is_err());
    }
    let large = vec![b'x'; 500_001];
    r.row(
        "download?slug=research&version=v1",
        200,
        archive(&[
            ("SKILL.md", SKILL.as_bytes()),
            ("references/guide.md", b"Guide"),
            ("large.txt", &large),
        ]),
    );
    assert_eq!(r.fetch("research").await.unwrap().unwrap().files().len(), 2);
}

#[tokio::test]
async fn skipped_binary_members_still_count_toward_the_decoding_budget() {
    let r = Registry::new().await;
    r.json("skills/research", json!({"latestVersion":{"version":"v1"}}));
    let binary = vec![0xff; 500_000];
    r.row(
        "download?slug=research&version=v1",
        200,
        archive(&[
            ("SKILL.md", SKILL.as_bytes()),
            ("references/guide.md", b"Guide"),
            ("a.bin", &binary),
            ("b.bin", &binary),
            ("c.bin", &binary),
            ("d.bin", &binary),
            ("e.bin", &binary),
        ]),
    );
    assert!(r.fetch("research").await.is_err());
}

#[tokio::test]
async fn exact_duplicate_zip_members_cannot_silently_replace_instructions() {
    let r = Registry::new().await;
    r.json("skills/research", json!({"latestVersion":{"version":"v1"}}));
    // The ZIP writer refuses duplicate names. Replace equal-length local and
    // central names after writing; payloads and CRCs remain valid.
    let mut bytes = archive(&[
        ("SKILL.md", SKILL.as_bytes()),
        ("OTHER.md", SKILL.as_bytes()),
        ("references/guide.md", b"Guide"),
    ]);
    for offset in 0..bytes.len() - 7 {
        if &bytes[offset..offset + 8] == b"OTHER.md" {
            bytes[offset..offset + 8].copy_from_slice(b"SKILL.md");
        }
    }
    r.row("download?slug=research&version=v1", 200, bytes);
    assert!(matches!(r.fetch("research").await, Err(Error::Integrity)));
}

#[tokio::test]
async fn version_fallback_rejects_conflicting_identity_duplicates_and_private_urls() {
    let r = Registry::new().await;
    r.json(
        "skills/research?owner=alice",
        json!({"latestVersion":{"version":"v1"}}),
    );
    for data in [
        json!({"owner":"mallory", "files":{"SKILL.md":SKILL,"references/guide.md":"Guide"}}),
        json!({"version":"v2", "files":{"SKILL.md":SKILL,"references/guide.md":"Guide"}}),
        json!({"version":{"owner":"mallory","files":{"SKILL.md":SKILL,"references/guide.md":"Guide"}}}),
        json!({"version":{"version":"v2","files":{"SKILL.md":SKILL,"references/guide.md":"Guide"}}}),
        json!({"files":[{"path":"SKILL.md","content":SKILL},{"path":"SKILL.md","content":SKILL}]}),
        json!({"files":[{"path":"SKILL.md","rawUrl":"http://127.0.0.1/private"}]}),
    ] {
        r.json("skills/research/versions/v1?owner=alice", data);
        let before = r.calls().len();
        assert!(r.fetch("@alice/research").await.is_err());
        assert_eq!(r.calls().len() - before, 3);
    }
    for version in ["..", ".", "v 1", "v\n1"] {
        r.json(
            "skills/research?owner=alice",
            json!({"latestVersion":{"version":version}}),
        );
        let before = r.calls().len();
        assert!(r.fetch("@alice/research").await.is_err());
        assert_eq!(r.calls().len() - before, 1);
    }
}

#[tokio::test]
async fn cancellation_and_overall_deadline_cover_a_stalled_download_after_detail() {
    for cancel_download in [true, false] {
        let entered = std::sync::Arc::new(tokio::sync::Notify::new());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let notice = entered.clone();
        let app = Router::new().fallback(get(move |request: Request<Body>| {
            let notice = notice.clone();
            async move {
                if request.uri().path().ends_with("/download") {
                    notice.notify_one();
                    std::future::pending::<()>().await;
                }
                axum::Json(json!({"latestVersion":{"version":"v1"}}))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut source = ClawHubSource::try_new(Duration::from_secs(1)).unwrap();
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
        let id = ClawHubSkill::try_new("research").unwrap();
        let fetch = source.fetch(&id, cancel.clone());
        tokio::pin!(fetch);
        tokio::select! {
            _ = entered.notified() => (),
            result = &mut fetch => panic!("fetch ended before download: {result:?}"),
        }
        if cancel_download {
            cancel.cancel();
        }
        let result = tokio::time::timeout(Duration::from_secs(3), fetch)
            .await
            .unwrap();
        if cancel_download {
            assert!(matches!(result, Err(Error::Cancelled)));
        } else {
            assert!(
                matches!(result, Err(Error::Adapter(message)) if message == "well-known acquisition deadline")
            );
        }
        server.abort();
    }
}

#[tokio::test]
async fn zip_directory_guards_duplicate_counts_truncation_and_oversized_catalogs() {
    let r = Registry::new().await;
    r.json("skills/research", json!({"latestVersion":{"version":"v1"}}));
    let normal = archive(&[
        ("SKILL.md", SKILL.as_bytes()),
        ("references/guide.md", b"Guide"),
    ]);
    r.row("download?slug=research&version=v1", 200, normal.clone());
    assert!(r.fetch("research").await.unwrap().is_some());
    for count in [0u16, 4097, u16::MAX] {
        let mut bytes = normal.clone();
        let end = bytes.len() - 22;
        bytes[end + 8..end + 10].copy_from_slice(&count.to_le_bytes());
        bytes[end + 10..end + 12].copy_from_slice(&count.to_le_bytes());
        r.row("download?slug=research&version=v1", 200, bytes);
        assert!(r.fetch("research").await.is_err());
    }
    let mut corrupt = normal.clone();
    let end = corrupt.len() - 22;
    corrupt[end + 12..end + 16].copy_from_slice(&u32::MAX.to_le_bytes());
    r.row("download?slug=research&version=v1", 200, corrupt);
    assert!(r.fetch("research").await.is_err());
    r.row(
        "download?slug=research&version=v1",
        200,
        b"not zip".to_vec(),
    );
    assert!(r.fetch("research").await.unwrap().is_none());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn checked_identity_survives_every_supported_owner_form(owner in "[A-Za-z0-9][A-Za-z0-9._-]{0,40}", slug in "[A-Za-z0-9][A-Za-z0-9._-]{0,40}") {
        for input in [format!("@{owner}/{slug}"), format!("clawhub/@{owner}/{slug}"), format!("{owner}/skills/{slug}")] {
            let id = ClawHubSkill::try_new(input).unwrap();
            prop_assert_eq!(id.owner(), Some(owner.as_str()));
            prop_assert_eq!(id.slug(), slug.as_str());
            prop_assert_eq!(ClawHubSkill::try_new(id.identifier()).unwrap(), id);
        }
    }
}
