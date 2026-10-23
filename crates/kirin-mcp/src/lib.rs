//! Official MCP SDK adapter with allowlisted tools and scoped resource access.
mod connection;
mod discovery;
mod generation;
mod http;
mod identity;
mod lifecycle;
mod quiescence;
mod reconnect;
mod reloading;
mod resources;
mod scoped_resources;
mod timeout;
mod transport;
use async_trait::async_trait;
pub use identity::McpToolIdentity;
use kirin_core::*;
pub use reconnect::ReconnectPolicy;
pub use reloading::{McpConfiguration, ReloadableMcpTools};
use rmcp::{RoleClient, model::CallToolRequestParams, service::RunningService};
pub use scoped_resources::{
    McpResourceParentBinding, McpResourceProvider, McpResourceRegistration, McpResourceRequest,
    McpResourceScope, McpServerInstructions, ScopedMcpResourceView, ScopedMcpResources,
};
use std::{collections::BTreeMap, sync::Arc};
pub use timeout::McpRequestTimeout;
use tokio_util::sync::CancellationToken;

/// Startup behavior for an admitted MCP server. Recovery always uses its
/// independently validated `ReconnectPolicy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpStartup {
    /// Await initial handshake and discovery; fail startup if either fails.
    #[default]
    Required,
    /// Await the first attempt; tolerate failure and recover in the background.
    Optional,
    /// Return without awaiting the first attempt; publish only complete discovery.
    Background,
}

/// Lifecycle negotiation for an admitted MCP connection.
/// The enum admits only supported modes, including during deserialization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpProtocol {
    /// Require the legacy initialize handshake without modern discovery.
    Legacy,
    /// Probe modern discovery, using a disposable child for stdio negotiation.
    #[default]
    Auto,
    /// Require modern discovery without a legacy fallback.
    Modern,
}

/// Unvalidated transport configuration. `connect` admits the complete set before I/O.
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
    endpoint: lifecycle::Endpoint,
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
}
impl McpTools {
    pub async fn connect(config: Vec<Connection>) -> Result<Self> {
        Self::connect_with_policy(config, ReconnectPolicy::default()).await
    }
    pub async fn connect_with_policy(
        config: Vec<Connection>,
        policy: ReconnectPolicy,
    ) -> Result<Self> {
        Self::connect_configured(config, policy, BTreeMap::new()).await
    }
    /// Override recovery by exact server namespace; other servers use defaults.
    /// Unknown namespaces reject the entire configuration before transport I/O.
    pub async fn connect_with_reconnect_policies(
        config: Vec<Connection>,
        policies: BTreeMap<String, ReconnectPolicy>,
    ) -> Result<Self> {
        Self::connect_configured(config, ReconnectPolicy::default(), policies).await
    }
    async fn connect_configured(
        config: Vec<Connection>,
        default_policy: ReconnectPolicy,
        policies: BTreeMap<String, ReconnectPolicy>,
    ) -> Result<Self> {
        Self::connect_configuration(McpConfiguration::try_with_default(
            config,
            default_policy,
            policies,
        )?)
        .await
    }
    /// Open a complete, previously admitted configuration.
    pub async fn connect_configuration(configuration: McpConfiguration) -> Result<Self> {
        Self::connect_admitted(configuration, false, None).await
    }
    async fn connect_admitted(
        configuration: McpConfiguration,
        topology_member: bool,
        tracking: Option<&quiescence::Quiescence>,
    ) -> Result<Self> {
        let mut hub = Self::default();
        if topology_member {
            hub.catalog = std::sync::Arc::new(discovery::Catalog::topology_member());
        }
        for (specification, policy, startup) in configuration.connections {
            let index = hub.clients.len();
            let client = match lifecycle::Client::try_start(
                specification.clone(),
                policy,
                startup,
                index,
                hub.catalog.clone(),
                tracking,
            )
            .await
            {
                Ok(client) => client,
                Err(error) => {
                    hub.close().await;
                    return Err(error);
                }
            };
            hub.servers.insert(
                specification.name().into(),
                Server {
                    connection: index,
                    policies: specification.policies().clone(),
                },
            );
            hub.clients.push(client);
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
        self.attach_with_timeout(prefix, client, policies, McpRequestTimeout::default())
            .await
    }
    /// Attach a service with an admitted deadline for its tools and resources.
    pub async fn attach_with_timeout<S: rmcp::Service<RoleClient> + Send + Sync + 'static>(
        &mut self,
        prefix: &str,
        client: RunningService<RoleClient, S>,
        policies: BTreeMap<String, ToolPolicy>,
        timeout: McpRequestTimeout,
    ) -> Result<()> {
        identity::validate_namespace(prefix)?;
        if self.servers.contains_key(prefix) {
            return Err(Error::Invalid("MCP namespace".into()));
        }
        for remote in policies.keys() {
            McpToolIdentity::try_new(prefix, remote)?;
        }
        let index = self.clients.len();
        let endpoint = lifecycle::Endpoint::try_new(client.peer().clone(), 0, timeout)?;
        if let Err(error) = self
            .catalog
            .synchronize(prefix, index, &endpoint, &policies, true)
            .await
        {
            let _ = client.cancel().await;
            return Err(error);
        }
        let managed = lifecycle::Client::attached(client);
        self.servers.insert(
            prefix.into(),
            Server {
                connection: index,
                policies,
            },
        );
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
                &self.catalog.endpoint(entry.connection)?,
                &entry.policies,
                false,
            )
            .await
    }
    pub async fn close(self) {
        for client in &self.clients {
            client.stop();
        }
        for client in self.clients {
            client.close().await;
        }
    }
}
#[async_trait]
impl Toolbox for McpTools {
    fn instructions(&self) -> Result<String> {
        self.catalog
            .state
            .read()
            .map_err(|_| Error::Integrity)?
            .instructions()
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let state = self.catalog.state.read().map_err(|_| Error::Integrity)?;
        let mut catalog: Vec<_> = state.routes.values().map(|r| r.spec.clone()).collect();
        if !state.servers.is_empty() {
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
            .state
            .read()
            .map_err(|_| Error::Integrity)?
            .routes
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
    let mut names: Vec<_> = names.into_iter().collect();
    // The reference prompt uses JavaScript's default string sort (UTF-16
    // code units). UTF-8 ordering differs for supplementary Unicode names.
    names.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    if names.is_empty() {
        return Ok(String::new());
    }
    let mut rendered = vec![format!(
        "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: {}.",
        serde_json::to_string(&names)?,
    )];
    // MCP_SERVERS sections share the same order. The resource-server heading
    // precedes mcp:<server> sections; their names use UTF-16 code-unit order.
    // Preserve literal bodies, omit only empty sections, and join with blank lines
    // just as SystemPrompt.renderPrompt does (no interpolation or trimming).
    for name in names {
        if let Some(body) = sections.get(name).filter(|body| !body.is_empty()) {
            rendered.push(body.clone());
        }
    }
    let text = rendered.join("\n\n");
    if text.len() > 200_000 {
        return Err(Error::Invalid("MCP combined instructions too large".into()));
    }
    Ok(text)
}
impl McpTools {
    fn checked_route(&self, expected: &ToolSpec) -> Result<Route> {
        let state = self.catalog.state.read().map_err(|_| Error::Integrity)?;
        let route = state
            .routes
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
        route.endpoint.ensure_available()?;
        let params = CallToolRequestParams::new(route.identity.raw_name().to_owned())
            .with_arguments(
                call.arguments
                    .as_object()
                    .ok_or_else(|| Error::Invalid("MCP arguments".into()))?
                    .clone(),
            );
        let result = tokio::select! { biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = tokio::time::timeout(route.endpoint.timeout.duration(), route.endpoint.peer.call_tool(params)) => result.map_err(|_| Error::Transient)?.map_err(|error|route.endpoint.error(error))?,
        };
        let result: ToolResult = serde_json::from_value(serde_json::to_value(result)?)?;
        validate_output(&route.spec, &result)?;
        Ok(result)
    }
}
