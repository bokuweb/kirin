//! Host-bound resource scopes. Model arguments never choose the caller's scope.
use super::{McpTools, ReloadableMcpTools, identity::validate_namespace, resources};
use async_trait::async_trait;
use kirin_core::{Error, Result, ToolCall, ToolResult, ToolSpec, Toolbox};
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
pub struct McpResourceScope(Vec<String>);
impl McpResourceScope {
    pub fn try_new(components: Vec<String>) -> Result<Self> {
        if components.len() > 32
            || components
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 128 || s.chars().any(char::is_control))
        {
            return Err(Error::Invalid("MCP resource scope".into()));
        }
        Ok(Self(components))
    }
    pub fn components(&self) -> &[String] {
        &self.0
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
        value.0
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

/// A host-owned provider. Errors are propagated; they never fall back to an
/// ancestor. Implementations must honor cancellation and bound their own work.
#[async_trait]
pub trait McpResourceProvider: Send + Sync {
    async fn request(
        &self,
        request: &McpResourceRequest,
        cancel: CancellationToken,
    ) -> Result<Value>;
}
#[async_trait]
impl McpResourceProvider for McpTools {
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
    parents: BTreeMap<McpResourceScope, McpResourceScope>,
    revision: u64,
    count: usize,
    closed: bool,
}
impl State {
    fn chain<'a>(
        &'a self,
        scope: &McpResourceScope,
    ) -> impl Iterator<Item = McpResourceScope> + 'a {
        std::iter::successors(Some(scope.clone()), |cursor| {
            if cursor.0.is_empty() {
                return None;
            }
            Some(self.parents.get(cursor).cloned().unwrap_or_else(|| {
                let mut parent = cursor.clone();
                parent.0.pop();
                parent
            }))
        })
    }
    fn check_parent(&self, scope: &McpResourceScope, parent: &McpResourceScope) -> Result<()> {
        if scope.0.is_empty() || self.chain(parent).any(|ancestor| &ancestor == scope) {
            return Err(Error::Invalid(
                "MCP resource parent cycle or global scope".into(),
            ));
        }
        Ok(())
    }
}
struct Registry {
    state: RwLock<State>,
    capacity: usize,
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
        if !(1..=256).contains(&capacity) {
            return Err(Error::Invalid("MCP resource registration capacity".into()));
        }
        Ok(Self {
            registry: Arc::new(Registry {
                state: RwLock::new(State {
                    layers: BTreeMap::new(),
                    parents: BTreeMap::new(),
                    revision: 0,
                    count: 0,
                    closed: false,
                }),
                capacity,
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
    /// retained per registry, independently of provider capacity. Dropping the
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
        let mut state = self.registry.state.write().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        if state.parents.contains_key(&scope) {
            return Err(Error::Invalid("MCP resource scope already bound".into()));
        }
        state.check_parent(&scope, &parent)?;
        if state.parents.len() == 256 {
            return Err(Error::Invalid(
                "MCP resource parent binding capacity exceeded".into(),
            ));
        }
        let revision = state.revision.checked_add(1).ok_or(Error::Integrity)?;
        state.parents.insert(scope.clone(), parent);
        state.revision = revision;
        Ok(McpResourceParentBinding {
            registry: Arc::downgrade(&self.registry),
            scope,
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
        let id = state.revision.checked_add(1).ok_or(Error::Integrity)?;
        state
            .layers
            .entry(scope.clone())
            .or_default()
            .insert(server.clone(), Entry { id, provider });
        state.count += 1;
        state.revision = id;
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
            let mut state = self.registry.state.write().map_err(|_| Error::Integrity)?;
            state.closed = true;
            state.count = 0;
            state.parents.clear();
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
    scope: McpResourceScope,
}
impl McpResourceParentBinding {
    /// Atomically publish a new ancestry and cache epoch. Same-parent no-ops
    /// return false; cycles and closed registries leave the old state intact.
    pub fn rebind(&self, parent: McpResourceScope) -> Result<bool> {
        let registry = self.registry.upgrade().ok_or(Error::Cancelled)?;
        let mut state = registry.state.write().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        let current = state.parents.get(&self.scope).ok_or(Error::Integrity)?;
        if current == &parent {
            return Ok(false);
        }
        state.check_parent(&self.scope, &parent)?;
        let revision = state.revision.checked_add(1).ok_or(Error::Integrity)?;
        state.parents.insert(self.scope.clone(), parent);
        state.revision = revision;
        Ok(true)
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
            let removed = layer.remove(&self.server);
            if layer.is_empty() {
                state.layers.remove(&self.scope);
            }
            state.count -= 1;
            if let Some(next) = state.revision.checked_add(1) {
                state.revision = next;
            } else {
                state.closed = true;
            }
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
    fn visible<'a>(&self, state: &'a State) -> BTreeMap<&'a str, &'a Entry> {
        let mut visible = BTreeMap::new();
        if !state.closed {
            for scope in state.chain(&self.scope) {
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
            let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
            if state.closed {
                return Err(if expected.is_some() {
                    Error::ToolDefinitionChanged
                } else {
                    Error::Cancelled
                });
            }
            self.visible(&state)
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
        let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        Ok(state.revision)
    }
    fn instructions(&self) -> Result<String> {
        let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
        super::instructions_for(self.visible(&state).keys().copied(), &BTreeMap::new())
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let state = self.registry.state.read().map_err(|_| Error::Integrity)?;
        if self.visible(&state).is_empty() {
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
