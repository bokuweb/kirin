//! Negotiation is exercised over real HTTP, including an actual legacy fallback.
use kirin_core::{ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpProtocol, McpTools};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::json;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Server {
    modern: bool,
    discoveries: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.protocol_version = if self.modern {
            ProtocolVersion::V_2026_07_28
        } else {
            ProtocolVersion::V_2025_11_25
        };
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some("selected protocol".into());
        info
    }
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        if self.modern {
            Cow::Borrowed(&[ProtocolVersion::V_2026_07_28])
        } else {
            // Let the fixture dispatcher deliver discovery to our legacy
            // method-not-found handler, as a server predating modern MCP would.
            Cow::Borrowed(ProtocolVersion::KNOWN_VERSIONS)
        }
    }
    async fn discover(&self, _: RequestContext<RoleServer>) -> Result<DiscoverResult, ErrorData> {
        self.discoveries.fetch_add(1, Ordering::SeqCst);
        if !self.modern {
            return Err(ErrorData::method_not_found::<DiscoverRequestMethod>());
        }
        Ok(DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        ))
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                "read",
                "selected protocol",
                json!({"type":"object"}).as_object().unwrap().clone(),
            )],
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        _: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(CallToolResult::success(vec![ContentBlock::text("protocol result")]).into())
    }
}
fn connection(url: String) -> Connection {
    Connection::Http {
        name: "server".into(),
        url,
        bearer_env: None,
        tools: BTreeMap::from([("read".into(), ToolPolicy::ReadOnly { poll: false })]),
    }
}
#[tokio::test]
async fn http_selects_modern_or_legacy_and_only_auto_falls_back() {
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    for modern in [false, true] {
        for selected in [
            None,
            Some(McpProtocol::Legacy),
            Some(McpProtocol::Auto),
            Some(McpProtocol::Modern),
        ] {
            let protocol = selected.unwrap_or(McpProtocol::Auto);
            let remote = Server {
                modern,
                discoveries: Arc::default(),
                calls: Arc::default(),
            };
            let observed = remote.clone();
            let service: StreamableHttpService<Server, LocalSessionManager> =
                StreamableHttpService::new(
                    move || Ok(remote.clone()),
                    Default::default(),
                    StreamableHttpServerConfig::default(),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let app = axum::Router::new().nest_service("/mcp", service);
            let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let config = McpConfiguration::try_new(vec![connection(url)], BTreeMap::new()).unwrap();
            let config = if let Some(protocol) = selected {
                config
                    .try_with_protocols(BTreeMap::from([("server".into(), protocol)]))
                    .unwrap()
            } else {
                config
            };
            let result = McpTools::connect_configuration(config).await;
            let succeeds =
                protocol == McpProtocol::Auto || modern == (protocol == McpProtocol::Modern);
            if succeeds {
                let hub = result
                    .unwrap_or_else(|error| panic!("modern={modern}, mode={protocol:?}: {error}"));
                assert!(hub.instructions().unwrap().contains("selected protocol"));
                let value = hub
                    .execute(
                        &ToolCall::try_call("read", "server__read", json!({})).unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(value.text_content(), "protocol result");
                assert_eq!(observed.calls.load(Ordering::SeqCst), 1);
                hub.close().await;
            } else {
                assert!(result.is_err(), "incompatible explicit mode must fail");
                assert_eq!(observed.calls.load(Ordering::SeqCst), 0);
            }
            // An explicit legacy mode never probes modern discovery.
            if protocol == McpProtocol::Legacy {
                assert_eq!(observed.discoveries.load(Ordering::SeqCst), 0);
            }
            if protocol != McpProtocol::Legacy {
                assert_eq!(observed.discoveries.load(Ordering::SeqCst), 1);
            }
            task.abort();
            let _ = task.await;
        }
    }
}
#[test]
fn protocol_overrides_admit_only_known_namespaces_and_modes() {
    assert_eq!(McpProtocol::default(), McpProtocol::Auto);
    for name in ["missing", "Server", "", "server "] {
        let config = McpConfiguration::try_new(
            vec![connection("http://127.0.0.1:9/mcp".into())],
            BTreeMap::new(),
        )
        .unwrap();
        assert!(
            config
                .try_with_protocols(BTreeMap::from([(name.into(), McpProtocol::Auto)]))
                .is_err()
        );
    }
    assert!(
        McpConfiguration::try_new(vec![], BTreeMap::new())
            .unwrap()
            .try_with_protocols(BTreeMap::from([("server".into(), McpProtocol::Modern)]))
            .is_err()
    );
    for (raw, expected) in [
        ("legacy", McpProtocol::Legacy),
        ("auto", McpProtocol::Auto),
        ("modern", McpProtocol::Modern),
    ] {
        let parsed: McpProtocol = serde_json::from_value(json!(raw)).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(serde_json::to_value(parsed).unwrap(), json!(raw));
    }
    for raw in [
        json!(""),
        json!("Auto"),
        json!("unknown"),
        json!(null),
        json!(1),
        json!({}),
    ] {
        assert!(serde_json::from_value::<McpProtocol>(raw).is_err());
    }
}
