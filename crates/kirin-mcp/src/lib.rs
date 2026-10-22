//! Official MCP SDK adapter with allowlisted tools and scoped resource access.
mod resources;
use async_trait::async_trait;
use kirin_core::*;
use rmcp::{
    RoleClient, ServiceExt,
    model::CallToolRequestParams,
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use std::{collections::BTreeMap, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(serde::Deserialize, serde::Serialize, Clone)]
#[serde(tag = "transport", rename_all = "snake_case", deny_unknown_fields)]
pub enum Connection {
    Stdio {
        name: String,
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        tools: BTreeMap<String, ToolPolicy>,
    },
    Http {
        name: String,
        url: String,
        #[serde(default)]
        bearer_env: Option<String>,
        tools: BTreeMap<String, ToolPolicy>,
    },
}
struct Route {
    connection: usize,
    remote: String,
    spec: ToolSpec,
}
#[derive(Default)]
pub struct McpTools {
    clients: Vec<RunningService<RoleClient, ()>>,
    routes: BTreeMap<String, Route>,
    servers: BTreeMap<String, usize>,
    instructions: BTreeMap<String, String>,
}
impl McpTools {
    pub async fn connect(config: Vec<Connection>) -> Result<Self> {
        let mut hub = Self::default();
        for connection in config {
            let prefix = match &connection {
                Connection::Stdio { name, .. } | Connection::Http { name, .. } => name,
            };
            if !valid_tool_name(prefix) || prefix.len() > 32 {
                return Err(Error::Invalid("MCP namespace".into()));
            }
            let (name, tools, client) = match connection {
                Connection::Stdio {
                    name,
                    command,
                    args,
                    env,
                    tools,
                } => {
                    if command.is_empty() {
                        return Err(Error::Invalid("empty MCP command".into()));
                    }
                    let mut cmd = tokio::process::Command::new(command);
                    cmd.args(args).env_clear().envs(env).kill_on_drop(true);
                    let transport = TokioChildProcess::new(cmd)
                        .map_err(|_| Error::Adapter("MCP process launch failed".into()))?;
                    let client = tokio::time::timeout(Duration::from_secs(15), ().serve(transport))
                        .await
                        .map_err(|_| Error::Transient)?
                        .map_err(|_| Error::Adapter("MCP initialize failed".into()))?;
                    (name, tools, client)
                }
                Connection::Http {
                    name,
                    url,
                    bearer_env,
                    tools,
                } => {
                    let parsed =
                        reqwest::Url::parse(&url).map_err(|_| Error::Invalid("MCP URL".into()))?;
                    if !matches!(parsed.scheme(), "http" | "https")
                        || !parsed.username().is_empty()
                        || parsed.password().is_some()
                    {
                        return Err(Error::Invalid("MCP URL".into()));
                    }
                    let mut config = StreamableHttpClientTransportConfig::with_uri(url);
                    // Replaying a failed mutation during transparent session recovery is unsafe.
                    config.reinit_on_expired_session = false;
                    config.max_sse_event_size = 2_000_000;
                    if let Some(key) = bearer_env {
                        config = config.auth_header(std::env::var(key).map_err(|_| {
                            Error::Invalid("missing MCP bearer environment variable".into())
                        })?);
                    }
                    let http = reqwest::Client::builder()
                        .connect_timeout(Duration::from_secs(10))
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .map_err(|_| Error::Adapter("HTTP client".into()))?;
                    let transport = StreamableHttpClientTransport::with_client(http, config);
                    let client = tokio::time::timeout(Duration::from_secs(15), ().serve(transport))
                        .await
                        .map_err(|_| Error::Transient)?
                        .map_err(|_| Error::Adapter("MCP initialize failed".into()))?;
                    (name, tools, client)
                }
            };
            hub.attach(&name, client, tools).await?;
        }
        Ok(hub)
    }
    pub async fn attach(
        &mut self,
        prefix: &str,
        client: RunningService<RoleClient, ()>,
        policies: BTreeMap<String, ToolPolicy>,
    ) -> Result<()> {
        if !valid_tool_name(prefix) || prefix.len() > 32 || self.servers.contains_key(prefix) {
            return Err(Error::Invalid("MCP namespace".into()));
        }
        let instructions = client
            .peer_info()
            .and_then(|info| info.instructions.clone())
            .unwrap_or_default();
        let section = format!("MCP server {prefix}:\n{instructions}\n");
        if section.len() > 32_768 || self.servers.len() >= 128 {
            return Err(Error::Invalid(
                "MCP instructions or server count exceeds limit".into(),
            ));
        }
        let mut proposed_instructions = self.instructions.clone();
        if !instructions.trim().is_empty() {
            proposed_instructions.insert(prefix.into(), section);
        }
        if proposed_instructions
            .values()
            .map(String::len)
            .sum::<usize>()
            > 190_000
        {
            return Err(Error::Invalid("MCP instructions too large".into()));
        }
        let advertised = if policies.is_empty() {
            Vec::new()
        } else {
            tokio::time::timeout(Duration::from_secs(10), client.list_all_tools())
                .await
                .map_err(|_| Error::Transient)?
                .map_err(|_| Error::Adapter("MCP catalog failed".into()))?
        };
        if advertised.len() > 2048 {
            return Err(Error::Invalid("MCP catalog too large".into()));
        }
        let mut routes = BTreeMap::new();
        for (remote, policy) in policies {
            let tool = advertised
                .iter()
                .find(|t| t.name == remote)
                .ok_or_else(|| {
                    Error::Invalid(format!("configured MCP tool missing: {prefix}__{remote}"))
                })?;
            let name = format!("{prefix}__{remote}");
            if !valid_tool_name(&name) || self.routes.contains_key(&name) {
                return Err(Error::Invalid("MCP tool name collision".into()));
            }
            let spec = ToolSpec::try_new(ToolSpecData {
                name: name.clone(),
                description: tool.description.as_deref().unwrap_or_default().into(),
                input_schema: serde_json::to_value(&tool.input_schema)?,
                output_schema: tool
                    .output_schema
                    .as_ref()
                    .map(serde_json::to_value)
                    .transpose()?,
                policy,
                local: false,
            })?;
            routes.insert(
                name,
                Route {
                    connection: self.clients.len(),
                    remote,
                    spec,
                },
            );
        }
        canonical_catalog(
            self.routes
                .values()
                .chain(routes.values())
                .map(|route| route.spec.clone())
                .collect(),
        )?;
        self.routes.extend(routes);
        self.servers.insert(prefix.into(), self.clients.len());
        self.instructions = proposed_instructions;
        self.clients.push(client);
        Ok(())
    }
    pub async fn close(self) {
        for client in self.clients {
            let _ = client.cancel().await;
        }
    }
}
#[async_trait]
impl Toolbox for McpTools {
    fn instructions(&self) -> Result<String> {
        if self.servers.is_empty() {
            return Ok(String::new());
        }
        let names: Vec<_> = self.servers.keys().collect();
        Ok(format!(
            "MCP resource servers: {}. Use list_mcp_resources, list_mcp_resource_templates or read_mcp_resource with an explicit server argument.\n{}",
            serde_json::to_string(&names)?,
            self.instructions
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        ))
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut catalog: Vec<_> = self.routes.values().map(|r| r.spec.clone()).collect();
        if !self.servers.is_empty() {
            catalog.extend(resources::catalog()?);
        }
        canonical_catalog(catalog)
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        if resources::is_resource_tool(&call.name) {
            return self.execute_resource(call, cancel).await;
        }
        let route = self
            .routes
            .get(&call.name)
            .ok_or_else(|| Error::Invalid("MCP tool not allowed".into()))?;
        validate_arguments(&route.spec, &call.arguments)?;
        let params = CallToolRequestParams::new(route.remote.clone()).with_arguments(
            call.arguments
                .as_object()
                .ok_or_else(|| Error::Invalid("MCP arguments".into()))?
                .clone(),
        );
        let result = tokio::select! {biased;_=cancel.cancelled()=>return Err(Error::Cancelled),r=tokio::time::timeout(Duration::from_secs(60),self.clients[route.connection].call_tool(params))=>r.map_err(|_|Error::Transient)?.map_err(|_|Error::Adapter("MCP call failed".into()))?};
        let result: ToolResult = serde_json::from_value(serde_json::to_value(result)?)?;
        validate_output(&route.spec, &result)?;
        Ok(result)
    }
}
