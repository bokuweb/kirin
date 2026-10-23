use kirin_core::{ToolCall, Toolbox};
use kirin_mcp::McpTools;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Resources {
    label: &'static str,
    calls: Arc<AtomicUsize>,
    cycle: bool,
    guidance: String,
    unavailable: Arc<AtomicBool>,
    started: Arc<tokio::sync::Notify>,
    cancelled: Arc<tokio::sync::Notify>,
}
impl ServerHandler for Resources {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_resources().build();
        info.instructions = Some(self.guidance.clone());
        info
    }
    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let page = self.calls.fetch_add(1, Ordering::SeqCst);
        let cursor = params.and_then(|p| p.cursor);
        if cursor.as_deref() == Some("fail") || self.unavailable.load(Ordering::SeqCst) {
            return Err(ErrorData::invalid_params("page unavailable", None));
        }
        if self.label == "many" {
            return Ok(serde_json::from_value(json!({"resources": (0..2049).map(|i| json!({"uri":format!("note://{i}"),"name":"note"})).collect::<Vec<_>>() })).unwrap());
        }
        if self.label == "pages" {
            return Ok(serde_json::from_value(
                json!({"resources":[],"nextCursor":format!("page-{}",page+1)}),
            )
            .unwrap());
        }
        Ok(serde_json::from_value(json!({
            "resources":[{"uri":format!("note://{}/{}",self.label,cursor.as_deref().unwrap_or("first")),"name":self.label}],
            "nextCursor": if self.cycle || cursor.is_none() { Some("opaque {next}") } else { None }
        })).unwrap())
    }
    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(serde_json::from_value(
            json!({"resourceTemplates":[{"uriTemplate":"note://{id}","name":"note"}]}),
        )
        .unwrap())
    }
    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if params.uri == "note://wait" {
            self.started.notify_one();
            context.ct.cancelled().await;
            self.cancelled.notify_one();
            return Err(ErrorData::internal_error("cancelled", None));
        }
        if params.uri == "note://large" {
            return Ok(ReadResourceResult::new(vec![ResourceContents::text(
                "あ".repeat(700_000),
                params.uri,
            )])
            .into());
        }
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(self.label, params.uri.clone()),
            ResourceContents::blob("U0VDUkVUX0JJTkFSWQ==", params.uri),
        ])
        .into())
    }
}
async fn attach(hub: &mut McpTools, name: &str, fixture: Resources) -> kirin_core::Result<()> {
    let (a, b) = tokio::io::duplex(65536);
    tokio::spawn(async move {
        let _ = fixture.serve(a).await.unwrap().waiting().await;
    });
    hub.attach(name, ().serve(b).await.unwrap(), BTreeMap::new())
        .await
}
fn fixture(label: &'static str) -> Resources {
    Resources {
        label,
        calls: Arc::new(AtomicUsize::new(0)),
        cycle: false,
        guidance: "Use literal {server_name} and ${value}.".into(),
        unavailable: Arc::new(AtomicBool::new(false)),
        started: Arc::new(tokio::sync::Notify::new()),
        cancelled: Arc::new(tokio::sync::Notify::new()),
    }
}
async fn invoke(
    hub: &McpTools,
    tool: &str,
    args: serde_json::Value,
) -> kirin_core::Result<kirin_core::ToolResult> {
    hub.execute(
        &ToolCall::try_call("request", tool, args).unwrap(),
        CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn resource_only_servers_offer_shared_tools_and_explicit_scoped_reads() {
    let mut hub = McpTools::default();
    assert!(hub.catalog().await.unwrap().is_empty());
    let first = fixture("first");
    let calls = first.calls.clone();
    attach(&mut hub, "alpha", first).await.unwrap();
    attach(&mut hub, "beta", fixture("second")).await.unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no eager discovery or reads"
    );
    let catalog = hub.catalog().await.unwrap();
    assert_eq!(
        catalog.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        [
            "list_mcp_resource_templates",
            "list_mcp_resources",
            "read_mcp_resource"
        ]
    );
    assert!(
        catalog
            .iter()
            .all(|tool| matches!(tool.policy, kirin_core::ToolPolicy::ReadOnly { poll: true }))
    );
    let all = invoke(&hub, "list_mcp_resources", json!({"server":"alpha"}))
        .await
        .unwrap();
    assert_eq!(all.data()["resources"].as_array().unwrap().len(), 2);
    assert!(all.data().get("nextCursor").is_none());
    let page = invoke(
        &hub,
        "list_mcp_resources",
        json!({"server":"alpha","cursor":"opaque {next}"}),
    )
    .await
    .unwrap();
    assert_eq!(page.data()["resources"].as_array().unwrap().len(), 1);
    let templates = invoke(
        &hub,
        "list_mcp_resource_templates",
        json!({"server":"alpha"}),
    )
    .await
    .unwrap();
    assert_eq!(
        templates.data()["resourceTemplates"][0]["uriTemplate"],
        "note://{id}"
    );
    let read = invoke(
        &hub,
        "read_mcp_resource",
        json!({"server":"beta","uri":"note://private"}),
    )
    .await
    .unwrap();
    assert_eq!(read.data()["contents"][0]["text"], "second");
    assert_eq!(read.data()["contents"][1]["blob"], "U0VDUkVUX0JJTkFSWQ==");
    assert!(read.text_content().starts_with("MCP server: beta\n"));
    assert!(!read.text_content().contains("U0VDUkVUX0JJTkFSWQ=="));
    let before = calls.load(Ordering::SeqCst);
    for args in [
        json!({}),
        json!({"server":"missing"}),
        json!({"server":"alpha","extra":1}),
        json!({"server":"alpha","cursor":5}),
    ] {
        assert!(invoke(&hub, "list_mcp_resources", args).await.is_err());
    }
    assert_eq!(calls.load(Ordering::SeqCst), before);
    assert!(
        attach(&mut hub, "alpha", fixture("duplicate"))
            .await
            .is_err()
    );
    hub.close().await;
}

#[tokio::test]
async fn connected_server_guidance_uses_literal_reference_name_order_without_resource_io() {
    let mut hub = McpTools::default();
    let mut counters = Vec::new();
    // Register in a different order from the reference's UTF-16 string order.
    for name in ["\u{e000}", "🦀", "a\"\\{{secret}}"] {
        let server = fixture("unicode");
        counters.push(server.calls.clone());
        attach(&mut hub, name, server).await.unwrap();
    }
    let guidance = hub.instructions().unwrap();
    let listed = guidance
        .split_once("as the server argument: ")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap()
        .strip_suffix('.')
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<String>>(listed).unwrap(),
        ["a\"\\{{secret}}", "🦀", "\u{e000}"]
    );
    assert_eq!(hub.catalog().await.unwrap().len(), 3);
    assert!(
        counters
            .iter()
            .all(|calls| calls.load(Ordering::SeqCst) == 0)
    );
    hub.close().await;
}

#[tokio::test]
async fn instructions_are_literal_bounded_and_attachment_is_atomic() {
    let mut hub = McpTools::default();
    assert!(hub.instructions().unwrap().is_empty());
    attach(&mut hub, "notes", fixture("first")).await.unwrap();
    let before = hub.instructions().unwrap();
    assert!(before.contains("### MCP server: notes\n\nUse literal {server_name} and ${value}."));
    let mut oversized = fixture("large");
    oversized.guidance = "あ".repeat(11_000);
    assert!(attach(&mut hub, "too_large", oversized).await.is_err());
    assert_eq!(hub.instructions().unwrap(), before);
    let result = invoke(
        &hub,
        "read_mcp_resource",
        json!({"server":"too_large","uri":"note://x"}),
    )
    .await;
    assert!(result.is_err());
    assert!(
        invoke(
            &hub,
            "read_mcp_resource",
            json!({"server":"notes","uri":"note://x"})
        )
        .await
        .is_ok()
    );
    hub.close().await;
}

#[tokio::test]
async fn scoped_guidance_selects_only_the_registered_server_from_a_connected_hub() {
    use kirin_mcp::{McpResourceScope, ScopedMcpResources};
    let mut hub = McpTools::default();
    let first = fixture("first");
    let calls = first.calls.clone();
    attach(&mut hub, "notes", first).await.unwrap();
    let mut private = fixture("private");
    private.guidance = "PRIVATE_OTHER_SERVER".into();
    attach(&mut hub, "private", private).await.unwrap();
    let hub = Arc::new(hub);
    let registry = ScopedMcpResources::try_new(2).unwrap();
    let root = McpResourceScope::try_new(vec![]).unwrap();
    let view = registry.view(root.clone()).unwrap();
    let registration = registry.register(root, "notes", hub.clone()).unwrap();
    let guidance = view.instructions().unwrap();
    assert!(guidance.contains("### MCP server: notes\n\nUse literal {server_name} and ${value}."));
    assert!(!guidance.contains("PRIVATE_OTHER_SERVER"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    registration.dispose().unwrap();
    assert!(view.instructions().unwrap().is_empty());
    drop(registration);
    Arc::try_unwrap(hub).ok().unwrap().close().await;
}

#[tokio::test]
async fn failed_refresh_never_returns_a_cached_resource_list() {
    let mut hub = McpTools::default();
    let resource = fixture("changing");
    let unavailable = resource.unavailable.clone();
    attach(&mut hub, "changing", resource).await.unwrap();
    let args = json!({"server":"changing"});
    invoke(&hub, "list_mcp_resources", args.clone())
        .await
        .unwrap();
    unavailable.store(true, Ordering::SeqCst);
    assert!(invoke(&hub, "list_mcp_resources", args).await.is_err());
    hub.close().await;
}

#[tokio::test]
async fn cancelling_an_inflight_resource_request_notifies_the_server() {
    let mut hub = McpTools::default();
    let resource = fixture("waiting");
    let started = resource.started.clone();
    let cancelled = resource.cancelled.clone();
    attach(&mut hub, "waiting", resource).await.unwrap();
    let token = CancellationToken::new();
    let call = ToolCall::try_call(
        "waiting",
        "read_mcp_resource",
        json!({"server":"waiting","uri":"note://wait"}),
    )
    .unwrap();
    let operation = hub.execute(&call, token.clone());
    let cancellation = async {
        started.notified().await;
        token.cancel();
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(operation, cancellation)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(kirin_core::Error::Cancelled)));
    tokio::time::timeout(std::time::Duration::from_secs(2), cancelled.notified())
        .await
        .unwrap();
    hub.close().await;
}

#[tokio::test]
async fn resources_enforce_item_page_and_utf8_byte_limits() {
    let mut hub = McpTools::default();
    let pages = fixture("pages");
    let calls = pages.calls.clone();
    attach(&mut hub, "pages", pages).await.unwrap();
    attach(&mut hub, "many", fixture("many")).await.unwrap();
    assert!(
        invoke(&hub, "list_mcp_resources", json!({"server":"pages"}))
            .await
            .is_err()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 64);
    assert!(
        invoke(&hub, "list_mcp_resources", json!({"server":"many"}))
            .await
            .is_err()
    );
    assert!(
        invoke(
            &hub,
            "read_mcp_resource",
            json!({"server":"many","uri":"note://large"})
        )
        .await
        .is_err()
    );
    hub.close().await;
}

#[tokio::test]
async fn pagination_cycles_errors_and_cancellation_never_become_success() {
    let mut hub = McpTools::default();
    let mut resource = fixture("cycle");
    resource.cycle = true;
    attach(&mut hub, "cycle", resource).await.unwrap();
    assert!(
        invoke(&hub, "list_mcp_resources", json!({"server":"cycle"}))
            .await
            .is_err()
    );
    assert!(
        invoke(
            &hub,
            "list_mcp_resources",
            json!({"server":"cycle","cursor":"fail"})
        )
        .await
        .is_err()
    );
    let page = invoke(
        &hub,
        "list_mcp_resources",
        json!({"server":"cycle","cursor":"single"}),
    )
    .await
    .unwrap();
    assert_eq!(page.data()["nextCursor"], "opaque {next}");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = hub
        .execute(
            &ToolCall::try_call(
                "cancel",
                "read_mcp_resource",
                json!({"server":"cycle","uri":"note://wait"}),
            )
            .unwrap(),
            cancel,
        )
        .await;
    assert!(matches!(result, Err(kirin_core::Error::Cancelled)));
    hub.close().await;
}
