use kirin_core::*;
use kirin_mcp::*;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;
struct Echo;
impl ServerHandler for Echo {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {tools:vec![Tool::new("echo","echo",json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"]}).as_object().unwrap().clone()),Tool::new("hidden","hidden",json!({"type":"object"}).as_object().unwrap().clone())],..Default::default()})
    }
    async fn call_tool(
        &self,
        r: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        Ok(CallToolResult::success(vec![ContentBlock::text(
            r.arguments.unwrap()["text"].as_str().unwrap(),
        )])
        .into())
    }
}
#[tokio::test]
async fn real_mcp_handshake_catalog_allowlist_routing_and_result() {
    let (a, b) = tokio::io::duplex(65536);
    let server = tokio::spawn(async { Echo.serve(a).await.unwrap().waiting().await.unwrap() });
    let client = ().serve(b).await.unwrap();
    let mut hub = McpTools::default();
    hub.attach(
        "notes",
        client,
        BTreeMap::from([("echo".into(), ToolPolicy::ReadOnly { poll: false })]),
    )
    .await
    .unwrap();
    let catalog = hub.catalog().await.unwrap();
    assert_eq!(catalog.len(), 4);
    assert!(catalog.iter().any(|tool| tool.name == "notes__echo"));
    let result = hub
        .execute(
            &ToolCall::try_call("1", "notes__echo", json!({"text":"こんにちは"})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.text_content(), "こんにちは");
    assert!(
        hub.execute(
            &ToolCall::try_call("2", "notes__hidden", json!({})).unwrap(),
            CancellationToken::new()
        )
        .await
        .is_err()
    );
    assert!(
        hub.execute(
            &ToolCall::try_call("3", "notes__echo", json!({"text":3})).unwrap(),
            CancellationToken::new()
        )
        .await
        .is_err()
    );
    hub.close().await;
    server.await.unwrap();
}
#[tokio::test]
async fn streamable_http_transport_negotiates_session_and_executes_allowlisted_tool() {
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    let service: StreamableHttpService<Echo, LocalSessionManager> = StreamableHttpService::new(
        || Ok(Echo),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    let app = axum::Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let hub = McpTools::connect(vec![Connection::Http {
        name: "http".into(),
        url: format!("http://{addr}/mcp"),
        bearer_env: None,
        tools: BTreeMap::from([("echo".into(), ToolPolicy::ReadOnly { poll: false })]),
    }])
    .await
    .unwrap();
    let result = hub
        .execute(
            &ToolCall::try_call("http-call", "http__echo", json!({"text":"over HTTP"})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.text_content(), "over HTTP");
    hub.close().await;
    server.abort();
}
