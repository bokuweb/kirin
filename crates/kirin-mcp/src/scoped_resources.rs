//! Host-bound resource scopes. Model arguments never choose the caller's scope.
use super::{McpTools, ReloadableMcpTools, identity::validate_namespace, resources};
use async_trait::async_trait;
use kirin_core::{
    Error, Result, ScopeParentBinding, ScopePath, ScopeTopology, ScopeTopologyRead, ToolCall,
    ToolResult, ToolSpec, Toolbox,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock, Weak},
};
use tokio_util::sync::CancellationToken;

/// A caller identity with default prefix ancestry. Empty is global. A privileged
/// parent binding can override ancestry without changing this identity.
/// Components are literal identifiers, never filesystem paths or model inputs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub struct McpResourceScope(ScopePath);
impl McpResourceScope {
    pub fn try_new(components: Vec<String>) -> Result<Self> {
        Ok(Self(ScopePath::try_new(components)?))
    }
    pub fn components(&self) -> &[String] {
        self.0.components()
    }
}
impl TryFrom<Vec<String>> for McpResourceScope {
    type Error = Error;
    fn try_from(value: Vec<String>) -> Result<Self> {
        Self::try_new(value)
    }
}
impl From<McpResourceScope> for Vec<String> {
    fn from(value: McpResourceScope) -> Self {
        value.0.into()
    }
}

/// Admitted resource-only call. Unknown methods and malformed arguments cannot
/// reach a provider, including through direct use of the provider adapter.
#[derive(Clone, Debug)]
pub struct McpResourceRequest {
    call: ToolCall,
}
impl McpResourceRequest {
    pub fn try_new(call: ToolCall) -> Result<Self> {
        let server = resources::checked_call(&call)?;
        validate_namespace(server)?;
        Ok(Self { call })
    }
    pub fn call(&self) -> &ToolCall {
        &self.call
    }
    pub fn server(&self) -> &str {
        self.call.arguments["server"]
            .as_str()
            .expect("admitted server")
    }
}

/// Validated literal instructions contributed by one MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerInstructions(String);
impl McpServerInstructions {
    /// Admit literal, already attributed text, with the same UTF-8 byte bound
    /// as a connected server. Empty text withdraws the server's prompt body.
    pub fn try_new(text: impl Into<String>) -> Result<Self> {
        let text = text.into();
        if text.len() > 32_768 {
            return Err(Error::Invalid("MCP server instructions too large".into()));
        }
        Ok(Self(text))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A host-owned provider. Errors are propagated; they never fall back to an
/// ancestor. Implementations must honor cancellation and bound their own work.
#[async_trait]
pub trait McpResourceProvider: Send + Sync {
    /// Read the current instruction snapshot for this exact server. Called
    /// outside registry/topology locks; must not perform resource I/O. The
    /// default preserves resource-only providers without prompt contributions.
    fn server_instructions(&self, _server: &str) -> Result<McpServerInstructions> {
        McpServerInstructions::try_new("")
    }
    async fn request(
        &self,
        request: &McpResourceRequest,
        cancel: CancellationToken,
    ) -> Result<Value>;
}
#[async_trait]
impl McpResourceProvider for McpTools {
    fn server_instructions(&self, server: &str) -> Result<McpServerInstructions> {
        validate_namespace(server)?;
        let configured = self
            .servers
            .get(server)
            .ok_or_else(|| Error::Invalid("unknown MCP resource server".into()))?;
        let state = self.catalog.state.read().map_err(|_| Error::Integrity)?;
        // Pending startup and exhausted recovery withdraw the published body,
        // while the configured resource provider remains registered. Unknown
        // namespaces (including ones removed by a reload) still fail closed.
        let text = state
            .servers
            .get(&configured.connection)
            .map_or("", |published| published.instructions.as_str());
        McpServerInstructions::try_new(text)
    }
    async fn request(
        &self,
        request: &McpResourceRequest,
        cancel: CancellationToken,
    ) -> Result<Value> {
        Ok(self.execute_resource(request.call(), cancel).await?.data())
    }
}
#[async_trait]
impl McpResourceProvider for ReloadableMcpTools {
    fn server_instructions(&self, server: &str) -> Result<McpServerInstructions> {
        self.resource_server_instructions(server)
    }
    async fn request(
        &self,
        request: &McpResourceRequest,
        cancel: CancellationToken,
    ) -> Result<Value> {
        Ok(self.execute(request.call(), cancel).await?.data())
    }
}

struct Entry {
    id: u64,
    provider: Arc<dyn McpResourceProvider>,
}
struct State {
    layers: BTreeMap<McpResourceScope, BTreeMap<String, Entry>>,
    count: usize,
    closed: bool,
}
struct Registry {
    state: RwLock<State>,
    capacity: usize,
    topology: ScopeTopology,
}

/// Bounded, dynamically owned providers. A scope view can be passed directly to
/// an engine as its Toolbox. Registration changes advance every view's cache
/// epoch, even when a provider has the same schema or is currently shadowed.
#[derive(Clone)]
pub struct ScopedMcpResources {
    registry: Arc<Registry>,
}
impl ScopedMcpResources {
    /// Admit a maximum of 1..=256 registrations across all scopes. This also
    /// bounds generated server guidance and the memory retained by the registry.
    pub fn try_new(capacity: usize) -> Result<Self> {
        Self::try_with_topology(capacity, ScopeTopology::try_new(256)?)
    }
    /// Share ancestry and publication epochs with other host adapters.
    pub fn try_with_topology(capacity: usize, topology: ScopeTopology) -> Result<Self> {
        if !(1..=256).contains(&capacity) {
            return Err(Error::Invalid("MCP resource registration capacity".into()));
        }
        Ok(Self {
            registry: Arc::new(Registry {
                state: RwLock::new(State {
                    layers: BTreeMap::new(),
                    count: 0,
                    closed: false,
                }),
                capacity,
                topology,
            }),
        })
    }
    pub fn view(&self, scope: McpResourceScope) -> Result<ScopedMcpResourceView> {
        if self
            .registry
            .state
            .read()
            .map_err(|_| Error::Integrity)?
            .closed
        {
            return Err(Error::Cancelled);
        }
        Ok(ScopedMcpResourceView {
            registry: self.registry.clone(),
            scope,
        })
    }
    /// Override a non-global scope's default prefix parent, once. Only the
    /// returned capability can rebind that identity. At most 256 bindings are
    /// retained per topology, independently of provider capacity. A shared
    /// topology may set a lower limit. Dropping the
    /// capability does not undo the link. Bindings are host-only, never tools.
    ///
    /// The host must uphold the blank-session contract before changing ancestry:
    /// do not retain a session's old-parent context and then resume it under a
    /// different parent. This resource registry cannot inspect session history.
    pub fn bind_parent(
        &self,
        scope: McpResourceScope,
        parent: McpResourceScope,
    ) -> Result<McpResourceParentBinding> {
        let mut topology = self.registry.topology.write()?;
        let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        let binding = topology.bind_parent(scope.0, parent.0)?;
        Ok(McpResourceParentBinding {
            registry: Arc::downgrade(&self.registry),
            binding,
        })
    }
    /// Duplicate names in one scope fail without changing ownership or epoch.
    /// The same name in a child shadows its ancestors until this handle is removed.
    pub fn register(
        &self,
        scope: McpResourceScope,
        server: impl Into<String>,
        provider: Arc<dyn McpResourceProvider>,
    ) -> Result<McpResourceRegistration> {
        let server = server.into();
        validate_namespace(&server)?;
        let mut topology = self.registry.topology.write()?;
        let mut state = self.registry.state.write().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        if state
            .layers
            .get(&scope)
            .is_some_and(|layer| layer.contains_key(&server))
        {
            return Err(Error::Invalid(
                "duplicate scoped MCP resource server".into(),
            ));
        }
        if state.count == self.registry.capacity {
            return Err(Error::Invalid(
                "MCP resource registration capacity exceeded".into(),
            ));
        }
        let id = topology.advance()?;
        state
            .layers
            .entry(scope.clone())
            .or_default()
            .insert(server.clone(), Entry { id, provider });
        state.count += 1;
        Ok(McpResourceRegistration {
            registry: Arc::downgrade(&self.registry),
            scope,
            server,
            id,
        })
    }
    /// Withdraw all views synchronously. Accepted operations retain their exact
    /// provider and may finish; this does not cancel an accepted network request.
    pub fn close(&self) -> Result<()> {
        let retired = {
            let mut topology = self.registry.topology.write()?;
            let mut state = self.registry.state.write().map_err(|_| Error::Integrity)?;
            if state.closed {
                return Ok(());
            }
            topology.advance()?;
            state.closed = true;
            state.count = 0;
            std::mem::take(&mut state.layers)
        };
        drop(retired);
        Ok(())
    }
}

/// Exclusive authority to rebind one scope's parent. Obtained only through a
/// successful initial bind. It neither keeps the registry alive nor undoes a
/// link on drop. A caller must honor `bind_parent`'s blank-session contract.
pub struct McpResourceParentBinding {
    registry: Weak<Registry>,
    binding: ScopeParentBinding,
}
impl McpResourceParentBinding {
    /// Atomically publish a new ancestry and cache epoch. Same-parent no-ops
    /// return false; cycles and closed registries leave the old state intact.
    pub fn rebind(&self, parent: McpResourceScope) -> Result<bool> {
        let registry = self.registry.upgrade().ok_or(Error::Cancelled)?;
        let mut topology = registry.topology.write()?;
        let state = registry.state.read().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        topology.rebind(&self.binding, parent.0)
    }
}

/// Owns one exact registration, not whichever provider later uses its name.
/// Drop unregisters synchronously; explicit disposal is idempotent.
#[must_use = "retain this handle for as long as the provider should remain registered"]
pub struct McpResourceRegistration {
    registry: Weak<Registry>,
    scope: McpResourceScope,
    server: String,
    id: u64,
}
impl McpResourceRegistration {
    pub fn dispose(&self) -> Result<bool> {
        let Some(registry) = self.registry.upgrade() else {
            return Ok(false);
        };
        let removed = {
            let mut topology = registry.topology.write()?;
            let mut state = registry.state.write().map_err(|_| Error::Integrity)?;
            let Some(layer) = state.layers.get_mut(&self.scope) else {
                return Ok(false);
            };
            if !layer
                .get(&self.server)
                .is_some_and(|entry| entry.id == self.id)
            {
                return Ok(false);
            }
            topology.advance()?;
            let removed = layer.remove(&self.server);
            if layer.is_empty() {
                state.layers.remove(&self.scope);
            }
            state.count -= 1;
            removed
        };
        // Provider destructors must never run while holding the publication lock.
        drop(removed);
        Ok(true)
    }
}
impl Drop for McpResourceRegistration {
    fn drop(&mut self) {
        let _ = self.dispose();
    }
}

/// Caller identity is bound by the host at construction and cannot be changed
/// by resource arguments. Visibility follows the current host-owned ancestry.
#[derive(Clone)]
pub struct ScopedMcpResourceView {
    registry: Arc<Registry>,
    scope: McpResourceScope,
}
impl ScopedMcpResourceView {
    fn visible<'a>(
        &self,
        state: &'a State,
        topology: &ScopeTopologyRead<'_>,
    ) -> BTreeMap<&'a str, &'a Entry> {
        let mut visible = BTreeMap::new();
        if !state.closed {
            for path in topology.chain(&self.scope.0) {
                let scope = McpResourceScope(path);
                if let Some(layer) = state.layers.get(&scope) {
                    for (name, entry) in layer {
                        visible.entry(name.as_str()).or_insert(entry);
                    }
                }
            }
        }
        visible
    }
    async fn dispatch(
        &self,
        expected: Option<&ToolSpec>,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        let request = McpResourceRequest::try_new(call.clone())?;
        if let Some(expected) = expected {
            let current = resources::catalog()?
                .into_iter()
                .find(|spec| spec.name == call.name)
                .ok_or(Error::ToolDefinitionChanged)?;
            if expected.name != call.name
                || serde_json::to_value(&current)? != serde_json::to_value(expected)?
            {
                return Err(Error::ToolDefinitionChanged);
            }
        }
        let provider = {
            let topology = self.registry.topology.read()?;
            let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
            if state.closed {
                return Err(if expected.is_some() {
                    Error::ToolDefinitionChanged
                } else {
                    Error::Cancelled
                });
            }
            self.visible(&state, &topology)
                .get(request.server())
                .map(|entry| entry.provider.clone())
                .ok_or_else(|| {
                    if expected.is_some() {
                        Error::ToolDefinitionChanged
                    } else {
                        Error::Invalid("MCP resource server unavailable in scope".into())
                    }
                })?
        };
        let value = tokio::select! { biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = provider.request(&request, cancel.clone()) => result?,
        };
        resources::project_result(request.server(), value)
    }
}
#[async_trait]
impl Toolbox for ScopedMcpResourceView {
    fn cache_epoch(&self) -> Result<u64> {
        let topology = self.registry.topology.read()?;
        let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        Ok(topology.revision())
    }
    fn instructions(&self) -> Result<String> {
        let visible: BTreeMap<_, _> = {
            let topology = self.registry.topology.read()?;
            let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
            self.visible(&state, &topology)
                .into_iter()
                .map(|(name, entry)| (name.to_owned(), entry.provider.clone()))
                .collect()
        };
        let mut sections = BTreeMap::new();
        let mut bytes = 0;
        for (name, provider) in &visible {
            let text = provider.server_instructions(name)?;
            bytes += text.as_str().len();
            if bytes > 190_000 {
                return Err(Error::Invalid("MCP combined instructions too large".into()));
            }
            if !text.as_str().is_empty() {
                sections.insert(name.clone(), text.0);
            }
        }
        super::instructions_for(visible.keys().map(String::as_str), &sections)
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let topology = self.registry.topology.read()?;
        let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
        if self.visible(&state, &topology).is_empty() {
            Ok(vec![])
        } else {
            resources::catalog()
        }
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        let current = self
            .catalog()
            .await?
            .into_iter()
            .find(|spec| spec.name == expected.name)
            .ok_or(Error::ToolDefinitionChanged)?;
        if serde_json::to_value(current)? != serde_json::to_value(expected)? {
            return Err(Error::ToolDefinitionChanged);
        }
        Ok(())
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        self.dispatch(Some(expected), call, cancel).await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        self.dispatch(None, call, cancel).await
    }
}
