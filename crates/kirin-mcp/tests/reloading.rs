use kirin_core::*;
use kirin_mcp::{
    Connection, McpConfiguration, McpProtocol, McpRequestTimeout, ReconnectPolicy,
    ReloadableMcpTools,
};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Gate {
    hold: AtomicBool,
    entered: Notify,
    release: Notify,
}
impl Gate {
    async fn wait(&self) {
        if self.hold.load(Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
    }
}
#[derive(Clone)]
struct Remote {
    label: &'static str,
    broken: Arc<AtomicBool>,
    lists: Arc<AtomicUsize>,
    guidance_size: Arc<AtomicUsize>,
    hidden: Arc<AtomicBool>,
    peer: Arc<OnceLock<rmcp::Peer<RoleServer>>>,
    calls: Arc<AtomicUsize>,
    discovery: Arc<Gate>,
    execution: Arc<Gate>,
}
impl Remote {
    fn new(label: &'static str) -> Self {
        Self {
            label,
            broken: Arc::default(),
            lists: Arc::default(),
            guidance_size: Arc::default(),
            hidden: Arc::default(),
            peer: Arc::default(),
            calls: Arc::default(),
            discovery: Arc::default(),
            execution: Arc::default(),
        }
    }
}
impl ServerHandler for Remote {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        let size = self.guidance_size.load(Ordering::SeqCst);
        info.instructions = Some(if size == 0 {
            format!("Guidance {}", self.label)
        } else {
            "x".repeat(size)
        });
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        let _ = self.peer.set(context.peer.clone());
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.discovery.wait().await;
        if self.broken.load(Ordering::SeqCst) {
            return Err(ErrorData::internal_error("discovery failed", None));
        }
        Ok(ListToolsResult {
            tools: if self.hidden.load(Ordering::SeqCst) {
                vec![]
            } else {
                vec![Tool::new(
                    "read",
                    self.label,
                    json!({"type":"object"}).as_object().unwrap().clone(),
                )]
            },
            ..Default::default()
        })
    }
    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ReadResourceResponse, ErrorData> {
        self.execution.wait().await;
        Ok(ReadResourceResult::new(vec![ResourceContents::text(self.label, params.uri)]).into())
    }
    async fn call_tool(
        &self,
        _: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.execution.wait().await;
        Ok(CallToolResult::success(vec![ContentBlock::text(self.label)]).into())
    }
}
struct Fixture {
    remote: Remote,
    url: String,
    task: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn start(label: &'static str) -> Self {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        let remote = Remote::new(label);
        let server = remote.clone();
        let service: StreamableHttpService<Remote, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(server.clone()),
                Default::default(),
                StreamableHttpServerConfig::default(),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let app = axum::Router::new().nest_service("/mcp", service);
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
    fn configuration(&self) -> McpConfiguration {
        configuration(vec![self.connection("primary")])
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn configuration(connections: Vec<Connection>) -> McpConfiguration {
    McpConfiguration::try_new(connections, BTreeMap::new()).unwrap()
}
fn token() -> CancellationToken {
    CancellationToken::new()
}
async fn names(hub: &ReloadableMcpTools) -> Vec<String> {
    hub.catalog()
        .await
        .unwrap()
        .into_iter()
        .map(|tool| tool.name.clone())
        .collect()
}
async fn read(hub: &ReloadableMcpTools) -> ToolResult {
    hub.execute(
        &ToolCall::try_new(ToolCallData {
            id: "call".into(),
            name: "primary__read".into(),
            arguments: json!({}),
        })
        .unwrap(),
        token(),
    )
    .await
    .unwrap()
}
async fn entered(gate: &Gate) {
    tokio::time::timeout(Duration::from_secs(3), gate.entered.notified())
        .await
        .unwrap();
}

#[tokio::test]
async fn shutdown_joins_retired_requests_and_survives_a_dropped_waiter() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    a.remote.execution.hold.store(true, Ordering::SeqCst);
    let accepted = hub.clone();
    let call = tokio::spawn(async move { read(&accepted).await });
    entered(&a.remote.execution).await;
    hub.reload(b.configuration(), token()).await.unwrap();
    let mut shutdown = Box::pin(hub.shutdown());
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut shutdown)
            .await
            .is_err()
    );
    assert!(matches!(hub.catalog().await, Err(Error::Cancelled)));
    assert!(matches!(
        hub.reload(a.configuration(), token()).await,
        Err(Error::Cancelled)
    ));
    assert!(!call.is_finished());
    drop(shutdown);
    a.remote.execution.release.notify_one();
    assert_eq!(call.await.unwrap().content[0]["text"], "a");
    let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(hub.shutdown(), hub.shutdown())
    })
    .await
    .unwrap();
    first.unwrap();
    second.unwrap();
    hub.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_cancels_in_progress_preparation_and_never_publishes_it() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    b.remote.discovery.hold.store(true, Ordering::SeqCst);
    let changing = hub.clone();
    let configuration = b.configuration();
    let reload = tokio::spawn(async move { changing.reload(configuration, token()).await });
    entered(&b.remote.discovery).await;
    tokio::time::timeout(Duration::from_secs(5), hub.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(reload.await.unwrap(), Err(Error::Cancelled)));
    b.remote.discovery.release.notify_one();
    assert_eq!(hub.revision().unwrap(), 0);
    assert!(matches!(hub.catalog().await, Err(Error::Cancelled)));
    hub.shutdown().await.unwrap();
}

#[tokio::test]
async fn configuration_is_immutable_and_admitted_before_any_io() {
    let server = Fixture::start("a").await;
    assert!(
        McpConfiguration::try_new(
            vec![server.connection("same"), server.connection("same")],
            BTreeMap::new()
        )
        .is_err()
    );
    assert!(
        McpConfiguration::try_new(
            vec![server.connection("primary")],
            BTreeMap::from([("unknown".into(), ReconnectPolicy::default())])
        )
        .is_err()
    );
    assert!(
        McpConfiguration::try_new(
            (0..129)
                .map(|i| server.connection(&format!("s{i}")))
                .collect(),
            BTreeMap::new()
        )
        .is_err()
    );
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 0);
    let config = server.configuration();
    let cancel = token();
    cancel.cancel();
    assert!(matches!(
        ReloadableMcpTools::connect(config.clone(), cancel).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 0);
    let hub = ReloadableMcpTools::connect(config, token()).await.unwrap();
    assert_eq!(hub.revision().unwrap(), 0);
    hub.close().unwrap();
}

#[tokio::test]
async fn full_replacement_publishes_tools_and_guidance_together_and_rolls_back_failure() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let bad = Fixture::start("bad").await;
    bad.remote.broken.store(true, Ordering::SeqCst);
    let hub = ReloadableMcpTools::connect(a.configuration(), token())
        .await
        .unwrap();
    let before = hub.catalog().await.unwrap();
    let guidance = hub.instructions().unwrap();
    assert!(
        hub.reload(
            configuration(vec![b.connection("primary"), bad.connection("broken")]),
            token()
        )
        .await
        .is_err()
    );
    assert_eq!(hub.revision().unwrap(), 0);
    assert_eq!(hub.catalog().await.unwrap(), before);
    assert_eq!(hub.instructions().unwrap(), guidance);
    assert!(
        serde_json::to_string(&read(&hub).await)
            .unwrap()
            .contains("\"a\"")
    );
    assert_eq!(
        hub.reload(
            configuration(vec![b.connection("primary"), a.connection("secondary")]),
            token()
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(names(&hub).await.len(), 5);
    assert!(hub.instructions().unwrap().contains("Guidance b"));
    let previous = before
        .iter()
        .find(|tool| tool.name == "primary__read")
        .unwrap();
    assert!(matches!(
        hub.check_definition(previous).await,
        Err(Error::ToolDefinitionChanged)
    ));
    assert!(
        serde_json::to_string(&read(&hub).await)
            .unwrap()
            .contains("\"b\"")
    );
    assert_eq!(hub.reload(configuration(vec![]), token()).await.unwrap(), 2);
    assert!(names(&hub).await.is_empty());
    assert!(hub.instructions().unwrap().is_empty());
    hub.close().unwrap();
}

#[tokio::test]
async fn scoped_server_body_tracks_reload_without_exposing_other_servers() {
    use kirin_mcp::{McpResourceScope, ScopedMcpResources};
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    let registry = ScopedMcpResources::try_new(1).unwrap();
    let scope = McpResourceScope::try_new(vec![]).unwrap();
    let view = registry.view(scope.clone()).unwrap();
    let _registration = registry.register(scope, "primary", hub.clone()).unwrap();
    assert!(view.instructions().unwrap().contains("Guidance a"));
    hub.reload(
        configuration(vec![b.connection("primary"), a.connection("secondary")]),
        token(),
    )
    .await
    .unwrap();
    let guidance = view.instructions().unwrap();
    assert!(guidance.contains("Guidance b"));
    assert!(!guidance.contains("Guidance a"));
    assert!(!guidance.contains("secondary"));
    hub.reload(configuration(vec![]), token()).await.unwrap();
    assert!(matches!(view.instructions(), Err(Error::Invalid(_))));
    registry.close().unwrap();
    hub.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_preparation_preserves_current_generation_and_dropped_futures_cannot_publish() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    b.remote.discovery.hold.store(true, Ordering::SeqCst);
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    let cancel = token();
    let worker = {
        let hub = hub.clone();
        let config = b.configuration();
        let cancel = cancel.clone();
        tokio::spawn(async move { hub.reload(config, cancel).await })
    };
    entered(&b.remote.discovery).await;
    assert!(hub.instructions().unwrap().contains("Guidance a"));
    cancel.cancel();
    assert!(matches!(worker.await.unwrap(), Err(Error::Cancelled)));
    assert_eq!(hub.revision().unwrap(), 0);
    b.remote.discovery.release.notify_waiters();
    let worker = {
        let hub = hub.clone();
        let config = b.configuration();
        tokio::spawn(async move { hub.reload(config, token()).await })
    };
    entered(&b.remote.discovery).await;
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    b.remote.discovery.release.notify_waiters();
    assert_eq!(hub.revision().unwrap(), 0);
    assert!(hub.instructions().unwrap().contains("Guidance a"));
    hub.close().unwrap();
}

#[tokio::test]
async fn in_flight_calls_keep_their_selected_transport_across_replacement_and_close() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    a.remote.execution.hold.store(true, Ordering::SeqCst);
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    let expected = hub
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|tool| tool.name == "primary__read")
        .unwrap();
    let worker = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.execute_checked(
                &expected,
                &ToolCall::try_new(ToolCallData {
                    id: "call".into(),
                    name: expected.name.clone(),
                    arguments: json!({}),
                })
                .unwrap(),
                token(),
            )
            .await
        })
    };
    entered(&a.remote.execution).await;
    hub.reload(b.configuration(), token()).await.unwrap();
    assert!(
        serde_json::to_string(&read(&hub).await)
            .unwrap()
            .contains("\"b\"")
    );
    hub.close().unwrap();
    assert!(matches!(hub.catalog().await, Err(Error::Cancelled)));
    assert!(matches!(
        hub.reload(a.configuration(), token()).await,
        Err(Error::Cancelled)
    ));
    a.remote.execution.release.notify_waiters();
    assert!(
        serde_json::to_string(&worker.await.unwrap().unwrap())
            .unwrap()
            .contains("\"a\"")
    );
    assert_eq!(a.remote.calls.load(Ordering::SeqCst), 1);
    assert_eq!(b.remote.calls.load(Ordering::SeqCst), 1);
    hub.close().unwrap();
}

#[tokio::test]
async fn queued_reload_cancels_before_io_and_close_prevents_late_publication() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let c = Fixture::start("c").await;
    b.remote.discovery.hold.store(true, Ordering::SeqCst);
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    let preparing = {
        let hub = hub.clone();
        let config = b.configuration();
        tokio::spawn(async move { hub.reload(config, token()).await })
    };
    entered(&b.remote.discovery).await;
    let cancel = token();
    let queued = {
        let hub = hub.clone();
        let config = c.configuration();
        let cancel = cancel.clone();
        tokio::spawn(async move { hub.reload(config, cancel).await })
    };
    tokio::task::yield_now().await;
    cancel.cancel();
    assert!(matches!(queued.await.unwrap(), Err(Error::Cancelled)));
    assert_eq!(c.remote.lists.load(Ordering::SeqCst), 0);
    hub.close().unwrap();
    assert!(matches!(preparing.await.unwrap(), Err(Error::Cancelled)));
    b.remote.discovery.release.notify_waiters();
    assert_eq!(hub.revision().unwrap(), 0);
    assert!(matches!(hub.instructions(), Err(Error::Cancelled)));
}

#[tokio::test]
async fn resources_retain_their_connection_and_queued_reload_publishes_in_order() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let c = Fixture::start("c").await;
    a.remote.execution.hold.store(true, Ordering::SeqCst);
    b.remote.discovery.hold.store(true, Ordering::SeqCst);
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    let call = ToolCall::try_call(
        "resource",
        "read_mcp_resource",
        json!({"server":"primary","uri":"note://value"}),
    )
    .unwrap();
    let reading = {
        let hub = hub.clone();
        let call = call.clone();
        tokio::spawn(async move { hub.execute(&call, token()).await })
    };
    entered(&a.remote.execution).await;
    let first = {
        let hub = hub.clone();
        let configuration = b.configuration();
        tokio::spawn(async move { hub.reload(configuration, token()).await })
    };
    entered(&b.remote.discovery).await;
    let second = {
        let hub = hub.clone();
        let configuration = c.configuration();
        tokio::spawn(async move { hub.reload(configuration, token()).await })
    };
    tokio::task::yield_now().await;
    assert_eq!(c.remote.lists.load(Ordering::SeqCst), 0);
    assert_eq!(hub.revision().unwrap(), 0);
    b.remote.discovery.release.notify_waiters();
    assert_eq!(first.await.unwrap().unwrap(), 1);
    assert_eq!(second.await.unwrap().unwrap(), 2);
    assert!(hub.instructions().unwrap().contains("Guidance c"));
    let replacement = hub.execute(&call, token()).await.unwrap();
    assert_eq!(replacement.data()["contents"][0]["text"], "c");
    a.remote.execution.release.notify_waiters();
    let original = reading.await.unwrap().unwrap();
    assert_eq!(original.data()["contents"][0]["text"], "a");
    hub.close().unwrap();
}

// Pure desired-connection model, deliberately independent of catalog generation,
// endpoint identities, transport slots and the adapter's publication mechanics.
#[derive(Debug, Clone)]
enum Command {
    Replace([u8; 2], bool, [u64; 2]),
    Fail,
    Cancel,
    Invalid,
    Close,
    Shutdown,
    Observe,
}
fn histories() -> impl proptest::strategy::Strategy<Value = Vec<Command>> {
    use proptest::prelude::*;
    prop::collection::vec(
        prop_oneof![
            7 => (0u8..3, 0u8..3, any::<bool>(), any::<bool>(), any::<bool>()).prop_map(|(a,b,poll,x,y)| Command::Replace([a,b], poll, [if x {8_000} else {60_000}, if y {8_000} else {60_000}])),
            2 => Just(Command::Fail),
            2 => Just(Command::Cancel),
            2 => Just(Command::Invalid),
            1 => Just(Command::Close),
            1 => Just(Command::Shutdown),
            2 => Just(Command::Observe),
        ],
        1..32,
    )
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(96))]
    #[test]
    fn desired_connections_policy_and_close_follow_operation_histories(commands in histories()) {
        run_histories(commands, false)?;
    }
    #[test]
    fn differential_connections_follow_operation_histories(commands in histories()) {
        run_histories(commands, true)?;
    }
}
fn run_histories(
    commands: Vec<Command>,
    differential: bool,
) -> proptest::test_runner::TestCaseResult {
    use proptest::prelude::*;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let a = Fixture::start("a").await;
        let b = Fixture::start("b").await;
        let bad = Fixture::start("bad").await;
        bad.remote.broken.store(true, Ordering::SeqCst);
        let servers = [&a, &b];
        let scopes = ["primary", "secondary"];
        let hub = ReloadableMcpTools::connect(configuration(vec![]), token())
            .await
            .unwrap();
        let mut current = [0u8; 2];
        let mut poll = false;
        let mut timeouts = [60_000; 2];
        let mut revision = 0;
        let mut closed = false;
        let mut list_calls = [0usize; 3];
        let mut executions = [0usize; 2];
        let mut previous: Vec<ToolSpec> = vec![];
        for (step, command) in commands.into_iter().enumerate() {
            match command {
                Command::Replace(next, next_poll, next_timeouts) => {
                    let connections = next
                        .iter()
                        .zip(scopes)
                        .filter_map(|(&id, scope)| {
                            if id == 0 {
                                return None;
                            }
                            let mut connection = servers[usize::from(id - 1)].connection(scope);
                            if let Connection::Http { tools, .. } = &mut connection {
                                tools.insert(
                                    "read".into(),
                                    ToolPolicy::ReadOnly { poll: next_poll },
                                );
                            }
                            Some(connection)
                        })
                        .collect();
                    let overrides = next
                        .iter()
                        .zip(scopes)
                        .zip(next_timeouts)
                        .filter(|((id, _), _)| **id != 0)
                        .map(|((_, scope), millis)| {
                            (scope.into(), McpRequestTimeout::try_new(millis).unwrap())
                        })
                        .collect();
                    let config = McpConfiguration::try_with_timeouts(
                        connections,
                        BTreeMap::new(),
                        BTreeMap::new(),
                        overrides,
                    )
                    .unwrap();
                    let actual = if differential {
                        hub.reload_changed(config, token()).await
                    } else {
                        hub.reload(config, token()).await
                    };
                    if closed {
                        prop_assert!(
                            matches!(actual, Err(Error::Cancelled)),
                            "step={}, command={:?}",
                            step,
                            command
                        );
                    } else {
                        let changed = current != next
                            || (next != [0, 0] && poll != next_poll)
                            || (0..2).any(|i| next[i] != 0 && timeouts[i] != next_timeouts[i]);
                        if !differential || changed {
                            revision += 1;
                        }
                        prop_assert_eq!(actual.unwrap(), revision);
                        for (index, id) in next.into_iter().enumerate().filter(|(_, id)| *id > 0) {
                            if !differential
                                || current[index] != id
                                || poll != next_poll
                                || timeouts[index] != next_timeouts[index]
                            {
                                list_calls[usize::from(id - 1)] += 1;
                            }
                        }
                        current = next;
                        poll = next_poll;
                        timeouts = next_timeouts;
                    }
                }
                Command::Fail => {
                    let config =
                        configuration(vec![a.connection("primary"), bad.connection("broken")]);
                    let actual = if differential {
                        hub.reload_changed(config, token()).await
                    } else {
                        hub.reload(config, token()).await
                    };
                    if closed {
                        prop_assert!(matches!(actual, Err(Error::Cancelled)));
                    } else {
                        prop_assert!(matches!(actual, Err(Error::Adapter(_))));
                        if !differential || current[0] != 1 || poll || timeouts[0] != 60_000 {
                            list_calls[0] += 1;
                        }
                        list_calls[2] += 1;
                    }
                }
                Command::Cancel => {
                    let cancel = token();
                    cancel.cancel();
                    let actual = if differential {
                        hub.reload_changed(b.configuration(), cancel).await
                    } else {
                        hub.reload(b.configuration(), cancel).await
                    };
                    prop_assert!(matches!(actual, Err(Error::Cancelled)));
                }
                Command::Invalid => {
                    prop_assert!(matches!(
                        McpConfiguration::try_new(
                            vec![a.connection("same"), b.connection("same")],
                            BTreeMap::new()
                        ),
                        Err(Error::Invalid(_))
                    ));
                }
                Command::Close => {
                    hub.close().unwrap();
                    closed = true;
                }
                Command::Shutdown => {
                    let result = tokio::time::timeout(Duration::from_secs(5), hub.shutdown()).await;
                    prop_assert!(
                        matches!(result, Ok(Ok(()))),
                        "step={}, command={:?}, result={:?}",
                        step,
                        command,
                        result
                    );
                    closed = true;
                }
                Command::Observe => {}
            }
            prop_assert_eq!(
                hub.revision().unwrap(),
                revision,
                "step={}, command={:?}",
                step,
                command
            );
            prop_assert_eq!(
                [
                    a.remote.lists.load(Ordering::SeqCst),
                    b.remote.lists.load(Ordering::SeqCst),
                    bad.remote.lists.load(Ordering::SeqCst)
                ],
                list_calls,
                "step={}, command={:?}",
                step,
                command
            );
            if closed {
                prop_assert!(matches!(hub.cache_epoch(), Err(Error::Cancelled)));
                prop_assert!(matches!(hub.catalog().await, Err(Error::Cancelled)));
                prop_assert!(matches!(hub.instructions(), Err(Error::Cancelled)));
                let call = ToolCall::try_call("call", "primary__read", json!({})).unwrap();
                prop_assert!(matches!(
                    hub.execute(&call, token()).await,
                    Err(Error::Cancelled)
                ));
                for spec in &previous {
                    prop_assert!(matches!(
                        hub.check_definition(spec).await,
                        Err(Error::Cancelled)
                    ));
                }
            } else {
                prop_assert_eq!(hub.cache_epoch().unwrap(), revision);
                let catalog = hub.catalog().await.unwrap();
                let tools: Vec<_> = catalog
                    .iter()
                    .filter(|tool| tool.name.ends_with("__read"))
                    .collect();
                prop_assert_eq!(tools.len(), current.iter().filter(|id| **id > 0).count());
                prop_assert_eq!(
                    catalog.len(),
                    tools.len() + if current == [0, 0] { 0 } else { 3 }
                );
                let guidance = hub.instructions().unwrap();
                prop_assert_eq!(guidance.is_empty(), current == [0, 0]);
                for (id, label) in [(1, "a"), (2, "b")] {
                    prop_assert_eq!(
                        guidance.contains(&format!("Guidance {}", label)),
                        current.contains(&id)
                    );
                }
                prop_assert!(!guidance.contains("Guidance bad"));
                for spec in &previous {
                    let same = tools.contains(&spec);
                    let actual = hub.check_definition(spec).await;
                    prop_assert_eq!(actual.is_ok(), same, "step={}, command={:?}", step, command);
                    if !same {
                        prop_assert!(matches!(actual, Err(Error::ToolDefinitionChanged)));
                    }
                }
                for (index, scope) in scopes.into_iter().enumerate() {
                    let name = format!("{scope}__read");
                    let found = tools.iter().find(|spec| spec.name == name);
                    let call = ToolCall::try_call("call", &name, json!({})).unwrap();
                    if current[index] == 0 {
                        prop_assert!(found.is_none());
                        prop_assert!(hub.execute(&call, token()).await.is_err());
                    } else {
                        let server = usize::from(current[index] - 1);
                        let label = if server == 0 { "a" } else { "b" };
                        let spec = found.unwrap();
                        prop_assert_eq!(spec.description.as_str(), label);
                        prop_assert_eq!(&spec.policy, &ToolPolicy::ReadOnly { poll });
                        prop_assert!(
                            guidance.contains(&format!("Guidance {}", label)),
                            "guidance missing"
                        );
                        let result = hub.execute_checked(spec, &call, token()).await.unwrap();
                        prop_assert_eq!(result.content[0]["text"].as_str(), Some(label));
                        executions[server] += 1;
                    }
                }
                previous = tools.into_iter().cloned().collect();
            }
            prop_assert_eq!(
                [
                    a.remote.calls.load(Ordering::SeqCst),
                    b.remote.calls.load(Ordering::SeqCst)
                ],
                executions,
                "step={}, command={:?}",
                step,
                command
            );
        }
        tokio::time::timeout(Duration::from_secs(5), hub.shutdown())
            .await
            .unwrap()
            .unwrap();
        Ok(())
    })?;
    Ok(())
}

#[tokio::test]
async fn differential_noop_reorder_failure_and_inflight_removal() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let bad = Fixture::start("bad").await;
    bad.remote.broken.store(true, Ordering::SeqCst);
    let hub = Arc::new(
        ReloadableMcpTools::connect(
            configuration(vec![a.connection("primary"), b.connection("secondary")]),
            token(),
        )
        .await
        .unwrap(),
    );
    assert_eq!(
        hub.reload_changed(
            configuration(vec![b.connection("secondary"), a.connection("primary")]),
            token()
        )
        .await
        .unwrap(),
        0
    );
    assert!(
        hub.reload_changed(
            configuration(vec![a.connection("primary"), bad.connection("broken")]),
            token()
        )
        .await
        .is_err()
    );
    assert_eq!(hub.revision().unwrap(), 0);
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
    assert_eq!(b.remote.lists.load(Ordering::SeqCst), 1);
    a.remote.execution.hold.store(true, Ordering::SeqCst);
    let call = {
        let hub = hub.clone();
        tokio::spawn(async move { read(&hub).await })
    };
    entered(&a.remote.execution).await;
    assert_eq!(
        hub.reload_changed(configuration(vec![b.connection("secondary")]), token())
            .await
            .unwrap(),
        1
    );
    assert!(!names(&hub).await.contains(&"primary__read".to_owned()));
    a.remote.execution.release.notify_one();
    assert_eq!(call.await.unwrap().content[0]["text"], "a");
    assert_eq!(b.remote.lists.load(Ordering::SeqCst), 1);
    let result = hub
        .execute(
            &ToolCall::try_call("call", "secondary__read", json!({})).unwrap(),
            token(),
        )
        .await
        .unwrap();
    assert_eq!(result.content[0]["text"], "b");
    hub.close().unwrap();
}

#[tokio::test]
async fn differential_preparation_cancellation_and_drop_preserve_retained_connections() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    b.remote.discovery.hold.store(true, Ordering::SeqCst);
    let hub = Arc::new(
        ReloadableMcpTools::connect(a.configuration(), token())
            .await
            .unwrap(),
    );
    for abort in [false, true] {
        let cancel = token();
        let worker = {
            let hub = hub.clone();
            let cancel = cancel.clone();
            let config = configuration(vec![a.connection("primary"), b.connection("secondary")]);
            tokio::spawn(async move { hub.reload_changed(config, cancel).await })
        };
        entered(&b.remote.discovery).await;
        assert_eq!(read(&hub).await.content[0]["text"], "a");
        if abort {
            worker.abort();
            assert!(worker.await.unwrap_err().is_cancelled());
        } else {
            cancel.cancel();
            assert!(matches!(worker.await.unwrap(), Err(Error::Cancelled)));
        }
        b.remote.discovery.release.notify_waiters();
        assert_eq!(hub.revision().unwrap(), 0);
        assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
        assert_eq!(names(&hub).await.len(), 4);
    }
    b.remote.discovery.hold.store(false, Ordering::SeqCst);
    assert_eq!(
        hub.reload_changed(
            configuration(vec![a.connection("primary"), b.connection("secondary")]),
            token()
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
    let resource = ToolCall::try_call(
        "r",
        "read_mcp_resource",
        json!({"server":"secondary","uri":"note://value"}),
    )
    .unwrap();
    assert_eq!(
        hub.execute(&resource, token()).await.unwrap().data()["contents"][0]["text"],
        "b"
    );
    hub.close().unwrap();
}

#[tokio::test]
async fn ambiguous_public_names_are_rejected_before_any_transport_io() {
    let a = Fixture::start("a").await;
    let mut first = a.connection("x");
    if let Connection::Http { tools, .. } = &mut first {
        *tools = BTreeMap::from([("b__read".into(), ToolPolicy::ReadOnly { poll: false })]);
    }
    assert!(matches!(
        McpConfiguration::try_new(vec![first, a.connection("x__b")], BTreeMap::new()),
        Err(Error::Invalid(_))
    ));
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn differential_candidates_preserve_aggregate_instruction_limits() {
    let mut servers = Vec::new();
    for label in ["a", "b", "c", "d", "e", "f", "g"] {
        let server = Fixture::start(label).await;
        server.remote.guidance_size.store(30_000, Ordering::SeqCst);
        servers.push(server);
    }
    let hub = ReloadableMcpTools::connect(configuration(vec![servers[0].connection("a")]), token())
        .await
        .unwrap();
    let before = hub.instructions().unwrap();
    let config = configuration(
        servers
            .iter()
            .map(|server| server.connection(server.remote.label))
            .collect(),
    );
    assert!(matches!(
        hub.reload_changed(config, token()).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(hub.revision().unwrap(), 0);
    assert_eq!(hub.instructions().unwrap(), before);
    assert_eq!(hub.catalog().await.unwrap().len(), 4);
    for server in &servers {
        assert_eq!(server.remote.lists.load(Ordering::SeqCst), 1);
    }
    hub.close().unwrap();
}

#[tokio::test]
async fn differential_updates_preserve_cross_server_verification_dependencies() {
    // Only the primary emits session-scoped list-change notifications in this history.
    let configuration = |connections: Vec<Connection>| {
        let protocols = connections
            .iter()
            .filter_map(|connection| {
                let (Connection::Http { name, .. } | Connection::Stdio { name, .. }) = connection;
                if name == "primary" {
                    Some((name.clone(), McpProtocol::Legacy))
                } else {
                    None
                }
            })
            .collect();
        configuration(connections)
            .try_with_protocols(protocols)
            .unwrap()
    };
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let mut mutation = b.connection("secondary");
    if let Connection::Http { tools, .. } = &mut mutation {
        tools.insert(
            "read".into(),
            ToolPolicy::Mutation {
                approval: true,
                verification: Verification::try_new(VerificationData {
                    tool: "primary__read".into(),
                    arguments: json!({}),
                    expected: BTreeMap::from([("/value".into(), json!(1))]),
                })
                .unwrap(),
            },
        );
    }
    let config = configuration(vec![a.connection("primary"), mutation.clone()]);
    let hub = ReloadableMcpTools::connect(config, token()).await.unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 5);
    assert_eq!(
        hub.reload_changed(
            configuration(vec![mutation.clone(), a.connection("primary")]),
            token()
        )
        .await
        .unwrap(),
        0
    );
    let before = hub.catalog().await.unwrap();
    a.remote.hidden.store(true, Ordering::SeqCst);
    // A second discovery starts only after the first candidate has been processed.
    // This is a wire-level barrier, independent of timing or the composed view.
    for expected in [2, 3] {
        a.remote
            .peer
            .get()
            .unwrap()
            .notify_tool_list_changed()
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while a.remote.lists.load(Ordering::SeqCst) < expected {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    assert_eq!(hub.catalog().await.unwrap(), before);
    assert!(matches!(
        hub.reload_changed(configuration(vec![mutation]), token())
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(hub.revision().unwrap(), 0);
    assert_eq!(hub.catalog().await.unwrap().len(), 5);
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 3);
    assert_eq!(b.remote.lists.load(Ordering::SeqCst), 1);
    assert_eq!(
        hub.reload_changed(configuration(vec![a.connection("primary")]), token())
            .await
            .unwrap(),
        1
    );
    assert_eq!(hub.catalog().await.unwrap().len(), 3);
    hub.close().unwrap();
}
