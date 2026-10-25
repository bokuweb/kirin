use kirin_core::{ToolCall, Toolbox};
use kirin_mcp::{McpResourceScope, McpTools, ScopedMcpResources};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct Fixture {
    response: Value,
    requests: Arc<Mutex<Vec<Value>>>,
}
impl Fixture {
    fn list(&self, method: &str, params: Option<PaginatedRequestParams>) {
        let mut request = json!({"method":method});
        if let Some(cursor) = params.and_then(|p| p.cursor) {
            request["cursor"] = json!(cursor);
        }
        self.requests.lock().unwrap().push(request);
    }
}
impl ServerHandler for Fixture {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_resources().build();
        info
    }
    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        self.list("resources/list", params);
        Ok(serde_json::from_value(self.response.clone()).unwrap())
    }
    async fn list_resource_templates(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        self.list("resources/templates/list", params);
        Ok(serde_json::from_value(self.response.clone()).unwrap())
    }
    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.requests
            .lock()
            .unwrap()
            .push(json!({"method":"resources/read","uri":params.uri}));
        Ok(
            serde_json::from_value::<ReadResourceResult>(self.response.clone())
                .unwrap()
                .into(),
        )
    }
}

#[tokio::test]
async fn shared_reference_mapping_and_projection_cross_the_scoped_wire_adapter() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_resource_projection.json")).unwrap();
    for case in cases {
        let fixture = Fixture {
            response: case["response"].clone(),
            requests: Default::default(),
        };
        let requests = fixture.requests.clone();
        let (a, b) = tokio::io::duplex(65536);
        tokio::spawn(async move {
            let _ = fixture.serve(a).await.unwrap().waiting().await;
        });
        let mut hub = McpTools::default();
        hub.attach("docs", ().serve(b).await.unwrap(), Default::default())
            .await
            .unwrap();
        let registry = ScopedMcpResources::try_new(1).unwrap();
        let root = McpResourceScope::try_new(vec![]).unwrap();
        let view = registry.view(root.clone()).unwrap();
        let _registration = registry.register(root, "docs", Arc::new(hub)).unwrap();
        assert!(requests.lock().unwrap().is_empty());
        let call = ToolCall::try_call(
            "resource",
            case["tool"].as_str().unwrap(),
            case["arguments"].clone(),
        )
        .unwrap();
        let result = view.execute(&call, CancellationToken::new()).await.unwrap();
        assert_eq!(result.data(), case["response"], "{}", case["name"]);
        assert_eq!(
            result.value.as_ref(),
            Some(&case["response"]),
            "{}",
            case["name"]
        );
        assert!(result.structured_content.is_none());
        assert_eq!(
            serde_json::from_value::<kirin_core::ToolResult>(
                serde_json::to_value(&result).unwrap()
            )
            .unwrap(),
            result
        );
        let text = result.model_text.as_deref().unwrap();
        let prefix = "MCP server: docs\n";
        assert!(text.starts_with(prefix));
        let projection: Value = serde_json::from_str(text.strip_prefix(prefix).unwrap()).unwrap();
        assert_eq!(projection, case["projection"], "{}", case["name"]);
        assert_eq!(*requests.lock().unwrap(), vec![case["request"].clone()]);
    }
}
