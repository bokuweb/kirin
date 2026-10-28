use super::*;

pub(super) fn url_fixture(fixture: &Fixture) -> (UrlSource, UrlSkill) {
    let mut source = UrlSource::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = fixture.source.test_addresses.clone();
    let port = fixture.source.test_addresses.as_ref().unwrap()["skills.example.org"][0].port();
    let address = UrlSkill::try_new(format!(
        "http://skills.example.org:{port}/research/SKILL.md"
    ))
    .unwrap();
    let rows = fixture.rows.lock().unwrap().clone();
    fixture.rows.lock().unwrap().clear();
    for (path, row) in rows {
        if let Some(path) = path.strip_prefix("/.well-known/skills") {
            fixture.rows.lock().unwrap().insert(path.to_owned(), row);
        }
    }
    (source, address)
}

#[tokio::test]
async fn shared_pinned_url_extraction_and_fetch_cases() {
    let cases: Value =
        serde_json::from_str(include_str!("../tests/fixtures/hermes_url.json")).unwrap();
    for case in cases["extraction"].as_array().unwrap() {
        let fixture = Fixture::new().await;
        let (source, address) = url_fixture(&fixture);
        let body = format!(
            "---\nname: research\ndescription: Research things\n---\n{}",
            case["text"].as_str().unwrap()
        );
        fixture
            .rows
            .lock()
            .unwrap()
            .insert("/research/SKILL.md".into(), (200, body.into_bytes(), None));
        let result = source.inspect(&address, CancellationToken::new()).await;
        let expected = &case["kirin"];
        assert_eq!(
            result.is_ok(),
            !expected.is_null(),
            "{}: {result:?}",
            case["id"]
        );
        if let Ok(entry) = result {
            assert_eq!(
                serde_json::to_value(entry.support_paths()).unwrap(),
                *expected,
                "{}",
                case["id"]
            );
        }
        assert_eq!(fixture.calls(), ["/research/SKILL.md"]);
    }
    for case in cases["fetch"].as_array().unwrap() {
        let fixture = Fixture::new().await;
        let (source, address) = url_fixture(&fixture);
        fixture.rows.lock().unwrap().clear();
        fixture.rows.lock().unwrap().insert(
            "/research/SKILL.md".into(),
            (
                200,
                case["body"].as_str().unwrap().as_bytes().to_vec(),
                None,
            ),
        );
        for (path, row) in case["files"].as_object().unwrap() {
            let body: Vec<u8> = if row["bytes"].is_array() {
                serde_json::from_value(row["bytes"].clone()).unwrap()
            } else {
                row["text"].as_str().unwrap_or("").as_bytes().to_vec()
            };
            fixture.rows.lock().unwrap().insert(
                format!("/research/{path}"),
                (row["status"].as_u64().unwrap() as u16, body, None),
            );
        }
        let result = source.fetch(&address, CancellationToken::new()).await;
        assert_eq!(
            result.is_ok(),
            case["kirin"]["ok"].as_bool().unwrap(),
            "{}: {result:?}",
            case["id"]
        );
        assert_eq!(
            serde_json::to_value(fixture.calls()).unwrap(),
            case["kirin"]["paths"],
            "{}",
            case["id"]
        );
        if let Ok(fetched) = result {
            let package = fetched.package();
            assert_eq!(
                serde_json::to_value(package.files().keys().collect::<Vec<_>>()).unwrap(),
                case["kirin"]["files"],
                "{}",
                case["id"]
            );
            assert_eq!(
                package.files()["SKILL.md"],
                case["body"].as_str().unwrap().as_bytes()
            );
            for (path, bytes) in package
                .files()
                .iter()
                .filter(|(path, _)| *path != "SKILL.md")
            {
                let row = &case["files"][path];
                let expected: Vec<u8> = if row["bytes"].is_array() {
                    serde_json::from_value(row["bytes"].clone()).unwrap()
                } else {
                    row["text"].as_str().unwrap().as_bytes().to_vec()
                };
                assert_eq!(*bytes, expected, "{}: {path}", case["id"]);
            }
            assert_eq!(
                serde_json::to_value(fetched.missing()).unwrap(),
                case["kirin"]["missing"],
                "{}",
                case["id"]
            );
            for invalid in [
                json!(["../escape"]),
                json!(["SKILL.md"]),
                json!(["assets/a.bin", "assets/a.bin"]),
                json!(["assets/a.bin", "assets/A.bin"]),
                json!(["assets/a", "assets/a/b"]),
            ] {
                let mut raw = serde_json::to_value(&fetched).unwrap();
                raw["missing"] = invalid;
                assert!(serde_json::from_value::<UrlFetch>(raw).is_err());
            }
            let restored: UrlFetch =
                serde_json::from_value(serde_json::to_value(&fetched).unwrap()).unwrap();
            assert_eq!(restored.package().digest(), package.digest());
            assert_eq!(restored.missing(), fetched.missing());
        }
    }
}

#[test]
fn url_selectors_and_deserialization_validate_before_creation() {
    for input in [
        "https://skills.example.org/research/SKILL.md",
        "https://skills.example.org/research.MD?raw=1",
    ] {
        let address = UrlSkill::try_new(input).unwrap();
        let restored: UrlSkill =
            serde_json::from_value(serde_json::to_value(&address).unwrap()).unwrap();
        assert_eq!(address.url(), restored.url());
    }
    for input in [
        "",
        "https://secret:password@skills.example.org/a.md",
        "http://127.0.0.1/a.md",
        "file:///a.md",
        "https://skills.example.org/a.txt",
        "https://skills.example.org/a.md#anchor",
        "https://skills.example.org/.well-known/skills/research/SKILL.md",
    ] {
        assert!(UrlSkill::try_new(input).is_err(), "{input}");
        assert!(serde_json::from_value::<UrlSkill>(json!(input)).is_err());
    }
    assert!(UrlSource::try_new(Duration::ZERO).is_err());
}

#[tokio::test]
async fn url_inspection_fetches_only_instructions_and_acquisition_preserves_binary() {
    let fixture = Fixture::new().await;
    let (source, address) = url_fixture(&fixture);
    fixture.rows.lock().unwrap().insert(
        "/research/SKILL.md".into(),
        (
            200,
            format!("{SKILL}\nUse `assets/picture.bin`. [Guide](references/guide.md#intro)")
                .into_bytes(),
            None,
        ),
    );
    let entry = source
        .inspect(&address, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(entry.name(), "research");
    assert_eq!(
        entry.support_paths(),
        ["assets/picture.bin", "references/guide.md"]
    );
    assert_eq!(fixture.calls(), ["/research/SKILL.md"]);
    let fetched = source
        .fetch(&address, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        fetched.package().files()["assets/picture.bin"],
        [0, 255, 128]
    );
    assert!(fetched.missing().is_empty());
    assert_eq!(fetched.package().source().provider(), "url");
    assert_eq!(fetched.package().source().identifier(), address.url());
    assert!(fetched.package().revision().is_none());
    let temp = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(temp.path().join("managed")).unwrap();
    let package = fetched.into_package();
    let reviewed = ReviewedPackage::try_new(package.clone(), &package.digest()).unwrap();
    store.install(&reviewed, 0).unwrap();
    let (_, packages) = SkillStore::try_open(temp.path().join("managed"))
        .unwrap()
        .packages()
        .unwrap();
    assert_eq!(packages[0].digest(), package.digest());
}

#[tokio::test]
async fn missing_support_is_explicit_but_failed_root_or_broken_transport_never_succeeds() {
    let fixture = Fixture::new().await;
    let (source, address) = url_fixture(&fixture);
    fixture
        .rows
        .lock()
        .unwrap()
        .remove("/research/references/guide.md");
    let result = source
        .fetch(&address, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.missing(), ["references/guide.md"]);
    assert_eq!(result.package().files().len(), 1);
    assert!(UrlFetch::try_new(result.package().clone(), vec!["SKILL.md".into()]).is_err());
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/research/references/guide.md".into(), (500, vec![], None));
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .is_err()
    );
    fixture.rows.lock().unwrap().remove("/research/SKILL.md");
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn invalid_root_and_unsafe_or_colliding_references_fail_before_support_requests() {
    for body in [
        "No frontmatter",
        "---\nname: Bad\ndescription: Bad\n---\nBody",
        "---\nname: research\ndescription: Good\n---\nRead references/../secret",
        "---\nname: research\ndescription: Good\n---\nRead references/%2e%2e/secret",
        "---\nname: research\ndescription: Good\n---\n[A](A.md) [a](a.md)",
        "---\nname: research\ndescription: Good\n---\nRead `references/a.md` and `references/a.md/child.md`",
    ] {
        let fixture = Fixture::new().await;
        let (source, address) = url_fixture(&fixture);
        fixture.rows.lock().unwrap().insert(
            "/research/SKILL.md".into(),
            (200, body.as_bytes().to_vec(), None),
        );
        assert!(
            source
                .fetch(&address, CancellationToken::new())
                .await
                .is_err(),
            "{body}"
        );
        assert_eq!(fixture.calls(), ["/research/SKILL.md"]);
    }
}

#[tokio::test]
async fn url_precancellation_and_inspection_roundtrip_keep_checked_entries() {
    let fixture = Fixture::new().await;
    let (source, address) = url_fixture(&fixture);
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        source.fetch(&address, token).await,
        Err(Error::Cancelled)
    ));
    assert!(fixture.calls().is_empty());
    let entry = source
        .inspect(&address, CancellationToken::new())
        .await
        .unwrap();
    let restored: UrlEntry = serde_json::from_value(serde_json::to_value(&entry).unwrap()).unwrap();
    assert_eq!(restored.name(), entry.name());
    let mut raw = serde_json::to_value(entry).unwrap();
    raw["support_paths"] = json!(["../escape"]);
    assert!(serde_json::from_value::<UrlEntry>(raw).is_err());
}

#[tokio::test]
async fn direct_file_bundle_and_manifest_boundaries_are_checked() {
    let fixture = Fixture::new().await;
    let (source, address) = url_fixture(&fixture);
    for (size, valid) in [(32_000, true), (32_001, false)] {
        fixture.rows.lock().unwrap().insert(
            "/research/references/guide.md".into(),
            (200, vec![b'a'; size], None),
        );
        assert_eq!(
            source
                .fetch(&address, CancellationToken::new())
                .await
                .is_ok(),
            valid,
            "reference size {size}"
        );
    }
    let body = format!("{SKILL}\nRead assets/one assets/two");
    fixture.rows.lock().unwrap().insert(
        "/research/SKILL.md".into(),
        (200, body.as_bytes().to_vec(), None),
    );
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/research/references/guide.md".into(), (200, vec![], None));
    fixture.rows.lock().unwrap().insert(
        "/research/assets/one".into(),
        (200, vec![0; 1_000_000], None),
    );
    for (size, valid) in [
        (1_000_000 - body.len(), true),
        (1_000_001 - body.len(), false),
    ] {
        fixture
            .rows
            .lock()
            .unwrap()
            .insert("/research/assets/two".into(), (200, vec![255; size], None));
        assert_eq!(
            source
                .fetch(&address, CancellationToken::new())
                .await
                .is_ok(),
            valid,
            "bundle size {}",
            body.len() + 1_000_000 + size
        );
    }
    fixture.rows.lock().unwrap().insert(
        "/research/assets/one".into(),
        (200, vec![0; 1_000_001], None),
    );
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .is_err()
    );
    for (count, valid) in [(127, true), (128, false)] {
        let paths = (0..count).map(|n| format!("assets/{n}.bin")).collect();
        assert_eq!(
            UrlEntry::try_new(
                address.clone(),
                "research".into(),
                "Research things".into(),
                paths
            )
            .is_ok(),
            valid
        );
    }
    let mut root =
        b"---\nname: research\ndescription: Research things\n---\nInstructions ".to_vec();
    root.resize(24_000, b'a');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/research/SKILL.md".into(), (200, root.clone(), None));
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .is_ok()
    );
    root.push(b'a');
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/research/SKILL.md".into(), (200, root, None));
    assert!(
        source
            .fetch(&address, CancellationToken::new())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn direct_redirects_keep_original_base_and_recheck_support_targets() {
    let fixture = Fixture::new().await;
    let (source, address) = url_fixture(&fixture);
    fixture.rows.lock().unwrap().insert(
        "/research/SKILL.md".into(),
        (302, vec![], Some("/relocated/root.md".into())),
    );
    fixture.rows.lock().unwrap().insert(
        "/relocated/root.md".into(),
        (200, SKILL.as_bytes().to_vec(), None),
    );
    let fetched = source
        .fetch(&address, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(fetched.package().source().identifier(), address.url());
    assert_eq!(
        fixture.calls(),
        [
            "/research/SKILL.md",
            "/relocated/root.md",
            "/research/references/guide.md"
        ]
    );
    for location in [
        "http://127.0.0.1/secret",
        "http://user:credential@skills.example.org/a",
        "file:///secret",
    ] {
        fixture.calls.lock().unwrap().clear();
        fixture.rows.lock().unwrap().insert(
            "/research/references/guide.md".into(),
            (302, vec![], Some(location.into())),
        );
        assert!(
            source
                .fetch(&address, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(fixture.calls().len(), 3);
    }
}

async fn direct_support_wire(
    response: Vec<u8>,
    stall: bool,
    cancel_after_headers: bool,
) -> Result<UrlFetch> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socket_address = listener.local_addr().unwrap();
    let (sent, received) = tokio::sync::oneshot::channel();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let observed = calls.clone();
    let server = tokio::spawn(async move {
        for support in [false, true] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut chunk = [0; 4096];
                let count = socket.read(&mut chunk).await.unwrap();
                assert!(count > 0);
                request.extend_from_slice(&chunk[..count]);
            }
            observed.lock().unwrap().push(
                String::from_utf8(request)
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap()
                    .to_owned(),
            );
            if support {
                socket.write_all(&response).await.unwrap();
                let _ = sent.send(());
                if stall {
                    std::future::pending::<()>().await;
                }
                break;
            }
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SKILL}",
                        SKILL.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let mut source = UrlSource::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = Some(BTreeMap::from([(
        "skills.example.org".into(),
        vec![socket_address],
    )]));
    let address = UrlSkill::try_new(format!(
        "http://skills.example.org:{}/research/SKILL.md",
        socket_address.port()
    ))
    .unwrap();
    let cancel = CancellationToken::new();
    let cancellation = cancel_after_headers.then(|| {
        let token = cancel.clone();
        tokio::spawn(async move {
            received.await.unwrap();
            token.cancel();
        })
    });
    let result = source.fetch(&address, cancel).await;
    server.abort();
    let _ = server.await;
    if let Some(cancellation) = cancellation {
        cancellation.await.unwrap();
    }
    assert_eq!(
        *calls.lock().unwrap(),
        [
            "GET /research/SKILL.md HTTP/1.1",
            "GET /research/references/guide.md HTTP/1.1"
        ]
    );
    result
}

#[tokio::test]
async fn direct_support_truncation_and_cancellation() {
    let short = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\na".to_vec();
    assert!(
        direct_support_wire(short.clone(), false, false)
            .await
            .is_err()
    );
    let malformed =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nbad\r\n0\r\n\r\n".to_vec();
    assert!(direct_support_wire(malformed, false, false).await.is_err());
    assert!(matches!(
        direct_support_wire(short, true, true).await,
        Err(Error::Cancelled)
    ));
}

#[tokio::test(start_paused = true)]
async fn direct_support_shares_the_whole_operation_deadline() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Keep paused time from auto-advancing while real loopback I/O is pending.
    let clock_guard = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socket_address = listener.local_addr().unwrap();
    let (root_sent, root_received) = tokio::sync::oneshot::channel();
    let (release_root, root_released) = tokio::sync::oneshot::channel();
    let (support_sent, support_received) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut root_sent = Some(root_sent);
        let mut root_released = Some(root_released);
        for path in ["/research/SKILL.md", "/research/references/guide.md"] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                let mut chunk = [0; 4096];
                let count = socket.read(&mut chunk).await.unwrap();
                assert!(count > 0);
                request.extend_from_slice(&chunk[..count]);
            }
            assert!(request.starts_with(format!("GET {path} HTTP/1.1\r\n").as_bytes()));
            if path.ends_with("guide.md") {
                support_sent.send(()).unwrap();
                // Leave the support response pending beyond the operation deadline.
                std::future::pending::<()>().await;
                return;
            }
            root_sent.take().unwrap().send(()).unwrap();
            root_released.take().unwrap().await.unwrap();
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SKILL}",
                        SKILL.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    let mut source = UrlSource::try_new(Duration::from_millis(500)).unwrap();
    source.http.test_addresses = Some(BTreeMap::from([(
        "skills.example.org".into(),
        vec![socket_address],
    )]));
    let address = UrlSkill::try_new(format!(
        "http://skills.example.org:{}/research/SKILL.md",
        socket_address.port()
    ))
    .unwrap();
    let fetch = tokio::spawn(async move { source.fetch(&address, CancellationToken::new()).await });
    root_received.await.unwrap();
    tokio::time::advance(Duration::from_millis(300)).await;
    release_root.send(()).unwrap();
    support_received.await.unwrap();
    tokio::time::advance(Duration::from_millis(199)).await;
    tokio::task::yield_now().await;
    assert!(
        !fetch.is_finished(),
        "the operation must remain pending before 500 ms"
    );
    tokio::time::advance(Duration::from_millis(2)).await;
    for _ in 0..16 {
        if fetch.is_finished() {
            break;
        }
        tokio::task::yield_now().await;
    }
    server.abort();
    clock_guard.abort();
    assert!(
        fetch.is_finished(),
        "support acquisition must not reset the 500 ms deadline"
    );
    assert!(
        matches!(fetch.await.unwrap(), Err(Error::Adapter(message)) if message == "URL skill acquisition deadline")
    );
    let _ = server.await;
    let _ = clock_guard.await;
}

#[tokio::test]
async fn unnamed_draft_fetches_once_then_names_offline_and_installs_checked_bytes() {
    let fixture = Fixture::new().await;
    let (source, original) = url_fixture(&fixture);
    let address =
        UrlSkill::try_new(original.url().replace("/research/SKILL.md", "/SKILL.md")).unwrap();
    let body = b"# Body\nUse `assets/picture.bin` and `references/missing.md`.\n";
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/SKILL.md".into(), (200, body.to_vec(), None));
    fixture
        .rows
        .lock()
        .unwrap()
        .insert("/assets/picture.bin".into(), (200, vec![0, 255, 128], None));
    let draft = source
        .fetch_draft(&address, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        fixture.calls(),
        ["/SKILL.md", "/assets/picture.bin", "/references/missing.md"]
    );
    fixture.task.abort();
    let draft: UrlDraft = serde_json::from_slice(&serde_json::to_vec(&draft).unwrap()).unwrap();
    assert_eq!(draft.files()["SKILL.md"], body);
    assert_eq!(draft.missing(), ["references/missing.md"]);
    assert!(draft.finalize(None, None).is_err());
    let fetched = draft.finalize(Some("chosen"), None).unwrap();
    assert_eq!(
        fetched.package().files()["assets/picture.bin"],
        [0, 255, 128]
    );
    let root = tempfile::tempdir().unwrap();
    let store = SkillStore::try_new(root.path().join("managed")).unwrap();
    let approved =
        ReviewedPackage::try_new(fetched.package().clone(), &fetched.package().digest()).unwrap();
    store.install(&approved, 0).unwrap();
    let reopened = SkillStore::try_open(root.path().join("managed")).unwrap();
    let (revision, packages) = reopened.packages().unwrap();
    assert_eq!(revision, 1);
    assert_eq!(packages[0].files(), fetched.package().files());
}
