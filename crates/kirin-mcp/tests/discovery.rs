use kirin_core::*;
use kirin_mcp::*;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

#[derive(Default)]
struct Gate {
    hold: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[derive(Clone)]
struct Pages {
    pages: Arc<Mutex<Vec<std::result::Result<ListToolsResult, ErrorData>>>>,
    calls: Arc<AtomicUsize>,
    executions: Arc<AtomicUsize>,
    capable: bool,
    peer: Arc<OnceLock<rmcp::Peer<RoleServer>>>,
    gate: Arc<Gate>,
}
impl Pages {
    fn new(pages: Vec<ListToolsResult>) -> Self {
        Self {
            pages: Arc::new(Mutex::new(pages.into_iter().map(Ok).collect())),
            calls: Arc::default(),
            executions: Arc::default(),
            capable: true,
            peer: Arc::default(),
            gate: Arc::default(),
        }
    }
}
impl ServerHandler for Pages {
    async fn call_tool(
        &self,
        _: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        Ok(CallToolResult::success(vec![ContentBlock::text("ok")]).into())
    }
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        if self.capable {
            info.capabilities = ServerCapabilities::builder().enable_tools().build();
        }
        info
    }
    async fn list_tools(
        &self,
        params: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.peer.set(context.peer.clone());
        let index = params
            .and_then(|p| p.cursor)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let result = self
            .pages
            .lock()
            .unwrap()
            .get(index)
            .cloned()
            .unwrap_or_else(|| Err(ErrorData::internal_error("missing page", None)));
        if self.gate.hold.swap(false, Ordering::SeqCst) {
            self.gate.entered.notify_one();
            tokio::select! {
                _ = self.gate.release.notified() => {}
                _ = context.ct.cancelled() => return Err(ErrorData::internal_error("cancelled", None)),
            }
        }
        result
    }
}

#[tokio::test]
async fn http_tool_list_notifications_replace_the_generation_without_an_explicit_refresh() {
    let pages = Pages::new(vec![page(&["echo"], None)]);
    let state = pages.pages.clone();
    let peer = pages.peer.clone();
    let calls = pages.calls.clone();
    let (hub, server) = connect_http(pages).await;
    *state.lock().unwrap() = vec![Ok(page(&[], None))];
    peer.get()
        .unwrap()
        .notify_tool_list_changed()
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if hub.catalog().await.unwrap().len() == 3 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    hub.close().await;
    server.abort();
}
async fn connect_http(pages: Pages) -> (McpTools, tokio::task::JoinHandle<()>) {
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    let service: StreamableHttpService<Pages, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(pages.clone()),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().nest_service("/mcp", service);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    // This fixture emits session-scoped notifications over the legacy GET stream.
    let configuration = McpConfiguration::try_new(
        vec![Connection::Http {
            name: "test".into(),
            url: format!("http://{addr}/mcp"),
            bearer_env: None,
            tools: policies(),
        }],
        BTreeMap::new(),
    )
    .unwrap()
    .try_with_protocols(BTreeMap::from([("test".into(), McpProtocol::Legacy)]))
    .unwrap();
    let hub = McpTools::connect_configuration(configuration)
        .await
        .unwrap();
    (hub, server)
}
fn tool(name: &str) -> Tool {
    Tool::new(
        name.to_owned(),
        "description",
        json!({"type":"object"}).as_object().unwrap().clone(),
    )
}
fn page(names: &[&str], cursor: Option<String>) -> ListToolsResult {
    ListToolsResult {
        tools: names.iter().map(|name| tool(name)).collect(),
        next_cursor: cursor,
        ..Default::default()
    }
}
fn policies() -> BTreeMap<String, ToolPolicy> {
    BTreeMap::from([("echo".into(), ToolPolicy::ReadOnly { poll: false })])
}
async fn serve(
    pages: Pages,
) -> (
    rmcp::service::RunningService<rmcp::RoleClient, ()>,
    tokio::task::JoinHandle<()>,
) {
    let (a, b) = tokio::io::duplex(65536);
    let server = tokio::spawn(async move {
        pages.serve(a).await.unwrap().waiting().await.unwrap();
    });
    (().serve(b).await.unwrap(), server)
}

#[tokio::test]
async fn collects_tool_pages_before_publishing_the_allowlist() {
    let pages = Pages::new(vec![
        page(&["hidden"], Some("1".into())),
        page(&["echo"], None),
    ]);
    let calls = pages.calls.clone();
    let (client, server) = serve(pages).await;
    let mut hub = McpTools::default();
    hub.attach("test", client, policies()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(
        hub.catalog()
            .await
            .unwrap()
            .iter()
            .any(|spec| spec.name == "test__echo")
    );
    hub.close().await;
    server.await.unwrap();
}

#[tokio::test]
async fn a_failed_fresh_discovery_cannot_use_the_sdk_cached_catalog() {
    let mut cached = page(&["echo"], None);
    cached.ttl_ms = Some(60_000);
    let pages = Pages::new(vec![cached]);
    let state = pages.pages.clone();
    let (client, server) = serve(pages).await;
    assert_eq!(client.list_all_tools().await.unwrap().len(), 1);
    *state.lock().unwrap() = vec![Err(ErrorData::internal_error("offline", None))];
    let mut hub = McpTools::default();
    assert!(hub.attach("test", client, policies()).await.is_err());
    assert!(hub.catalog().await.unwrap().is_empty());
    assert!(hub.instructions().unwrap().is_empty());
    hub.close().await;
    server.await.unwrap();
}

#[tokio::test]
async fn malformed_or_unbounded_tool_pages_never_publish_a_partial_generation() {
    let mut huge = tool("hidden");
    huge.description = Some("x".repeat(2_000_001).into());
    let scenarios = [
        vec![page(&["echo"], Some("0".into()))],
        vec![page(&["echo"], Some("x".repeat(8193)))],
        (0..65)
            .map(|i| {
                page(
                    if i == 0 { &["echo"] } else { &[] },
                    Some((i + 1).to_string()),
                )
            })
            .collect(),
        vec![ListToolsResult {
            tools: (0..2049).map(|i| tool(&format!("t{i}"))).collect(),
            ..Default::default()
        }],
        vec![page(&["echo", "echo"], None)],
        vec![ListToolsResult {
            tools: vec![tool("echo"), huge],
            ..Default::default()
        }],
    ];
    for scenario in scenarios {
        let pages = Pages::new(scenario);
        let calls = pages.calls.clone();
        let (client, server) = serve(pages).await;
        let mut hub = McpTools::default();
        assert!(hub.attach("test", client, policies()).await.is_err());
        assert!(calls.load(Ordering::SeqCst) <= 64);
        assert!(hub.catalog().await.unwrap().is_empty());
        hub.close().await;
        server.await.unwrap();
    }
}

#[tokio::test]
async fn a_resource_only_server_does_not_receive_tools_list() {
    let mut pages = Pages::new(vec![]);
    pages.capable = false;
    let calls = pages.calls.clone();
    let (client, server) = serve(pages).await;
    let mut hub = McpTools::default();
    hub.attach("resources", client, policies()).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(hub.catalog().await.unwrap().len(), 3);
    hub.close().await;
    server.await.unwrap();
}

#[tokio::test]
async fn refresh_replaces_a_complete_generation_and_failed_refresh_keeps_the_last_good_one() {
    let pages = Pages::new(vec![page(&["echo"], None)]);
    let state = pages.pages.clone();
    let (client, server) = serve(pages).await;
    let mut hub = McpTools::default();
    hub.attach("test", client, policies()).await.unwrap();
    let original = hub.catalog().await.unwrap();
    *state.lock().unwrap() = vec![
        Ok(page(&[], Some("1".into()))),
        Err(ErrorData::internal_error("broken", None)),
    ];
    assert!(hub.refresh("test").await.is_err());
    assert_eq!(
        serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
        serde_json::to_value(&original).unwrap()
    );

    *state.lock().unwrap() = vec![Ok(page(&[], None))];
    hub.refresh("test").await.unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 3);
    *state.lock().unwrap() = vec![Ok(page(&["echo"], None))];
    hub.refresh("test").await.unwrap();
    assert_eq!(
        serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
        serde_json::to_value(&original).unwrap()
    );
    assert!(hub.refresh("unknown").await.is_err());
    hub.close().await;
    server.await.unwrap();
}

// The oracle stores only advertised/committed version numbers, never production
// routes, schemas or validation helpers. Every command crosses the public adapter.
#[derive(Clone, Debug)]
enum Advertisement {
    Version(u8),
    Empty,
    Offline,
    Duplicate,
    InvalidSchema,
}
#[derive(Clone, Debug)]
enum Command {
    Advertise(usize, Advertisement),
    Refresh(usize),
    Remember(usize),
    Invoke(usize),
}

fn commands() -> impl proptest::strategy::Strategy<Value = Command> {
    use proptest::prelude::*;
    let advertisement = prop_oneof![
        (0u8..8).prop_map(Advertisement::Version),
        Just(Advertisement::Empty),
        Just(Advertisement::Offline),
        Just(Advertisement::Duplicate),
        Just(Advertisement::InvalidSchema),
    ];
    prop_oneof![
        4 => (0usize..2, advertisement).prop_map(|(server, ad)| Command::Advertise(server, ad)),
        4 => (0usize..2).prop_map(Command::Refresh),
        1 => (0usize..2).prop_map(Command::Remember),
        3 => (0usize..2).prop_map(Command::Invoke),
    ]
}
fn advertised(ad: &Advertisement) -> Vec<std::result::Result<ListToolsResult, ErrorData>> {
    match ad {
        Advertisement::Version(version) => {
            let mut echo = tool("echo");
            echo.description = Some(format!("version {version}").into());
            echo.input_schema = Arc::new(
                json!({"type":"object", "properties":{"v":{"const":version}}})
                    .as_object()
                    .unwrap()
                    .clone(),
            );
            vec![Ok(ListToolsResult {
                tools: vec![echo],
                ..Default::default()
            })]
        }
        Advertisement::Empty => vec![Ok(page(&[], None))],
        Advertisement::Offline => vec![
            Ok(page(&[], Some("1".into()))),
            Err(ErrorData::internal_error("offline", None)),
        ],
        Advertisement::Duplicate => vec![Ok(page(&["echo", "echo"], None))],
        Advertisement::InvalidSchema => {
            let mut echo = tool("echo");
            echo.input_schema = Arc::new(json!({"type":"bogus"}).as_object().unwrap().clone());
            vec![Ok(ListToolsResult {
                tools: vec![echo],
                ..Default::default()
            })]
        }
    }
}

#[tokio::test]
async fn concurrent_refreshes_serialize_and_keep_the_previous_generation_visible_during_io() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let pages = Pages::new(vec![]);
        *pages.pages.lock().unwrap() = advertised(&Advertisement::Version(0));
        let (client, server) = serve(pages.clone()).await;
        let mut hub = McpTools::default();
        hub.attach("test", client, policies()).await.unwrap();
        let hub = Arc::new(hub);
        pages.gate.hold.store(true, Ordering::SeqCst);
        *pages.pages.lock().unwrap() = advertised(&Advertisement::Version(1));
        let first_hub = hub.clone();
        let first = tokio::spawn(async move { first_hub.refresh("test").await });
        pages.gate.entered.notified().await;
        assert_eq!(
            hub.catalog()
                .await
                .unwrap()
                .iter()
                .find(|tool| tool.name == "test__echo")
                .unwrap()
                .description,
            "version 0"
        );
        *pages.pages.lock().unwrap() = advertised(&Advertisement::Version(2));
        let second_hub = hub.clone();
        let (started, waiting) = tokio::sync::oneshot::channel();
        let second = tokio::spawn(async move {
            started.send(()).unwrap();
            second_hub.refresh("test").await
        });
        waiting.await.unwrap();
        assert_eq!(
            pages.calls.load(Ordering::SeqCst),
            2,
            "second discovery must wait outside the wire"
        );
        pages.gate.release.notify_one();
        first.await.unwrap().unwrap();
        second.await.unwrap().unwrap();
        assert_eq!(pages.calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            hub.catalog()
                .await
                .unwrap()
                .iter()
                .find(|tool| tool.name == "test__echo")
                .unwrap()
                .description,
            "version 2"
        );
        Arc::try_unwrap(hub).ok().unwrap().close().await;
        server.await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn closing_with_an_inflight_notification_refresh_does_not_wait_for_its_reply() {
    let pages = Pages::new(vec![page(&["echo"], None)]);
    let (hub, server) = connect_http(pages.clone()).await;
    pages.gate.hold.store(true, Ordering::SeqCst);
    pages
        .peer
        .get()
        .unwrap()
        .notify_tool_list_changed()
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        pages.gate.entered.notified(),
    )
    .await
    .unwrap();
    // Another notification is queued while the first fetch is blocked.
    pages
        .peer
        .get()
        .unwrap()
        .notify_tool_list_changed()
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), hub.close())
        .await
        .unwrap();
    pages.gate.release.notify_one();
    assert_eq!(pages.calls.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn namespace_collisions_and_broken_verification_dependencies_roll_back_the_whole_change() {
    let pages = Pages::new(vec![page(&["b__echo", "write"], None)]);
    let state = pages.pages.clone();
    let (client, server) = serve(pages).await;
    let mut hub = McpTools::default();
    let policy = BTreeMap::from([
        ("b__echo".into(), ToolPolicy::ReadOnly { poll: false }),
        (
            "write".into(),
            ToolPolicy::Mutation {
                approval: true,
                verification: Verification::try_new(VerificationData {
                    tool: "a__b__echo".into(),
                    arguments: json!({}),
                    expected: BTreeMap::from([("/value".into(), json!(1))]),
                })
                .unwrap(),
            },
        ),
    ]);
    hub.attach("a", client, policy).await.unwrap();
    let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
    let guidance = hub.instructions().unwrap();
    let (client, rejected_server) = serve(Pages::new(vec![page(&["echo"], None)])).await;
    assert!(matches!(
        hub.attach("a__b", client, policies()).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
        before
    );
    assert_eq!(hub.instructions().unwrap(), guidance);
    rejected_server.await.unwrap();

    *state.lock().unwrap() = vec![Ok(page(&["write"], None))];
    assert!(matches!(hub.refresh("a").await, Err(Error::Invalid(_))));
    assert_eq!(
        serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
        before
    );
    // Removing the mutation as well yields a valid empty server generation.
    *state.lock().unwrap() = vec![Ok(page(&[], None))];
    hub.refresh("a").await.unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 3);
    hub.close().await;
    server.await.unwrap();
}

struct HostHandler(Arc<AtomicUsize>);
impl rmcp::ClientHandler for HostHandler {
    async fn on_tool_list_changed(&self, _: rmcp::service::NotificationContext<rmcp::RoleClient>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
#[tokio::test]
async fn attaching_a_custom_service_preserves_its_handler_and_supports_explicit_refresh() {
    let pages = Pages::new(vec![page(&["echo"], None)]);
    let state = pages.pages.clone();
    let peer = pages.peer.clone();
    let (a, b) = tokio::io::duplex(65536);
    let server = tokio::spawn(async move {
        pages.serve(a).await.unwrap().waiting().await.unwrap();
    });
    let notifications = Arc::new(AtomicUsize::new(0));
    let client = HostHandler(notifications.clone()).serve(b).await.unwrap();
    let mut hub = McpTools::default();
    hub.attach("test", client, policies()).await.unwrap();
    *state.lock().unwrap() = vec![Ok(page(&[], None))];
    peer.get()
        .unwrap()
        .notify_tool_list_changed()
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while notifications.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 4);
    hub.refresh("test").await.unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 3);
    hub.close().await;
    server.await.unwrap();
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(96)))]
    #[test]
    fn dynamic_generations_follow_an_independent_two_server_model(history in proptest::collection::vec(commands(), 1..64)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let mut hub = McpTools::default();
            let mut fixtures = Vec::new();
            let mut servers = Vec::new();
            let mut remembered = Vec::new();
            for server in 0..2 {
                let pages = Pages::new(vec![]);
                *pages.pages.lock().unwrap() = advertised(&Advertisement::Version(0));
                let (client, task) = serve(pages.clone()).await;
                hub.attach(&format!("s{server}"), client, policies()).await.unwrap();
                remembered.push((0, hub.catalog().await.unwrap().into_iter().find(|spec| spec.name == format!("s{server}__echo")).unwrap()));
                fixtures.push(pages);
                servers.push(task);
            }
            let mut desired = [Advertisement::Version(0), Advertisement::Version(0)];
            let mut committed = [Some(0u8), Some(0u8)];
            let mut executions = [0usize; 2];
            for (step, command) in history.iter().enumerate() {
                match command {
                    Command::Advertise(server, ad) => {
                        desired[*server] = ad.clone();
                        *fixtures[*server].pages.lock().unwrap() = advertised(ad);
                    }
                    Command::Refresh(server) => {
                        let result = hub.refresh(&format!("s{server}")).await;
                        match desired[*server] {
                            Advertisement::Version(version) => { result.unwrap(); committed[*server] = Some(version); }
                            Advertisement::Empty => { result.unwrap(); committed[*server] = None; }
                            Advertisement::Offline | Advertisement::Duplicate => assert!(matches!(result, Err(Error::Adapter(_))), "{step}: {command:?}: {result:?}"),
                            Advertisement::InvalidSchema => assert!(matches!(result, Err(Error::Invalid(_))), "{step}: {command:?}: {result:?}"),
                        }
                    }
                    Command::Remember(server) => {
                        if let Some(version) = committed[*server] {
                            let spec = hub.catalog().await.unwrap().into_iter().find(|spec| spec.name == format!("s{server}__echo")).unwrap();
                            remembered[*server] = (version, spec);
                        }
                    }
                    Command::Invoke(server) => {
                        let (version, spec) = &remembered[*server];
                        let call = ToolCall::try_call(&format!("step{step}"), &format!("s{server}__echo"), json!({"v":version})).unwrap();
                        let result = hub.execute_checked(spec, &call, tokio_util::sync::CancellationToken::new()).await;
                        if committed[*server] == Some(*version) { assert!(!result.unwrap().is_error); executions[*server] += 1; }
                        else { assert!(matches!(result, Err(Error::ToolDefinitionChanged)), "{step}: {command:?}: {result:?}"); }
                    }
                }
                let catalog = hub.catalog().await.unwrap();
                assert_eq!(catalog.len(), 3 + committed.iter().flatten().count(), "{step}: {command:?}");
                for server in 0..2 {
                    let spec = catalog.iter().find(|spec| spec.name == format!("s{server}__echo"));
                    assert_eq!(spec.map(|spec| spec.description.clone()), committed[server].map(|version| format!("version {version}")), "{step}: {command:?}");
                    assert_eq!(fixtures[server].executions.load(Ordering::SeqCst), executions[server], "{step}: {command:?}");
                }
            }
            hub.close().await;
            for server in servers { server.await.unwrap(); }
        });
    }
}
