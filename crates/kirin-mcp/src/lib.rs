//! Official MCP SDK adapter with allowlisted tools and scoped resource access.
mod discovery;
mod identity;
mod lifecycle;
mod resources;
use async_trait::async_trait;
pub use identity::McpToolIdentity;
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
use std::{collections::BTreeMap, sync::Arc, time::Duration};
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
#[derive(Clone)]
struct Route {
    connection: usize,
    identity: McpToolIdentity,
    spec: ToolSpec,
}
struct Server {
    connection: usize,
    policies: BTreeMap<String, ToolPolicy>,
}
#[derive(Default)]
pub struct McpTools {
    clients: Vec<lifecycle::Client>,
    catalog: Arc<discovery::Catalog>,
    servers: BTreeMap<String, Server>,
    instructions: BTreeMap<String, String>,
}
impl McpTools {
    pub async fn connect(config: Vec<Connection>) -> Result<Self> {
        let mut hub = Self::default();
        for connection in config {
            let prefix = match &connection {
                Connection::Stdio { name, .. } | Connection::Http { name, .. } => name,
            };
            identity::validate_namespace(prefix)?;
            let (handler, changes) = lifecycle::CatalogClient::new();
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
                    let client =
                        tokio::time::timeout(Duration::from_secs(15), handler.serve(transport))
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
                    let client =
                        tokio::time::timeout(Duration::from_secs(15), handler.serve(transport))
                            .await
                            .map_err(|_| Error::Transient)?
                            .map_err(|_| Error::Adapter("MCP initialize failed".into()))?;
                    (name, tools, client)
                }
            };
            hub.attach_client(&name, client, tools, Some(changes))
                .await?;
        }
        Ok(hub)
    }
    /// Attach a caller-owned service without replacing its notification handler.
    /// Call `refresh` when that handler observes a tool-list change.
    pub async fn attach<S: rmcp::Service<RoleClient> + Send + Sync + 'static>(
        &mut self,
        prefix: &str,
        client: RunningService<RoleClient, S>,
        policies: BTreeMap<String, ToolPolicy>,
    ) -> Result<()> {
        self.attach_client(prefix, client, policies, None).await
    }
    async fn attach_client<S: rmcp::Service<RoleClient> + Send + Sync + 'static>(
        &mut self,
        prefix: &str,
        client: RunningService<RoleClient, S>,
        policies: BTreeMap<String, ToolPolicy>,
        changes: Option<tokio::sync::watch::Receiver<()>>,
    ) -> Result<()> {
        identity::validate_namespace(prefix)?;
        if self.servers.contains_key(prefix) {
            return Err(Error::Invalid("MCP namespace".into()));
        }
        for remote in policies.keys() {
            McpToolIdentity::try_new(prefix, remote)?;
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
        let mut names: Vec<_> = self.servers.keys().map(String::as_str).collect();
        names.push(prefix);
        names.sort_unstable();
        // Include the escaped server list and separators before committing tools.
        instructions_for(names, &proposed_instructions)?;
        let index = self.clients.len();
        self.catalog
            .synchronize(prefix, index, client.peer(), &policies, true)
            .await?;
        let managed = lifecycle::Client::new(
            client,
            changes,
            prefix.to_owned(),
            index,
            policies.clone(),
            self.catalog.clone(),
        );
        self.servers.insert(
            prefix.into(),
            Server {
                connection: index,
                policies,
            },
        );
        self.instructions = proposed_instructions;
        self.clients.push(managed);
        Ok(())
    }
    /// Atomically replace one server's tools. Failure preserves its last good generation.
    pub async fn refresh(&self, server: &str) -> Result<()> {
        let entry = self
            .servers
            .get(server)
            .ok_or_else(|| Error::Invalid("unknown MCP server".into()))?;
        self.catalog
            .synchronize(
                server,
                entry.connection,
                self.clients[entry.connection].peer(),
                &entry.policies,
                false,
            )
            .await
    }
    pub async fn close(self) {
        for client in self.clients {
            client.close().await;
        }
    }
}
#[async_trait]
impl Toolbox for McpTools {
    fn instructions(&self) -> Result<String> {
        instructions_for(self.servers.keys().map(String::as_str), &self.instructions)
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut catalog: Vec<_> = self
            .catalog
            .routes
            .read()
            .map_err(|_| Error::Integrity)?
            .values()
            .map(|r| r.spec.clone())
            .collect();
        if !self.servers.is_empty() {
            catalog.extend(resources::catalog()?);
        }
        canonical_catalog(catalog)
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        if resources::is_resource_tool(&expected.name) {
            let current = self
                .catalog()
                .await?
                .into_iter()
                .find(|spec| spec.name == expected.name)
                .ok_or(Error::ToolDefinitionChanged)?;
            if serde_json::to_value(current)? != serde_json::to_value(expected)? {
                return Err(Error::ToolDefinitionChanged);
            }
        } else {
            self.checked_route(expected)?;
        }
        Ok(())
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        if expected.name != call.name {
            return Err(Error::ToolDefinitionChanged);
        }
        if resources::is_resource_tool(&call.name) {
            self.check_definition(expected).await?;
            return self.execute_resource(call, cancel).await;
        }
        // Clone the route and compare the complete definition under the same lock.
        // Once selected it is an in-flight call; a later sync cannot retarget it.
        let route = self.checked_route(expected)?;
        self.execute_route(route, call, cancel).await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        if resources::is_resource_tool(&call.name) {
            return self.execute_resource(call, cancel).await;
        }
        let route = self
            .catalog
            .routes
            .read()
            .map_err(|_| Error::Integrity)?
            .get(&call.name)
            .cloned()
            .ok_or_else(|| Error::Invalid("MCP tool not allowed".into()))?;
        self.execute_route(route, call, cancel).await
    }
}

fn instructions_for<'a>(
    names: impl IntoIterator<Item = &'a str>,
    sections: &BTreeMap<String, String>,
) -> Result<String> {
    let names: Vec<_> = names.into_iter().collect();
    if names.is_empty() {
        return Ok(String::new());
    }
    let text = format!(
        "MCP resource servers: {}. Use list_mcp_resources, list_mcp_resource_templates or read_mcp_resource with an explicit server argument.\n{}",
        serde_json::to_string(&names)?,
        sections
            .values()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n")
    );
    if text.len() > 200_000 {
        return Err(Error::Invalid("MCP combined instructions too large".into()));
    }
    Ok(text)
}
impl McpTools {
    fn checked_route(&self, expected: &ToolSpec) -> Result<Route> {
        let routes = self.catalog.routes.read().map_err(|_| Error::Integrity)?;
        let route = routes
            .get(&expected.name)
            .ok_or(Error::ToolDefinitionChanged)?;
        if serde_json::to_value(&route.spec)? != serde_json::to_value(expected)? {
            return Err(Error::ToolDefinitionChanged);
        }
        Ok(route.clone())
    }
    async fn execute_route(
        &self,
        route: Route,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        validate_arguments(&route.spec, &call.arguments)?;
        let params = CallToolRequestParams::new(route.identity.raw_name().to_owned())
            .with_arguments(
                call.arguments
                    .as_object()
                    .ok_or_else(|| Error::Invalid("MCP arguments".into()))?
                    .clone(),
            );
        let result = tokio::select! {biased;_=cancel.cancelled()=>return Err(Error::Cancelled),r=tokio::time::timeout(Duration::from_secs(60),self.clients[route.connection].peer().call_tool(params))=>r.map_err(|_|Error::Transient)?.map_err(|_|Error::Adapter("MCP call failed".into()))?};
        let result: ToolResult = serde_json::from_value(serde_json::to_value(result)?)?;
        validate_output(&route.spec, &result)?;
        Ok(result)
    }
}
