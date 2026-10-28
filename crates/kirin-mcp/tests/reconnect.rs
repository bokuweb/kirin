use kirin_core::{
    Error, ToolCall, ToolCallData, ToolPolicy, Toolbox, Verification, VerificationData,
};
use kirin_mcp::{Connection, McpConfiguration, McpProtocol, McpTools, ReconnectPolicy};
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
use tokio_util::sync::CancellationToken;

// These histories invalidate legacy HTTP sessions and count their generations.
fn legacy_configuration(
    connections: Vec<Connection>,
    policies: BTreeMap<String, ReconnectPolicy>,
) -> kirin_core::Result<McpConfiguration> {
    let protocols = connections
        .iter()
        .map(|connection| {
            let (Connection::Http { name, .. } | Connection::Stdio { name, .. }) = connection;
            (name.clone(), McpProtocol::Legacy)
        })
        .collect();
    McpConfiguration::try_new(connections, policies)?.try_with_protocols(protocols)
}
async fn connect_legacy_with_policy(
    connections: Vec<Connection>,
    policy: ReconnectPolicy,
) -> kirin_core::Result<McpTools> {
    let policies = connections
        .iter()
        .map(|connection| {
            let (Connection::Http { name, .. } | Connection::Stdio { name, .. }) = connection;
            (name.clone(), policy.clone())
        })
        .collect();
    McpTools::connect_configuration(legacy_configuration(connections, policies)?).await
}
async fn connect_legacy_with_policies(
    connections: Vec<Connection>,
    policies: BTreeMap<String, ReconnectPolicy>,
) -> kirin_core::Result<McpTools> {
    McpTools::connect_configuration(legacy_configuration(connections, policies)?).await
}

#[test]
fn reconnect_policy_is_admitted_before_use_or_deserialization() {
    assert!(ReconnectPolicy::try_new(true, 0, 30_000, 10).is_err());
    assert!(ReconnectPolicy::try_new(true, 501, 500, 10).is_err());
    assert!(ReconnectPolicy::try_new(true, 1, 2_147_483_648, 10).is_err());
    assert!(ReconnectPolicy::try_new(false, 1, 1, 0).is_err());
    let policy = ReconnectPolicy::default();
    assert!(policy.enabled());
    assert_eq!(policy.initial_delay(), Duration::from_millis(500));
    assert_eq!(policy.max_delay(), Duration::from_millis(30_000));
    assert_eq!(policy.max_attempts(), 10);
    for value in [
        json!({"initial_delay_ms":0}),
        json!({"max_attempts":0}),
        json!({"unexpected":1}),
    ] {
        assert!(serde_json::from_value::<ReconnectPolicy>(value).is_err());
    }
    let restored: ReconnectPolicy =
        serde_json::from_value(serde_json::to_value(&policy).unwrap()).unwrap();
    assert_eq!(restored, policy);
}

#[derive(Clone)]
struct Server {
    generation: usize,
    reject_catalog: Arc<AtomicBool>,
    rejected_catalogs: Arc<AtomicUsize>,
}
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        info.instructions = Some(format!("guidance-{}", self.generation));
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        if self.reject_catalog.load(Ordering::SeqCst) {
            self.rejected_catalogs.fetch_add(1, Ordering::SeqCst);
            return Err(ErrorData::internal_error("catalog unavailable", None));
        }
        Ok(ListToolsResult {
            tools: ["read", "write"]
                .into_iter()
                .map(|name| {
                    Tool::new(
                        name,
                        format!("generation-{}", self.generation),
                        json!({"type":"object"}).as_object().unwrap().clone(),
                    )
                })
                .collect(),
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        _: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        Ok(CallToolResult::structured(json!({"value":self.generation})).into())
    }
    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(serde_json::from_value(self.resource_page(params, false)?).unwrap())
    }
    async fn list_resource_templates(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(serde_json::from_value(self.resource_page(params, true)?).unwrap())
    }
}
impl Server {
    fn resource_page(
        &self,
        params: Option<PaginatedRequestParams>,
        templates: bool,
    ) -> Result<serde_json::Value, ErrorData> {
        let cursor = params.and_then(|params| params.cursor);
        let next = format!("generation-{}-next", self.generation);
        if cursor.as_ref().is_some_and(|cursor| cursor != &next) {
            return Err(ErrorData::invalid_params(
                "cursor belongs to another session",
                None,
            ));
        }
        let name = format!("generation-{}", self.generation);
        let mut data = if templates {
            json!({"resourceTemplates":[{"uriTemplate":"note://{id}","name":name}]})
        } else {
            json!({"resources":[{"uri":"note://item","name":name}]})
        };
        if cursor.is_none() {
            data["nextCursor"] = json!(next);
        }
        Ok(data)
    }
}
struct Fixture {
    url: String,
    sessions: Arc<rmcp::transport::streamable_http_server::session::local::LocalSessionManager>,
    session: Arc<tokio::sync::Mutex<Option<String>>>,
    generations: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    lose_reply: Arc<AtomicBool>,
    reject: Arc<AtomicBool>,
    reject_catalog: Arc<AtomicBool>,
    rejected_catalogs: Arc<AtomicUsize>,
    pause: Arc<Pause>,
    server: tokio::task::JoinHandle<()>,
}
#[derive(Default)]
struct Pause {
    method: std::sync::Mutex<Option<&'static str>>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    initializes: AtomicUsize,
    body: AtomicBool,
    cursor_only: AtomicBool,
    resource_requests: AtomicUsize,
}
impl Fixture {
    async fn start() -> Self {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        let sessions = Arc::new(LocalSessionManager::default());
        let generations = Arc::new(AtomicUsize::new(0));
        let factory_count = generations.clone();
        let reject_catalog = Arc::new(AtomicBool::new(false));
        let catalog_status = reject_catalog.clone();
        let rejected_catalogs = Arc::new(AtomicUsize::new(0));
        let catalog_failures = rejected_catalogs.clone();
        let service = StreamableHttpService::new(
            move || {
                Ok(Server {
                    generation: factory_count.fetch_add(1, Ordering::SeqCst) + 1,
                    reject_catalog: catalog_status.clone(),
                    rejected_catalogs: catalog_failures.clone(),
                })
            },
            sessions.clone(),
            StreamableHttpServerConfig::default(),
        );
        let session = Arc::new(tokio::sync::Mutex::new(None));
        let calls = Arc::new(AtomicUsize::new(0));
        let lose_reply = Arc::new(AtomicBool::new(false));
        let reject = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(Pause::default());
        let captured = (
            session.clone(),
            calls.clone(),
            lose_reply.clone(),
            reject.clone(),
            pause.clone(),
        );
        let app =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    move |request: axum::extract::Request, next: axum::middleware::Next| {
                        let (session, calls, lose_reply, reject, pause) = captured.clone();
                        async move {
                            let (parts, body) = request.into_parts();
                            let bytes = axum::body::to_bytes(body, 1_000_000).await.unwrap();
                            let message = serde_json::from_slice::<serde_json::Value>(&bytes).ok();
                            let method = message
                                .as_ref()
                                .and_then(|value| value["method"].as_str().map(str::to_owned));
                            // A lost-response fault must reach the client before
                            // subsequent recovery handshakes are rejected.
                            if reject.load(Ordering::SeqCst)
                                && !(method.as_deref() == Some("tools/call")
                                    && lose_reply.load(Ordering::SeqCst))
                            {
                                return axum::response::Response::builder()
                                    .status(503)
                                    .body(axum::body::Body::empty())
                                    .unwrap();
                            }
                            if matches!(
                                method.as_deref(),
                                Some("resources/list" | "resources/templates/list")
                            ) {
                                pause.resource_requests.fetch_add(1, Ordering::SeqCst);
                            }
                            if method.as_deref() == Some("initialize") {
                                pause.initializes.fetch_add(1, Ordering::SeqCst);
                            }
                            let paused = method.is_some()
                                && *pause.method.lock().unwrap() == method.as_deref()
                                && (!pause.cursor_only.load(Ordering::SeqCst)
                                    || message.as_ref().is_some_and(|value| {
                                        value["params"]["cursor"].is_string()
                                    }));
                            if paused {
                                pause.entered.notify_one();
                                if pause.body.load(Ordering::SeqCst) {
                                    return axum::response::Response::builder()
                                        .status(200)
                                        .header("content-type", "text/event-stream")
                                        .body(axum::body::Body::from_stream(
                                            futures::stream::pending::<
                                                Result<axum::body::Bytes, std::convert::Infallible>,
                                            >(),
                                        ))
                                        .unwrap();
                                }
                                pause.release.notified().await;
                            }
                            let is_call = method.as_deref() == Some("tools/call");
                            if is_call {
                                calls.fetch_add(1, Ordering::SeqCst);
                                // Model a mutation accepted by the server whose response was lost.
                                if lose_reply.swap(false, Ordering::SeqCst) {
                                    return axum::response::Response::builder()
                                        .status(200)
                                        .header("content-type", "application/json")
                                        .body(axum::body::Body::from_stream(futures::stream::once(
                                            async {
                                                Err::<axum::body::Bytes, _>(std::io::Error::new(
                                                    std::io::ErrorKind::ConnectionReset,
                                                    "accepted call response disconnected",
                                                ))
                                            },
                                        )))
                                        .unwrap();
                                }
                            }
                            let response = next
                                .run(axum::extract::Request::from_parts(
                                    parts,
                                    axum::body::Body::from(bytes),
                                ))
                                .await;
                            if let Some(id) = response.headers().get("mcp-session-id") {
                                *session.lock().await = Some(id.to_str().unwrap().to_owned());
                            }
                            response
                        }
                    },
                ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            sessions,
            session,
            generations,
            calls,
            lose_reply,
            reject,
            reject_catalog,
            rejected_catalogs,
            pause,
            server,
        }
    }
    fn connection(&self) -> Connection {
        self.named_connection("server")
    }
    fn named_connection(&self, name: &str) -> Connection {
        Connection::Http {
            name: name.into(),
            url: self.url.clone(),
            bearer_env: None,
            tools: BTreeMap::from([
                ("read".into(), ToolPolicy::ReadOnly { poll: false }),
                (
                    "write".into(),
                    ToolPolicy::Mutation {
                        approval: true,
                        verification: Verification::try_new(VerificationData {
                            tool: format!("{name}__read"),
                            arguments: json!({}),
                            expected: BTreeMap::from([("/value".into(), json!(1))]),
                        })
                        .unwrap(),
                    },
                ),
            ]),
        }
    }
    async fn disconnect(&self) {
        use rmcp::transport::streamable_http_server::session::SessionManager;
        let id = self.session.lock().await.clone().unwrap();
        self.sessions.close_session(&id.into()).await.unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
fn call(name: &str) -> ToolCall {
    ToolCall::try_new(ToolCallData {
        id: "call".into(),
        name: name.into(),
        arguments: json!({}),
    })
    .unwrap()
}
async fn await_generation(hub: &McpTools, generation: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if hub.catalog().await.unwrap().iter().any(|spec| {
                spec.name == "server__write"
                    && spec.description == format!("generation-{generation}")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reconnection did not publish a fresh generation");
}

async fn fail_call(hub: &McpTools, fixture: &Fixture) {
    fixture.lose_reply.store(true, Ordering::SeqCst);
    assert!(
        hub.execute(&call("server__read"), CancellationToken::new())
            .await
            .is_err()
    );
}

async fn await_withdrawal(hub: &McpTools) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !hub.catalog().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("exhausted supervisor retained its catalog");
    assert!(hub.instructions().unwrap().is_empty());
}

#[tokio::test]
async fn server_policy_override_is_isolated_and_unspecified_servers_keep_defaults() {
    let recovering = Fixture::start().await;
    let fixed = Fixture::start().await;
    let hub = connect_legacy_with_policies(
        vec![recovering.connection(), fixed.named_connection("fixed")],
        BTreeMap::from([(
            "fixed".into(),
            ReconnectPolicy::try_new(false, 1, 1, 1).unwrap(),
        )]),
    )
    .await
    .unwrap();
    fixed.lose_reply.store(true, Ordering::SeqCst);
    assert!(
        hub.execute(&call("fixed__read"), CancellationToken::new())
            .await
            .is_err()
    );
    fail_call(&hub, &recovering).await;
    await_generation(&hub, 2).await;
    let catalog = hub.catalog().await.unwrap();
    assert!(
        catalog
            .iter()
            .any(|spec| { spec.name == "fixed__read" && spec.description == "generation-1" })
    );
    assert_eq!(fixed.generations.load(Ordering::SeqCst), 1);
    assert_eq!(recovering.generations.load(Ordering::SeqCst), 2);
    assert!(
        hub.execute(&call("fixed__read"), CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fixed.calls.load(Ordering::SeqCst), 1);
    assert_eq!(recovering.calls.load(Ordering::SeqCst), 1);
    hub.close().await;
}

#[tokio::test]
async fn interrupted_resource_pagination_never_continues_on_a_replacement_session() {
    for (tool, method, key) in [
        ("list_mcp_resources", "resources/list", "resources"),
        (
            "list_mcp_resource_templates",
            "resources/templates/list",
            "resourceTemplates",
        ),
    ] {
        let fixture = Fixture::start().await;
        let hub = connect_legacy_with_policy(
            vec![fixture.connection()],
            ReconnectPolicy::try_new(true, 1, 100, 3).unwrap(),
        )
        .await
        .unwrap();
        *fixture.pause.method.lock().unwrap() = Some(method);
        fixture.pause.cursor_only.store(true, Ordering::SeqCst);
        let query = ToolCall::try_call("resources", tool, json!({"server":"server"})).unwrap();
        let interrupt = async {
            tokio::time::timeout(Duration::from_secs(5), fixture.pause.entered.notified())
                .await
                .expect("second resource page did not reach the gate");
            fail_call(&hub, &fixture).await;
            await_generation(&hub, 2).await;
            *fixture.pause.method.lock().unwrap() = None;
            fixture.pause.release.notify_one();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(hub.execute(&query, CancellationToken::new()), interrupt)
        })
        .await
        .expect("interrupted pagination stalled");
        assert!(result.is_err(), "partial old-session pages became success");
        assert_eq!(
            fixture.pause.resource_requests.load(Ordering::SeqCst),
            2,
            "an interrupted request continued or replayed on a fresh session"
        );
        let fresh = hub
            .execute(&query, CancellationToken::new())
            .await
            .unwrap()
            .data();
        let items = fresh[key].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item["name"] == "generation-2"));
        assert!(fresh.get("nextCursor").is_none());
        assert_eq!(fixture.pause.resource_requests.load(Ordering::SeqCst), 4);
        hub.close().await;
    }
}

#[tokio::test]
async fn brief_successes_share_a_budget_and_exhaustion_is_terminal() {
    let fixture = Fixture::start().await;
    let hub = connect_legacy_with_policy(
        vec![fixture.connection()],
        ReconnectPolicy::try_new(true, 1, 30_000, 2).unwrap(),
    )
    .await
    .unwrap();
    for generation in 2..=3 {
        fail_call(&hub, &fixture).await;
        await_generation(&hub, generation).await;
    }
    fail_call(&hub, &fixture).await;
    await_withdrawal(&hub).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fixture.generations.load(Ordering::SeqCst), 3);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 3);
    hub.close().await;
}

#[tokio::test]
async fn stable_success_restores_the_outage_budget() {
    let fixture = Fixture::start().await;
    let hub = connect_legacy_with_policy(
        vec![fixture.connection()],
        ReconnectPolicy::try_new(true, 1, 200, 1).unwrap(),
    )
    .await
    .unwrap();
    fail_call(&hub, &fixture).await;
    await_generation(&hub, 2).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    fail_call(&hub, &fixture).await;
    await_generation(&hub, 3).await;
    assert!(hub.instructions().unwrap().contains("guidance-3"));
    hub.close().await;
}

#[tokio::test]
async fn failed_candidate_discovery_keeps_the_last_complete_generation() {
    let fixture = Fixture::start().await;
    let hub = connect_legacy_with_policy(
        vec![fixture.connection()],
        ReconnectPolicy::try_new(true, 100, 500, 5).unwrap(),
    )
    .await
    .unwrap();
    let before = hub.catalog().await.unwrap();
    let guidance = hub.instructions().unwrap();
    fixture.reject_catalog.store(true, Ordering::SeqCst);
    fail_call(&hub, &fixture).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.rejected_catalogs.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(hub.catalog().await.unwrap(), before);
    assert_eq!(hub.instructions().unwrap(), guidance);
    let calls = fixture.calls.load(Ordering::SeqCst);
    assert!(
        hub.execute(&call("server__read"), CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(
        fixture.calls.load(Ordering::SeqCst),
        calls,
        "unavailable old transport received a new call"
    );
    fixture.reject_catalog.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !hub.instructions().unwrap().contains("guidance-1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), before.len());
    hub.close().await;
}

#[tokio::test]
async fn disposal_cancels_inflight_handshake_and_discovery_without_another_attempt() {
    for (method, body) in [
        ("initialize", false),
        ("initialize", true),
        ("tools/list", false),
    ] {
        let fixture = Fixture::start().await;
        let hub = connect_legacy_with_policy(
            vec![fixture.connection()],
            ReconnectPolicy::try_new(true, 1, 100, 5).unwrap(),
        )
        .await
        .unwrap();
        *fixture.pause.method.lock().unwrap() = Some(method);
        fixture.pause.body.store(body, Ordering::SeqCst);
        fail_call(&hub, &fixture).await;
        tokio::time::timeout(Duration::from_secs(5), fixture.pause.entered.notified())
            .await
            .expect("candidate did not reach the paused request");
        tokio::time::timeout(Duration::from_secs(1), hub.close())
            .await
            .expect("disposal waited for a stalled candidate request");
        let attempts = fixture.pause.initializes.load(Ordering::SeqCst);
        assert_eq!(attempts, 2);
        *fixture.pause.method.lock().unwrap() = None;
        fixture.pause.release.notify_one();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            fixture.pause.initializes.load(Ordering::SeqCst),
            attempts,
            "disposed supervisor retried {method}"
        );
    }
}

#[tokio::test]
async fn transport_failure_recovers_atomically_without_replaying_a_mutation() {
    let fixture = Fixture::start().await;
    let hub = connect_legacy_with_policy(
        vec![fixture.connection()],
        ReconnectPolicy::try_new(true, 50, 100, 3).unwrap(),
    )
    .await
    .unwrap();
    let old = hub
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|spec| spec.name == "server__write")
        .unwrap();
    fixture.lose_reply.store(true, Ordering::SeqCst);
    assert!(
        hub.execute_checked(&old, &call("server__write"), CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 1);
    await_generation(&hub, 2).await;
    assert!(hub.instructions().unwrap().contains("guidance-2"));
    assert!(!hub.instructions().unwrap().contains("guidance-1"));
    assert!(matches!(
        hub.execute_checked(&old, &call("server__write"), CancellationToken::new())
            .await,
        Err(Error::ToolDefinitionChanged)
    ));
    assert_eq!(
        fixture.calls.load(Ordering::SeqCst),
        1,
        "mutation was replayed"
    );
    let result = hub
        .execute(&call("server__read"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.structured_content.as_ref().unwrap()["value"], 2);
    hub.close().await;
}

#[tokio::test]
async fn exhausted_recovery_removes_tools_and_guidance_and_stops() {
    let fixture = Fixture::start().await;
    let hub = connect_legacy_with_policy(
        vec![fixture.connection()],
        ReconnectPolicy::try_new(true, 10, 20, 2).unwrap(),
    )
    .await
    .unwrap();
    fixture.lose_reply.store(true, Ordering::SeqCst);
    fixture.reject.store(true, Ordering::SeqCst);
    fixture.disconnect().await;
    assert!(
        hub.execute(&call("server__read"), CancellationToken::new())
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !hub.catalog().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(hub.instructions().unwrap().is_empty());
    fixture.reject.store(false, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fixture.generations.load(Ordering::SeqCst), 1);
    assert!(hub.catalog().await.unwrap().is_empty());
    hub.close().await;
}

#[tokio::test]
async fn disabled_reconnect_preserves_failing_tools_and_close_cancels_backoff() {
    let fixture = Fixture::start().await;
    let hub = connect_legacy_with_policy(
        vec![fixture.connection()],
        ReconnectPolicy::try_new(false, 10, 20, 2).unwrap(),
    )
    .await
    .unwrap();
    fixture.lose_reply.store(true, Ordering::SeqCst);
    assert!(
        hub.execute(&call("server__read"), CancellationToken::new())
            .await
            .is_err()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fixture.generations.load(Ordering::SeqCst), 1);
    assert_eq!(hub.catalog().await.unwrap().len(), 5);
    assert!(hub.instructions().unwrap().contains("guidance-1"));
    hub.close().await;
    let hub = connect_legacy_with_policy(
        vec![fixture.connection()],
        ReconnectPolicy::try_new(true, 500, 500, 2).unwrap(),
    )
    .await
    .unwrap();
    fixture.lose_reply.store(true, Ordering::SeqCst);
    assert!(
        hub.execute(&call("server__read"), CancellationToken::new())
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_millis(200), hub.close())
        .await
        .expect("close waited for backoff");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        fixture.generations.load(Ordering::SeqCst),
        2,
        "closed supervisor reconnected"
    );
}

#[tokio::test]
async fn differential_topology_isolates_withdrawal_and_retains_live_supervisors() {
    use kirin_mcp::ReloadableMcpTools;
    let failed = Fixture::start().await;
    let retained = Fixture::start().await;
    let policy = ReconnectPolicy::try_new(true, 10, 20, 1).unwrap();
    let configuration = || {
        legacy_configuration(
            vec![failed.named_connection("failed"), retained.connection()],
            BTreeMap::from([("failed".into(), policy.clone())]),
        )
        .unwrap()
    };
    let hub = ReloadableMcpTools::connect(configuration(), CancellationToken::new())
        .await
        .unwrap();
    failed.lose_reply.store(true, Ordering::SeqCst);
    failed.reject.store(true, Ordering::SeqCst);
    failed.disconnect().await;
    assert!(
        hub.execute(&call("failed__read"), CancellationToken::new())
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while hub
            .catalog()
            .await
            .unwrap()
            .iter()
            .any(|spec| spec.name.starts_with("failed__"))
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 5);
    assert_eq!(
        hub.reload_changed(configuration(), CancellationToken::new())
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        hub.reload_changed(
            legacy_configuration(vec![retained.connection()], BTreeMap::new()).unwrap(),
            CancellationToken::new()
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(retained.generations.load(Ordering::SeqCst), 1);
    // Closing a server session alone produces a request-local HTTP 404.
    // Interrupt the response connection to exercise the retained supervisor.
    retained.lose_reply.store(true, Ordering::SeqCst);
    retained.disconnect().await;
    assert!(
        hub.execute(&call("server__read"), CancellationToken::new())
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if hub
                .catalog()
                .await
                .unwrap()
                .iter()
                .any(|spec| spec.description == "generation-2")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let result = hub
        .execute(&call("server__read"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.data()["value"], 2);
    assert_eq!(hub.revision().unwrap(), 1);
    hub.close().unwrap();
}
