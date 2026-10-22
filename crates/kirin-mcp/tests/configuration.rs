use kirin_core::{Error, ToolPolicy};
use kirin_mcp::{Connection, McpTools, ReconnectPolicy};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone)]
struct ObservedServer;
impl ServerHandler for ObservedServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                "read",
                "read",
                json!({"type":"object"}).as_object().unwrap().clone(),
            )],
            ..Default::default()
        })
    }
}
fn http(name: &str, url: &str) -> Connection {
    Connection::Http {
        name: name.into(),
        url: url.into(),
        bearer_env: None,
        tools: BTreeMap::from([("read".into(), ToolPolicy::ReadOnly { poll: false })]),
    }
}
fn stdio(command: &str, args: Vec<String>, env: BTreeMap<String, String>) -> Connection {
    Connection::Stdio {
        name: "stdio".into(),
        command: command.into(),
        args,
        env,
        tools: BTreeMap::new(),
    }
}

#[tokio::test]
async fn configuration_is_fully_validated_before_starting_any_connection() {
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    let observed = Arc::new(AtomicUsize::new(0));
    let observed_by_server = observed.clone();
    let service: StreamableHttpService<ObservedServer, LocalSessionManager> =
        StreamableHttpService::new(
            || Ok(ObservedServer),
            Default::default(),
            StreamableHttpServerConfig::default(),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .nest_service("/mcp", service)
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let observed = observed_by_server.clone();
                async move {
                    observed.fetch_add(1, Ordering::SeqCst);
                    next.run(request).await
                }
            },
        ));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut invalid_tool = http("invalid-tool", &url);
    if let Connection::Http { tools, .. } = &mut invalid_tool {
        tools.insert(String::new(), ToolPolicy::ReadOnly { poll: false });
    }
    let mut missing_key = format!("KIRIN_TEST_MISSING_BEARER_{}", std::process::id());
    while std::env::var_os(&missing_key).is_some() {
        missing_key.push('_');
    }
    let mut missing_bearer = http("missing-bearer", &url);
    if let Connection::Http { bearer_env, .. } = &mut missing_bearer {
        *bearer_env = Some(missing_key);
    }
    let invalid = vec![
        http("", &url),
        http(&"x".repeat(257), &url),
        http("first", &url),
        http("bad-url", "file:///tmp/server"),
        http("credentials", "https://user:password@example.com/mcp"),
        invalid_tool,
        missing_bearer,
        stdio("", vec![], BTreeMap::new()),
        stdio(" \t", vec![], BTreeMap::new()),
        stdio("bad\0command", vec![], BTreeMap::new()),
        stdio("unused", vec!["arg\0value".into()], BTreeMap::new()),
        stdio(
            "unused",
            vec![],
            BTreeMap::from([("bad=key".into(), "value".into())]),
        ),
        stdio(
            "unused",
            vec![],
            BTreeMap::from([("bad\0key".into(), "value".into())]),
        ),
        stdio(
            "unused",
            vec![],
            BTreeMap::from([(String::new(), "value".into())]),
        ),
        stdio(
            "unused",
            vec![],
            BTreeMap::from([("key".into(), "bad\0value".into())]),
        ),
    ];
    for entry in invalid {
        match McpTools::connect(vec![http("first", &url), entry]).await {
            Err(Error::Invalid(_)) => {}
            Err(other) => panic!("expected configuration rejection, got {other}"),
            Ok(hub) => {
                hub.close().await;
                panic!("invalid configuration was accepted");
            }
        }
        assert_eq!(
            observed.load(Ordering::SeqCst),
            0,
            "invalid configuration started another server"
        );
    }
    let too_many = (0..129)
        .map(|i| http(&format!("server-{i}"), &url))
        .collect();
    assert!(matches!(
        McpTools::connect(too_many).await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(observed.load(Ordering::SeqCst), 0);
    for connections in [vec![], vec![http("valid", &url)]] {
        for name in ["", "missing", "Valid"] {
            assert!(matches!(
                McpTools::connect_with_reconnect_policies(
                    connections.clone(),
                    BTreeMap::from([(name.into(), ReconnectPolicy::default())]),
                )
                .await,
                Err(Error::Invalid(_))
            ));
            assert_eq!(
                observed.load(Ordering::SeqCst),
                0,
                "unknown policy namespace started a transport"
            );
        }
    }
    // Prove the observer counts real requests and the valid configuration connects.
    let hub = McpTools::connect(vec![http("valid", &url)]).await.unwrap();
    assert!(observed.load(Ordering::SeqCst) > 0);
    hub.close().await;
    server.abort();
}
