use kirin_core::*;
use kirin_mcp::{Connection, McpConfiguration, ReconnectPolicy, ReloadableMcpTools};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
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
        info.instructions = Some(format!("Guidance {}", self.label));
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.discovery.wait().await;
        if self.broken.load(Ordering::SeqCst) {
            return Err(ErrorData::internal_error("discovery failed", None));
        }
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                "read",
                self.label,
                json!({"type":"object"}).as_object().unwrap().clone(),
            )],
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
    Replace([u8; 2], bool),
    Fail,
    Cancel,
    Invalid,
    Close,
    Observe,
}
fn histories() -> impl proptest::strategy::Strategy<Value = Vec<Command>> {
    use proptest::prelude::*;
    prop::collection::vec(
        prop_oneof![
            7 => (0u8..3, 0u8..3, any::<bool>()).prop_map(|(a,b,poll)| Command::Replace([a,b], poll)),
            2 => Just(Command::Fail),
            2 => Just(Command::Cancel),
            2 => Just(Command::Invalid),
            1 => Just(Command::Close),
            2 => Just(Command::Observe),
        ],
        1..32,
    )
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(96))]
    #[test]
    fn desired_connections_policy_and_close_follow_operation_histories(commands in histories()) {
        use proptest::prelude::*;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let a = Fixture::start("a").await;
            let b = Fixture::start("b").await;
            let bad = Fixture::start("bad").await;
            bad.remote.broken.store(true, Ordering::SeqCst);
            let servers = [&a, &b];
            let scopes = ["primary", "secondary"];
            let hub = ReloadableMcpTools::connect(configuration(vec![]), token()).await.unwrap();
            let mut current = [0u8; 2];
            let mut poll = false;
            let mut revision = 0;
            let mut closed = false;
            let mut list_calls = [0usize; 3];
            let mut executions = [0usize; 2];
            let mut previous: Vec<ToolSpec> = vec![];
            for (step, command) in commands.into_iter().enumerate() {
                match command {
                    Command::Replace(next, next_poll) => {
                        let connections = next.iter().zip(scopes).filter_map(|(&id, scope)| {
                            if id == 0 { return None; }
                            let mut connection = servers[usize::from(id - 1)].connection(scope);
                            if let Connection::Http { tools, .. } = &mut connection {
                                tools.insert("read".into(), ToolPolicy::ReadOnly { poll: next_poll });
                            }
                            Some(connection)
                        }).collect();
                        let actual = hub.reload(configuration(connections), token()).await;
                        if closed { prop_assert!(matches!(actual, Err(Error::Cancelled)), "step={}, command={:?}", step, command); }
                        else {
                            revision += 1;
                            prop_assert_eq!(actual.unwrap(), revision);
                            current = next;
                            poll = next_poll;
                            for id in next.into_iter().filter(|id| *id > 0) { list_calls[usize::from(id - 1)] += 1; }
                        }
                    }
                    Command::Fail => {
                        let actual = hub.reload(configuration(vec![a.connection("primary"), bad.connection("broken")]), token()).await;
                        if closed { prop_assert!(matches!(actual, Err(Error::Cancelled))); }
                        else {
                            prop_assert!(matches!(actual, Err(Error::Adapter(_))));
                            list_calls[0] += 1;
                            list_calls[2] += 1;
                        }
                    }
                    Command::Cancel => {
                        let cancel = token(); cancel.cancel();
                        prop_assert!(matches!(hub.reload(b.configuration(), cancel).await, Err(Error::Cancelled)));
                    }
                    Command::Invalid => {
                        prop_assert!(matches!(McpConfiguration::try_new(vec![a.connection("same"), b.connection("same")], BTreeMap::new()), Err(Error::Invalid(_))));
                    }
                    Command::Close => { hub.close().unwrap(); closed = true; }
                    Command::Observe => {}
                }
                prop_assert_eq!(hub.revision().unwrap(), revision, "step={}, command={:?}", step, command);
                prop_assert_eq!([a.remote.lists.load(Ordering::SeqCst), b.remote.lists.load(Ordering::SeqCst), bad.remote.lists.load(Ordering::SeqCst)], list_calls, "step={}, command={:?}", step, command);
                if closed {
                    prop_assert!(matches!(hub.cache_epoch(), Err(Error::Cancelled)));
                    prop_assert!(matches!(hub.catalog().await, Err(Error::Cancelled)));
                    prop_assert!(matches!(hub.instructions(), Err(Error::Cancelled)));
                    let call = ToolCall::try_call("call", "primary__read", json!({})).unwrap();
                    prop_assert!(matches!(hub.execute(&call, token()).await, Err(Error::Cancelled)));
                    for spec in &previous { prop_assert!(matches!(hub.check_definition(spec).await, Err(Error::Cancelled))); }
                } else {
                    prop_assert_eq!(hub.cache_epoch().unwrap(), revision);
                    let catalog = hub.catalog().await.unwrap();
                    let tools: Vec<_> = catalog.iter().filter(|tool| tool.name.ends_with("__read")).collect();
                    prop_assert_eq!(tools.len(), current.iter().filter(|id| **id > 0).count());
                    prop_assert_eq!(catalog.len(), tools.len() + if current == [0,0] {0} else {3});
                    let guidance = hub.instructions().unwrap();
                    prop_assert_eq!(guidance.is_empty(), current == [0,0]);
                    for (id, label) in [(1, "a"), (2, "b")] {
                        prop_assert_eq!(guidance.contains(&format!("Guidance {}", label)), current.contains(&id));
                    }
                    prop_assert!(!guidance.contains("Guidance bad"));
                    for spec in &previous {
                        let same = tools.contains(&spec);
                        let actual = hub.check_definition(spec).await;
                        prop_assert_eq!(actual.is_ok(), same, "step={}, command={:?}", step, command);
                        if !same { prop_assert!(matches!(actual, Err(Error::ToolDefinitionChanged))); }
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
                            let label = if server == 0 {"a"} else {"b"};
                            let spec = found.unwrap();
                            prop_assert_eq!(spec.description.as_str(), label);
                            prop_assert_eq!(&spec.policy, &ToolPolicy::ReadOnly { poll });
                            prop_assert!(guidance.contains(&format!("Guidance {}", label)), "guidance missing");
                            let result = hub.execute_checked(spec, &call, token()).await.unwrap();
                            prop_assert_eq!(result.content[0]["text"].as_str(), Some(label));
                            executions[server] += 1;
                        }
                    }
                    previous = tools.into_iter().cloned().collect();
                }
                prop_assert_eq!([a.remote.calls.load(Ordering::SeqCst), b.remote.calls.load(Ordering::SeqCst)], executions, "step={}, command={:?}", step, command);
            }
            hub.close().unwrap();
            Ok(())
        })?;
    }
}
