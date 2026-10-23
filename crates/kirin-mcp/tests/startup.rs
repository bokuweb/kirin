use kirin_core::{Error, ToolCall, ToolCallData, ToolPolicy, Toolbox};
use kirin_mcp::{
    Connection, McpConfiguration, McpStartup, McpTools, ReconnectPolicy, ReloadableMcpTools,
};
use rmcp::{ErrorData, ServerHandler, model::*};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct Remote {
    broken: Arc<AtomicBool>,
    offline: Arc<AtomicBool>,
    hidden: Arc<AtomicBool>,
    held: Arc<AtomicBool>,
    attempts: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}
impl ServerHandler for Remote {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some("startup guidance".into());
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        if self.held.load(Ordering::SeqCst) {
            self.release.notified().await;
        }
        if self.broken.load(Ordering::SeqCst) {
            return Err(ErrorData::internal_error("offline", None));
        }
        Ok(ListToolsResult {
            tools: if self.hidden.load(Ordering::SeqCst) {
                vec![]
            } else {
                vec![Tool::new(
                    "read",
                    "read",
                    json!({"type":"object"}).as_object().unwrap().clone(),
                )]
            },
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        _: CallToolRequestParams,
        _: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        Ok(CallToolResult::structured(json!({"read":true})).into())
    }
}
struct Fixture {
    remote: Remote,
    url: String,
    task: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn start() -> Self {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        let remote = Remote::default();
        let server = remote.clone();
        let service: StreamableHttpService<Remote, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(server.clone()),
                Default::default(),
                StreamableHttpServerConfig::default(),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let offline = remote.offline.clone();
        let app =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    move |request: axum::extract::Request, next: axum::middleware::Next| {
                        let offline = offline.clone();
                        async move {
                            if offline.load(Ordering::SeqCst) {
                                axum::response::Response::builder()
                                    .status(503)
                                    .body(axum::body::Body::empty())
                                    .unwrap()
                            } else {
                                next.run(request).await
                            }
                        }
                    },
                ));
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { remote, url, task }
    }
    fn connection(&self, name: &str) -> Connection {
        Connection::Http {
            name: name.into(),
            url: self.url.clone(),
            bearer_env: None,
            tools: BTreeMap::from([("read".into(), ToolPolicy::ReadOnly { poll: false })]),
        }
    }
    fn config(&self, startup: McpStartup, enabled: bool, attempts: u32) -> McpConfiguration {
        McpConfiguration::try_with_startup(
            vec![self.connection("server")],
            BTreeMap::from([(
                "server".into(),
                ReconnectPolicy::try_new(enabled, 10, 20, attempts).unwrap(),
            )]),
            BTreeMap::from([("server".into(), startup)]),
        )
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn token() -> CancellationToken {
    CancellationToken::new()
}
async fn until(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
}
async fn visible(tools: &impl Toolbox) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if tools
                .catalog()
                .await
                .unwrap()
                .iter()
                .any(|t| t.name == "server__read")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    assert!(tools.instructions().unwrap().contains("startup guidance"));
}

#[tokio::test]
async fn required_failure_still_rejects_startup() {
    let f = Fixture::start().await;
    f.remote.broken.store(true, Ordering::SeqCst);
    assert!(
        McpTools::connect_configuration(f.config(McpStartup::Required, true, 2))
            .await
            .is_err()
    );
    assert_eq!(f.remote.attempts.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn optional_initial_failure_recovers_without_reloading() {
    let f = Fixture::start().await;
    f.remote.broken.store(true, Ordering::SeqCst);
    let tools = ReloadableMcpTools::connect(f.config(McpStartup::Optional, true, 10), token())
        .await
        .unwrap();
    assert!(tools.catalog().await.unwrap().is_empty());
    assert!(tools.instructions().unwrap().is_empty());
    f.remote.broken.store(false, Ordering::SeqCst);
    visible(&tools).await;
    assert_eq!(tools.revision().unwrap(), 0);
    tools.close().unwrap();
}
#[tokio::test]
async fn scoped_guidance_survives_optional_and_background_startup() {
    use kirin_mcp::{McpResourceProvider, McpResourceScope, ScopedMcpResources};
    for mode in [McpStartup::Optional, McpStartup::Background] {
        let f = Fixture::start().await;
        f.remote.broken.store(true, Ordering::SeqCst);
        if mode == McpStartup::Background {
            f.remote.held.store(true, Ordering::SeqCst);
        }
        let tools = Arc::new(
            ReloadableMcpTools::connect(f.config(mode, true, 10), token())
                .await
                .unwrap(),
        );
        let registry = ScopedMcpResources::try_new(1).unwrap();
        let scope = McpResourceScope::try_new(vec![]).unwrap();
        let view = registry.view(scope.clone()).unwrap();
        let _registration = registry.register(scope, "server", tools.clone()).unwrap();
        assert_eq!(
            view.instructions().unwrap(),
            "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: [\"server\"]."
        );
        assert!(matches!(
            tools.server_instructions("missing"),
            Err(Error::Invalid(_))
        ));
        f.remote.broken.store(false, Ordering::SeqCst);
        f.remote.held.store(false, Ordering::SeqCst);
        f.remote.release.notify_one();
        visible(tools.as_ref()).await;
        assert!(view.instructions().unwrap().contains("startup guidance"));
        registry.close().unwrap();
        assert!(view.instructions().unwrap().is_empty());
        tools.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn background_discovery_does_not_block_other_servers() {
    let slow = Fixture::start().await;
    let healthy = Fixture::start().await;
    slow.remote.held.store(true, Ordering::SeqCst);
    let config = McpConfiguration::try_with_startup(
        vec![slow.connection("server"), healthy.connection("healthy")],
        BTreeMap::new(),
        BTreeMap::from([("server".into(), McpStartup::Background)]),
    )
    .unwrap();
    let tools = tokio::time::timeout(
        Duration::from_secs(1),
        ReloadableMcpTools::connect(config, token()),
    )
    .await
    .unwrap()
    .unwrap();
    until(|| slow.remote.attempts.load(Ordering::SeqCst) == 1).await;
    let names: Vec<_> = tools
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.clone())
        .collect();
    assert!(names.contains(&"healthy__read".to_string()));
    assert!(!names.contains(&"server__read".to_string()));
    slow.remote.held.store(false, Ordering::SeqCst);
    slow.remote.release.notify_one();
    visible(&tools).await;
    tools.close().unwrap();
}
#[tokio::test]
async fn optional_retries_require_the_complete_initial_allowlist() {
    let f = Fixture::start().await;
    f.remote.hidden.store(true, Ordering::SeqCst);
    let tools = McpTools::connect_configuration(f.config(McpStartup::Optional, true, 10))
        .await
        .unwrap();
    until(|| f.remote.attempts.load(Ordering::SeqCst) >= 2).await;
    assert!(tools.catalog().await.unwrap().is_empty());
    assert!(tools.instructions().unwrap().is_empty());
    f.remote.hidden.store(false, Ordering::SeqCst);
    visible(&tools).await;
    tools.close().await;
}
#[tokio::test]
async fn optional_initial_retries_are_bounded_and_can_be_disabled() {
    for (enabled, expected) in [(true, 3), (false, 1)] {
        let f = Fixture::start().await;
        f.remote.broken.store(true, Ordering::SeqCst);
        let tools = McpTools::connect_configuration(f.config(McpStartup::Optional, enabled, 2))
            .await
            .unwrap();
        until(|| f.remote.attempts.load(Ordering::SeqCst) == expected).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(f.remote.attempts.load(Ordering::SeqCst), expected);
        assert!(tools.catalog().await.unwrap().is_empty());
        tools.close().await;
    }
}
#[tokio::test]
async fn differential_reload_retains_pending_startup_and_removal_stops_it() {
    let f = Fixture::start().await;
    f.remote.held.store(true, Ordering::SeqCst);
    let tools = ReloadableMcpTools::connect(f.config(McpStartup::Background, true, 2), token())
        .await
        .unwrap();
    until(|| f.remote.attempts.load(Ordering::SeqCst) == 1).await;
    assert_eq!(
        tools
            .reload_changed(f.config(McpStartup::Background, true, 2), token())
            .await
            .unwrap(),
        0
    );
    let empty = McpConfiguration::try_new(vec![], BTreeMap::new()).unwrap();
    assert_eq!(tools.reload_changed(empty, token()).await.unwrap(), 1);
    f.remote.held.store(false, Ordering::SeqCst);
    f.remote.release.notify_one();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(tools.catalog().await.unwrap().is_empty());
    assert_eq!(f.remote.attempts.load(Ordering::SeqCst), 1);
    tools.close().unwrap();
}
#[test]
fn startup_modes_and_namespaces_are_admitted_before_io() {
    assert!(serde_json::from_str::<McpStartup>("\"unknown\"").is_err());
    assert!(matches!(
        McpConfiguration::try_with_startup(
            vec![],
            BTreeMap::new(),
            BTreeMap::from([("missing".into(), McpStartup::Optional)])
        ),
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn optional_waits_for_its_first_discovery_and_close_interrupts_background_work() {
    let f = Fixture::start().await;
    f.remote.held.store(true, Ordering::SeqCst);
    let start = McpTools::connect_configuration(f.config(McpStartup::Optional, true, 2));
    tokio::pin!(start);
    tokio::select! {
        _ = &mut start => panic!("optional startup must await initial discovery"),
        _ = f.remote.entered.notified() => {}
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut start)
            .await
            .is_err()
    );
    f.remote.held.store(false, Ordering::SeqCst);
    f.remote.release.notify_one();
    let tools = start.await.unwrap();
    visible(&tools).await;
    tools.close().await;

    f.remote.held.store(true, Ordering::SeqCst);
    let tools = McpTools::connect_configuration(f.config(McpStartup::Background, true, 2))
        .await
        .unwrap();
    until(|| f.remote.attempts.load(Ordering::SeqCst) == 2).await;
    tokio::time::timeout(Duration::from_secs(1), tools.close())
        .await
        .unwrap();
    f.remote.held.store(false, Ordering::SeqCst);
    f.remote.release.notify_one();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(f.remote.attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cancelling_a_mixed_startup_stops_already_started_background_entries() {
    let slow = Fixture::start().await;
    let required = Fixture::start().await;
    slow.remote.held.store(true, Ordering::SeqCst);
    required.remote.held.store(true, Ordering::SeqCst);
    let config = McpConfiguration::try_with_startup(
        vec![slow.connection("slow"), required.connection("required")],
        BTreeMap::from([(
            "slow".into(),
            ReconnectPolicy::try_new(true, 10, 20, 2).unwrap(),
        )]),
        BTreeMap::from([("slow".into(), McpStartup::Background)]),
    )
    .unwrap();
    let cancel = token();
    let start = ReloadableMcpTools::connect(config, cancel.clone());
    tokio::pin!(start);
    tokio::select! {
        _ = &mut start => panic!("required discovery is blocked"),
        _ = async { until(|| slow.remote.attempts.load(Ordering::SeqCst) == 1 && required.remote.attempts.load(Ordering::SeqCst) == 1).await; } => {}
    }
    cancel.cancel();
    assert!(matches!(start.await, Err(Error::Cancelled)));
    slow.remote.broken.store(true, Ordering::SeqCst);
    slow.remote.release.notify_one();
    required.remote.release.notify_one();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(slow.remote.attempts.load(Ordering::SeqCst), 1);
    assert_eq!(required.remote.attempts.load(Ordering::SeqCst), 1);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Required,
    Optional,
    Background,
}
#[derive(Clone, Debug)]
enum Command {
    Available(bool),
    Apply { raw_mode: u8, full: bool },
    Remove,
    Observe,
}
#[derive(Debug, Default)]
struct Model {
    mode: Option<Mode>,
    available: bool,
    visible: bool,
    revision: u64,
    attempts: usize,
}
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Success,
    Failure,
}
impl Model {
    fn next(&mut self, command: &Command) -> Outcome {
        match *command {
            Command::Available(value) => self.available = value,
            Command::Apply { raw_mode, full } => {
                let mode = match raw_mode {
                    0 | 1 => Mode::Required,
                    2 => Mode::Optional,
                    _ => Mode::Background,
                };
                if full || self.mode != Some(mode) {
                    self.attempts += 1;
                    if mode == Mode::Required && !self.available {
                        return Outcome::Failure;
                    }
                    self.mode = Some(mode);
                    self.visible = self.available;
                    self.revision += 1;
                }
            }
            Command::Remove => {
                if self.mode.take().is_some() {
                    self.revision += 1;
                }
                self.visible = false;
            }
            Command::Observe => {}
        }
        Outcome::Success
    }
}
fn command() -> impl proptest::strategy::Strategy<Value = Command> {
    use proptest::prelude::*;
    prop_oneof![
        3 => any::<bool>().prop_map(Command::Available),
        6 => (0u8..4, any::<bool>()).prop_map(|(raw_mode, full)| Command::Apply { raw_mode, full }),
        2 => Just(Command::Remove),
        1 => Just(Command::Observe),
    ]
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config { cases: 64, ..Default::default() })]
    #[test]
    fn mixed_startup_modes_follow_an_independent_model(history in proptest::collection::vec(command(), 1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let f = Fixture::start().await;
            f.remote.broken.store(true, Ordering::SeqCst);
            use kirin_mcp::{McpResourceScope, ScopedMcpResources};
            let tools = Arc::new(ReloadableMcpTools::connect(McpConfiguration::try_new(vec![], BTreeMap::new()).unwrap(), token()).await.unwrap());
            let registry = ScopedMcpResources::try_new(1).unwrap();
            let scope = McpResourceScope::try_new(vec![]).unwrap();
            let view = registry.view(scope.clone()).unwrap();
            let _registration = registry.register(scope, "server", tools.clone()).unwrap();
            let mut model = Model::default();
            for (step, command) in history.iter().enumerate() {
                let expected = model.next(command);
                let result = match *command {
                    Command::Available(value) => { f.remote.broken.store(!value, Ordering::SeqCst); Ok(()) }
                    Command::Apply { raw_mode, full } => {
                        let mode = match raw_mode { 0 | 1 => McpStartup::Required, 2 => McpStartup::Optional, _ => McpStartup::Background };
                        let startup = if raw_mode == 0 { BTreeMap::new() } else { BTreeMap::from([("server".into(), mode)]) };
                        let config = McpConfiguration::try_with_startup(vec![f.connection("server")],
                            BTreeMap::from([("server".into(), ReconnectPolicy::try_new(false, 10, 20, 2).unwrap())]), startup).unwrap();
                        if full { tools.reload(config, token()).await.map(|_| ()) }
                        else { tools.reload_changed(config, token()).await.map(|_| ()) }
                    }
                    Command::Remove => tools.reload_changed(McpConfiguration::try_new(vec![], BTreeMap::new()).unwrap(), token()).await.map(|_| ()),
                    Command::Observe => Ok(()),
                };
                assert_eq!(result.is_ok(), expected == Outcome::Success, "step {step}: {command:?}, {model:?}: {result:?}");
                until(|| f.remote.attempts.load(Ordering::SeqCst) >= model.attempts).await;
                if model.visible { visible(tools.as_ref()).await; }
                let scoped_guidance = view.instructions();
                if model.mode.is_none() {
                    assert!(matches!(scoped_guidance, Err(Error::Invalid(_))), "step {step}: {command:?}, {model:?}");
                } else {
                    let text = scoped_guidance.unwrap();
                    let heading = "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: [\"server\"].";
                    let expected = if model.visible { format!("{heading}\n\n### MCP server: server\n\nstartup guidance") } else { heading.to_owned() };
                    assert_eq!(text, expected, "step {step}: {command:?}, {model:?}");
                }
                assert_eq!(tools.catalog().await.unwrap().len(), if model.visible { 4 } else { 0 }, "step {step}: {command:?}, {model:?}");
                assert_eq!(!tools.instructions().unwrap().is_empty(), model.visible, "step {step}: {command:?}, {model:?}");
                assert_eq!(tools.revision().unwrap(), model.revision, "step {step}: {command:?}, {model:?}");
                assert_eq!(tools.cache_epoch().unwrap(), model.revision);
                if model.visible {
                    let call = ToolCall::try_new(ToolCallData { id: "read".into(), name: "server__read".into(), arguments: json!({}) }).unwrap();
                    let result = tools.execute(&call, token()).await.unwrap();
                    assert_eq!(result.structured_content, Some(json!({"read":true})));
                }
                assert_eq!(f.remote.attempts.load(Ordering::SeqCst), model.attempts);
            }
            registry.close().unwrap();
            assert!(view.instructions().unwrap().is_empty());
            tools.close().unwrap();
        });
    }
}

#[tokio::test]
async fn optional_handshake_failure_recovers_and_noop_reload_keeps_its_retry_loop() {
    let f = Fixture::start().await;
    f.remote.offline.store(true, Ordering::SeqCst);
    let tools = ReloadableMcpTools::connect(f.config(McpStartup::Optional, true, 10), token())
        .await
        .unwrap();
    assert!(tools.catalog().await.unwrap().is_empty());
    assert_eq!(f.remote.attempts.load(Ordering::SeqCst), 0);
    assert_eq!(
        tools
            .reload_changed(f.config(McpStartup::Optional, true, 10), token())
            .await
            .unwrap(),
        0
    );
    f.remote.offline.store(false, Ordering::SeqCst);
    visible(&tools).await;
    tools.close().unwrap();
}
