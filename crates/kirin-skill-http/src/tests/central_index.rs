use super::*;

fn source(f: &Fixture) -> HermesIndexHttp {
    let mut source = HermesIndexHttp::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = f.source.test_addresses.clone();
    source.url = Url::parse(f.index.base_url())
        .unwrap()
        .join("/central.json")
        .unwrap();
    source
}

#[tokio::test]
async fn central_index_download_checks_rows_and_redirects_with_the_shared_transport() {
    let f = Fixture::new().await;
    f.rows.lock().unwrap().insert(
        "/central.json".into(),
        (302, vec![], Some("/actual.json".into())),
    );
    f.rows.lock().unwrap().insert("/actual.json".into(), (200, serde_json::to_vec(&json!({"skills":[
        {"name":"safe","identifier":"github/a/b/safe","source":"github","trust_level":"builtin"},
        {"name":"broken","identifier":"\n"}
    ]})).unwrap(), None));
    let c = source(&f).fetch(CancellationToken::new()).await.unwrap();
    assert_eq!(c.entries().len(), 1);
    assert_eq!(c.rejected_entries(), 1);
    assert_eq!(f.calls(), vec!["/central.json", "/actual.json"]);
    assert_eq!(
        c.entries()[0].metadata().trust_level(),
        kirin_skill_hub::DiscoveryTrust::Community
    );
}

#[tokio::test]
async fn central_index_errors_and_cancellation_do_not_create_an_available_catalog() {
    let f = Fixture::new().await;
    let source = source(&f);
    assert!(source.fetch(CancellationToken::new()).await.is_err());
    f.rows
        .lock()
        .unwrap()
        .insert("/central.json".into(), (200, b"invalid".to_vec(), None));
    assert!(source.fetch(CancellationToken::new()).await.is_err());
    f.rows.lock().unwrap().insert(
        "/central.json".into(),
        (302, vec![], Some("http://127.0.0.1/private".into())),
    );
    assert!(source.fetch(CancellationToken::new()).await.is_err());
    let token = CancellationToken::new();
    token.cancel();
    let before = f.calls();
    assert!(matches!(source.fetch(token).await, Err(Error::Cancelled)));
    assert_eq!(f.calls(), before);
    assert!(HermesIndexHttp::try_new(Duration::ZERO).is_err());
}

#[tokio::test]
async fn central_index_explicitly_requests_identity_encoding() {
    let app = Router::new().fallback(get(|request: Request<Body>| async move {
        assert_eq!(request.headers()["accept-encoding"], "identity");
        Response::builder()
            .body(Body::from("{\"skills\":[]}"))
            .unwrap()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut source = HermesIndexHttp::try_new(Duration::from_secs(5)).unwrap();
    source.http.test_addresses = Some(BTreeMap::from([(
        "skills.example.org".into(),
        vec![address],
    )]));
    source.url = Url::parse(&format!(
        "http://skills.example.org:{}/central.json",
        address.port()
    ))
    .unwrap();
    assert!(
        source
            .fetch(CancellationToken::new())
            .await
            .unwrap()
            .entries()
            .is_empty()
    );
    task.abort();
}
