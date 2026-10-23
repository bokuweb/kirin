use kirin_core::{Error, ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpRequestTimeout, McpTools, ReloadableMcpTools};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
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
    entered: Arc<Notify>,
    cancelled: Arc<Notify>,
    release: Arc<Notify>,
    hold: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
    lists: Arc<AtomicUsize>,
    paged: Arc<AtomicBool>,
}
impl Remote {
    async fn page_delay(&self, cancel: CancellationToken) -> Result<(), ErrorData> {
        self.entered.notify_one();
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(60)) => Ok(()),
            _ = cancel.cancelled() => {
                self.cancelled.notify_one();
                Err(ErrorData::internal_error("cancelled", None))
            }
        }
    }
    async fn wait(&self, context: RequestContext<RoleServer>) -> Result<(), ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.hold.load(Ordering::SeqCst) {
            self.entered.notify_one();
            tokio::select! {
                _ = context.ct.cancelled() => {
                    self.cancelled.notify_one();
                    return Err(ErrorData::internal_error("cancelled", None));
                }
                _ = self.release.notified() => {}
            }
        }
        Ok(())
    }
}
impl ServerHandler for Remote {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                "wait",
                "wait",
                json!({"type":"object"}).as_object().unwrap().clone(),
            )],
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        _: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.wait(context).await?;
        Ok(CallToolResult::success(vec![ContentBlock::text("done")]).into())
    }
    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let ct = context.ct.clone();
        self.wait(context).await?;
        let mut result = ListResourcesResult::default();
        if self.paged.load(Ordering::SeqCst) {
            self.page_delay(ct).await?;
            if params.and_then(|p| p.cursor).is_none() {
                result.next_cursor = Some("next".into());
            }
        }
        Ok(result)
    }
    async fn list_resource_templates(
        &self,
        params: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        let ct = context.ct.clone();
        self.wait(context).await?;
        let mut result = ListResourceTemplatesResult::default();
        if self.paged.load(Ordering::SeqCst) {
            self.page_delay(ct).await?;
            if params.and_then(|p| p.cursor).is_none() {
                result.next_cursor = Some("next".into());
            }
        }
        Ok(result)
    }
    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.wait(context).await?;
        Ok(ReadResourceResult::new(vec![ResourceContents::text("done", params.uri)]).into())
    }
}

#[tokio::test]
async fn cancelling_a_tool_request_notifies_the_server() {
    let remote = Remote::default();
    remote.hold.store(true, Ordering::SeqCst);
    let (client, server) = tokio::io::duplex(65536);
    let serving = tokio::spawn(remote.clone().serve(server));
    let service = ().serve(client).await.unwrap();
    let server = serving.await.unwrap().unwrap();
    let mut hub = McpTools::default();
    hub.attach(
        "alpha",
        service,
        BTreeMap::from([("wait".into(), ToolPolicy::ReadOnly { poll: false })]),
    )
    .await
    .unwrap();
    let cancel = CancellationToken::new();
    let call = ToolCall::try_call("call", "alpha__wait", json!({})).unwrap();
    let operation = hub.execute(&call, cancel.clone());
    let cancellation = async {
        remote.entered.notified().await;
        cancel.cancel();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(operation, cancellation)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    tokio::time::timeout(Duration::from_secs(1), remote.cancelled.notified())
        .await
        .expect("server must receive cancellation");
    hub.close().await;
    server.cancel().await.unwrap();
}

#[test]
fn request_timeouts_admit_only_bounded_positive_integer_milliseconds() {
    for milliseconds in [1, 60_000, 2_147_483_647] {
        let timeout = McpRequestTimeout::try_new(milliseconds).unwrap();
        assert_eq!(timeout.duration(), Duration::from_millis(milliseconds));
        assert_eq!(serde_json::to_value(timeout).unwrap(), json!(milliseconds));
        assert_eq!(
            serde_json::from_value::<McpRequestTimeout>(json!(milliseconds)).unwrap(),
            timeout
        );
    }
    assert_eq!(
        McpRequestTimeout::default().duration(),
        Duration::from_secs(60)
    );
    for value in [
        json!(0),
        json!(-1),
        json!(2_147_483_648_u64),
        json!(u64::MAX),
        json!(1.5),
        json!("1000"),
        json!(null),
        json!({}),
    ] {
        assert!(
            serde_json::from_value::<McpRequestTimeout>(value.clone()).is_err(),
            "{value}"
        );
    }
    for milliseconds in [0, 2_147_483_648, u64::MAX] {
        assert!(matches!(
            McpRequestTimeout::try_new(milliseconds),
            Err(Error::Invalid(_))
        ));
    }
    let connection = Connection::Http {
        name: "alpha".into(),
        url: "http://127.0.0.1:1/mcp".into(),
        bearer_env: None,
        tools: BTreeMap::new(),
    };
    for name in ["", "unknown", "Alpha"] {
        assert!(matches!(
            McpConfiguration::try_with_timeouts(
                vec![connection.clone()],
                BTreeMap::new(),
                BTreeMap::new(),
                BTreeMap::from([(name.into(), McpRequestTimeout::default())])
            ),
            Err(Error::Invalid(_))
        ));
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
        let copy = remote.clone();
        let service: StreamableHttpService<Remote, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(copy.clone()),
                Default::default(),
                StreamableHttpServerConfig::default(),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let app = axum::Router::new().nest_service("/mcp", service);
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { remote, url, task }
    }
    fn configuration(&self, entries: &[(&str, u64)]) -> McpConfiguration {
        McpConfiguration::try_with_timeouts(
            entries
                .iter()
                .map(|(name, _)| Connection::Http {
                    name: (*name).into(),
                    url: self.url.clone(),
                    bearer_env: None,
                    tools: BTreeMap::from([("wait".into(), ToolPolicy::ReadOnly { poll: false })]),
                })
                .collect(),
            BTreeMap::new(),
            BTreeMap::new(),
            entries
                .iter()
                .map(|(name, ms)| ((*name).into(), McpRequestTimeout::try_new(*ms).unwrap()))
                .collect(),
        )
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn call(tool: &str, server: &str) -> ToolCall {
    let name = if tool == "wait" {
        format!("{server}__wait")
    } else {
        tool.into()
    };
    ToolCall::try_call(
        "call",
        &name,
        if tool == "wait" {
            json!({})
        } else if tool == "read_mcp_resource" {
            json!({"server":server,"uri":"note://value"})
        } else {
            json!({"server":server})
        },
    )
    .unwrap()
}

async fn notified(notify: &Notify) {
    tokio::time::timeout(Duration::from_secs(3), notify.notified())
        .await
        .unwrap();
}

#[tokio::test]
async fn tool_and_all_resource_deadlines_cancel_without_replaying_or_poisoning_the_connection() {
    let fixture = Fixture::start().await;
    let hub = McpTools::connect_configuration(fixture.configuration(&[("alpha", 100)]))
        .await
        .unwrap();
    for tool in [
        "wait",
        "list_mcp_resources",
        "list_mcp_resource_templates",
        "read_mcp_resource",
    ] {
        fixture.remote.hold.store(true, Ordering::SeqCst);
        let call = call(tool, "alpha");
        let before = fixture.remote.calls.load(Ordering::SeqCst);
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            hub.execute(&call, CancellationToken::new()),
        )
        .await
        .expect("configured deadline must beat outer bound");
        assert!(
            matches!(result, Err(Error::Transient)),
            "{tool}: {result:?}"
        );
        notified(&fixture.remote.cancelled).await;
        assert_eq!(
            fixture.remote.calls.load(Ordering::SeqCst),
            before + 1,
            "timed out request must not replay"
        );
        fixture.remote.hold.store(false, Ordering::SeqCst);
        assert!(
            hub.execute(&call, CancellationToken::new()).await.is_ok(),
            "{tool}"
        );
        assert_eq!(fixture.remote.calls.load(Ordering::SeqCst), before + 2);
        assert_eq!(
            fixture.remote.lists.load(Ordering::SeqCst),
            1,
            "request timeout must not reconnect"
        );
    }
    hub.close().await;
}

#[tokio::test]
async fn per_server_deadlines_are_isolated_and_accepted_calls_keep_their_original_deadline() {
    let fixture = Fixture::start().await;
    let hub = Arc::new(
        ReloadableMcpTools::connect(
            fixture.configuration(&[("alpha", 5000), ("beta", 5000)]),
            CancellationToken::new(),
        )
        .await
        .unwrap(),
    );
    fixture.remote.hold.store(true, Ordering::SeqCst);
    let old = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.execute(&call("wait", "alpha"), CancellationToken::new())
                .await
        })
    };
    notified(&fixture.remote.entered).await;
    assert_eq!(
        hub.reload_changed(
            fixture.configuration(&[("alpha", 100), ("beta", 5000)]),
            CancellationToken::new()
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        fixture.remote.lists.load(Ordering::SeqCst),
        3,
        "only changed namespace reconnects"
    );
    assert_eq!(
        hub.reload_changed(
            fixture.configuration(&[("beta", 5000), ("alpha", 100)]),
            CancellationToken::new()
        )
        .await
        .unwrap(),
        1
    );
    let beta = {
        let hub = hub.clone();
        tokio::spawn(async move {
            hub.execute(&call("read_mcp_resource", "beta"), CancellationToken::new())
                .await
        })
    };
    notified(&fixture.remote.entered).await;
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        hub.execute(&call("wait", "alpha"), CancellationToken::new()),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Transient)));
    notified(&fixture.remote.cancelled).await;
    assert!(!old.is_finished(), "accepted call keeps old deadline");
    assert!(!beta.is_finished(), "another server keeps its own deadline");
    fixture.remote.release.notify_waiters();
    assert!(old.await.unwrap().is_ok());
    assert!(beta.await.unwrap().is_ok());
    assert_eq!(fixture.remote.calls.load(Ordering::SeqCst), 3);
    hub.close().unwrap();
}

#[tokio::test(start_paused = true)]
async fn request_deadlines_expire_at_the_bound_and_cover_the_entire_pagination() {
    for tool in ["wait", "list_mcp_resources", "list_mcp_resource_templates"] {
        let remote = Remote::default();
        remote.hold.store(tool == "wait", Ordering::SeqCst);
        remote.paged.store(tool != "wait", Ordering::SeqCst);
        let (client, server) = tokio::io::duplex(65536);
        let serving = tokio::spawn(remote.clone().serve(server));
        let service = ().serve(client).await.unwrap();
        let server = serving.await.unwrap().unwrap();
        let mut hub = McpTools::default();
        hub.attach_with_timeout(
            "alpha",
            service,
            BTreeMap::from([("wait".into(), ToolPolicy::ReadOnly { poll: false })]),
            McpRequestTimeout::try_new(100).unwrap(),
        )
        .await
        .unwrap();
        let hub = Arc::new(hub);
        let operation = {
            let hub = hub.clone();
            tokio::spawn(async move {
                hub.execute(&call(tool, "alpha"), CancellationToken::new())
                    .await
            })
        };
        remote.entered.notified().await;
        if tool != "wait" {
            tokio::time::advance(Duration::from_millis(60)).await;
            remote.entered.notified().await; // second page, same operation deadline
            assert_eq!(remote.calls.load(Ordering::SeqCst), 2);
        }
        tokio::time::advance(Duration::from_millis(if tool == "wait" { 99 } else { 39 })).await;
        tokio::task::yield_now().await;
        assert!(
            !operation.is_finished(),
            "{tool}: must remain pending before deadline"
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        assert!(
            matches!(operation.await.unwrap(), Err(Error::Transient)),
            "{tool}"
        );
        remote.cancelled.notified().await;
        Arc::try_unwrap(hub).ok().unwrap().close().await;
        server.cancel().await.unwrap();
    }
}
