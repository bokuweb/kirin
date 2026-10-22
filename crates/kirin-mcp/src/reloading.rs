//! Explicit whole-configuration replacement with operation-scoped generations.
use super::{Connection, McpTools, ReconnectPolicy, connection::ConnectionSpec};
use async_trait::async_trait;
use kirin_core::{Error, Result, ToolCall, ToolResult, ToolSpec, Toolbox};
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Immutable admitted configuration. Transport fields, namespaces, allowlists
/// and recovery overrides are checked together before any connection is opened.
/// Bearer environment values are captured at admission; construct a fresh value
/// to pick up a credential change. This type omits Debug and serialization.
#[derive(Clone)]
pub struct McpConfiguration {
    pub(super) connections: Vec<(ConnectionSpec, ReconnectPolicy)>,
}
impl McpConfiguration {
    pub fn try_new(
        connections: Vec<Connection>,
        policies: BTreeMap<String, ReconnectPolicy>,
    ) -> Result<Self> {
        Self::try_with_default(connections, ReconnectPolicy::default(), policies)
    }
    pub(super) fn try_with_default(
        connections: Vec<Connection>,
        default_policy: ReconnectPolicy,
        mut policies: BTreeMap<String, ReconnectPolicy>,
    ) -> Result<Self> {
        let specifications = ConnectionSpec::try_all(connections)?;
        if policies
            .keys()
            .any(|name| !specifications.iter().any(|spec| spec.name() == name))
        {
            return Err(Error::Invalid("unknown MCP reconnect namespace".into()));
        }
        Ok(Self {
            connections: specifications
                .into_iter()
                .map(|spec| {
                    let policy = policies
                        .remove(spec.name())
                        .unwrap_or_else(|| default_policy.clone());
                    (spec, policy)
                })
                .collect(),
        })
    }
}

struct State {
    revision: u64,
    current: Option<Arc<McpTools>>,
}

/// Share as an `Arc<dyn Toolbox>` with an engine while the host explicitly
/// reloads its configuration. Preparation never holds the publication lock.
/// Each operation retains one exact hub: an in-flight call finishes on its
/// original transport even after replacement. Idle retired hubs stop recovery
/// and begin transport teardown when their final operation releases them.
pub struct ReloadableMcpTools {
    state: RwLock<State>,
    reload: Mutex<()>,
    closed: CancellationToken,
}
impl ReloadableMcpTools {
    pub async fn connect(
        configuration: McpConfiguration,
        cancel: CancellationToken,
    ) -> Result<Self> {
        let closed = CancellationToken::new();
        let hub = Self::prepare(configuration, &cancel, &closed).await?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(Self {
            state: RwLock::new(State {
                revision: 0,
                current: Some(Arc::new(hub)),
            }),
            reload: Mutex::new(()),
            closed,
        })
    }
    /// Replace the entire set, including unchanged entries, after all initial
    /// handshakes and discovery succeed. Failure or cancellation before publication
    /// leaves the previous hub and revision intact. Concurrent reloads serialize.
    /// Dropping this future never publishes a partially prepared hub.
    pub async fn reload(
        &self,
        configuration: McpConfiguration,
        cancel: CancellationToken,
    ) -> Result<u64> {
        let _gate = tokio::select! { biased;
            _ = self.closed.cancelled() => return Err(Error::Cancelled),
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            guard = self.reload.lock() => guard,
        };
        let revision = {
            let state = self.state.read().map_err(|_| Error::Integrity)?;
            if state.current.is_none() {
                return Err(Error::Cancelled);
            }
            state.revision.checked_add(1).ok_or(Error::Integrity)?
        };
        let hub = Self::prepare(configuration, &cancel, &self.closed).await?;
        let previous = {
            let mut state = self.state.write().map_err(|_| Error::Integrity)?;
            if cancel.is_cancelled() || self.closed.is_cancelled() || state.current.is_none() {
                return Err(Error::Cancelled);
            }
            let previous = state.current.replace(Arc::new(hub));
            state.revision = revision;
            previous
        };
        // Adapter teardown must never run while holding the publication lock.
        drop(previous);
        Ok(revision)
    }
    pub fn revision(&self) -> Result<u64> {
        Ok(self.state.read().map_err(|_| Error::Integrity)?.revision)
    }
    /// Permanently stop admitting new operations/reloads. Existing operations
    /// retain their exact hub and may finish or honor their own cancellation.
    /// This does not wait for transport teardown or cancel an accepted mutation.
    pub fn close(&self) -> Result<()> {
        self.closed.cancel();
        let previous = self
            .state
            .write()
            .map_err(|_| Error::Integrity)?
            .current
            .take();
        drop(previous);
        Ok(())
    }
    fn snapshot(&self) -> Result<Arc<McpTools>> {
        self.state
            .read()
            .map_err(|_| Error::Integrity)?
            .current
            .clone()
            .ok_or(Error::Cancelled)
    }
    async fn prepare(
        configuration: McpConfiguration,
        cancel: &CancellationToken,
        closed: &CancellationToken,
    ) -> Result<McpTools> {
        tokio::select! { biased;
            _ = closed.cancelled() => Err(Error::Cancelled),
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = McpTools::connect_configuration(configuration) => result,
        }
    }
}
#[async_trait]
impl Toolbox for ReloadableMcpTools {
    fn cache_epoch(&self) -> Result<u64> {
        let state = self.state.read().map_err(|_| Error::Integrity)?;
        state.current.as_ref().ok_or(Error::Cancelled)?;
        Ok(state.revision)
    }
    fn instructions(&self) -> Result<String> {
        self.snapshot()?.instructions()
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        self.snapshot()?.catalog().await
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        self.snapshot()?.check_definition(expected).await
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        self.snapshot()?
            .execute_checked(expected, call, cancel)
            .await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        self.snapshot()?.execute(call, cancel).await
    }
}
