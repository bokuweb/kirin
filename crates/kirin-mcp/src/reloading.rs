//! Atomic full and differential configuration replacement.
use super::{
    Connection, McpProtocol, McpRequestTimeout, McpStartup, ReconnectPolicy,
    connection::ConnectionSpec, generation::Generation,
};
use async_trait::async_trait;
use kirin_core::{Error, Result, ToolCall, ToolResult, ToolSpec, Toolbox};
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Immutable admitted configuration. Transport fields, namespaces, allowlists
/// and recovery/startup overrides are checked together before any connection is opened.
/// Bearer environment values are captured at admission; construct a fresh value
/// to pick up a credential change. This type omits Debug and serialization.
#[derive(Clone)]
pub struct McpConfiguration {
    pub(super) connections: Vec<(ConnectionSpec, ReconnectPolicy, McpStartup)>,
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
        policies: BTreeMap<String, ReconnectPolicy>,
    ) -> Result<Self> {
        Self::admit(
            connections,
            default_policy,
            policies,
            BTreeMap::new(),
            BTreeMap::new(),
        )
    }
    /// Choose startup behavior by exact namespace. Unspecified servers are
    /// required. Unknown namespaces reject the whole set before transport I/O.
    pub fn try_with_startup(
        connections: Vec<Connection>,
        policies: BTreeMap<String, ReconnectPolicy>,
        startup: BTreeMap<String, McpStartup>,
    ) -> Result<Self> {
        Self::try_with_timeouts(connections, policies, startup, BTreeMap::new())
    }
    /// Choose request deadlines by exact namespace. Tools and whole resource
    /// operations (including pagination) default to 60 seconds. Unknown overrides
    /// reject the complete set before I/O. Discovery/startup retain their own bounds.
    pub fn try_with_timeouts(
        connections: Vec<Connection>,
        policies: BTreeMap<String, ReconnectPolicy>,
        startup: BTreeMap<String, McpStartup>,
        timeouts: BTreeMap<String, McpRequestTimeout>,
    ) -> Result<Self> {
        Self::admit(
            connections,
            ReconnectPolicy::default(),
            policies,
            startup,
            timeouts,
        )
    }
    /// Select lifecycle negotiation by exact namespace. Unspecified servers keep
    /// their current mode (initially auto). Unknown namespaces reject before I/O.
    pub fn try_with_protocols(mut self, protocols: BTreeMap<String, McpProtocol>) -> Result<Self> {
        if protocols.keys().any(|name| {
            !self
                .connections
                .iter()
                .any(|(spec, _, _)| spec.name() == name)
        }) {
            return Err(Error::Invalid("unknown MCP protocol namespace".into()));
        }
        for (spec, _, _) in &mut self.connections {
            if let Some(protocol) = protocols.get(spec.name()) {
                *spec = spec.clone().with_protocol(*protocol);
            }
        }
        Ok(self)
    }
    fn admit(
        connections: Vec<Connection>,
        default_policy: ReconnectPolicy,
        mut policies: BTreeMap<String, ReconnectPolicy>,
        mut startup: BTreeMap<String, McpStartup>,
        mut timeouts: BTreeMap<String, McpRequestTimeout>,
    ) -> Result<Self> {
        let specifications = ConnectionSpec::try_all(connections)?;
        if policies
            .keys()
            .any(|name| !specifications.iter().any(|spec| spec.name() == name))
        {
            return Err(Error::Invalid("unknown MCP reconnect namespace".into()));
        }
        if startup
            .keys()
            .any(|name| !specifications.iter().any(|spec| spec.name() == name))
        {
            return Err(Error::Invalid("unknown MCP startup namespace".into()));
        }
        if timeouts
            .keys()
            .any(|name| !specifications.iter().any(|spec| spec.name() == name))
        {
            return Err(Error::Invalid("unknown MCP timeout namespace".into()));
        }
        Ok(Self {
            connections: specifications
                .into_iter()
                .map(|spec| {
                    let policy = policies
                        .remove(spec.name())
                        .unwrap_or_else(|| default_policy.clone());
                    let mode = startup.remove(spec.name()).unwrap_or_default();
                    let timeout = timeouts.remove(spec.name()).unwrap_or_default();
                    (spec.with_timeout(timeout), policy, mode)
                })
                .collect(),
        })
    }
}

struct State {
    revision: u64,
    current: Option<Arc<Generation>>,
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
    tracking: super::quiescence::Quiescence,
}
impl ReloadableMcpTools {
    pub async fn connect(
        configuration: McpConfiguration,
        cancel: CancellationToken,
    ) -> Result<Self> {
        let closed = CancellationToken::new();
        let tracking = super::quiescence::Quiescence::try_new()?;
        let hub = Self::prepare(configuration, None, &cancel, &closed, &tracking).await?;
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
            tracking,
        })
    }
    /// Replace the entire set, including unchanged entries, after all required
    /// handshakes and discovery succeed. Optional/background entries follow
    /// their admitted startup policy. Failure or cancellation before publication
    /// leaves the previous hub and revision intact. Concurrent reloads serialize.
    /// Dropping this future never publishes a partially prepared hub.
    pub async fn reload(
        &self,
        configuration: McpConfiguration,
        cancel: CancellationToken,
    ) -> Result<u64> {
        self.replace(configuration, cancel, false).await
    }
    /// Atomically apply only changed or added entries. Equality includes the
    /// admitted transport, captured credentials, allowlist, recovery/startup policies and request deadline.
    /// Unchanged entries retain their supervisors, including recovery state.
    /// An identical set (regardless of order) preserves the revision/cache epoch.
    /// Removed entries retire after operations using their generation finish.
    pub async fn reload_changed(
        &self,
        configuration: McpConfiguration,
        cancel: CancellationToken,
    ) -> Result<u64> {
        self.replace(configuration, cancel, true).await
    }
    async fn replace(
        &self,
        configuration: McpConfiguration,
        cancel: CancellationToken,
        differential: bool,
    ) -> Result<u64> {
        let _gate = tokio::select! { biased;
            _ = self.closed.cancelled() => return Err(Error::Cancelled),
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            guard = self.reload.lock() => guard,
        };
        let (revision, current) = {
            let state = self.state.read().map_err(|_| Error::Integrity)?;
            let current = state.current.clone().ok_or(Error::Cancelled)?;
            if differential && current.matches(&configuration) {
                if cancel.is_cancelled() || self.closed.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                return Ok(state.revision);
            }
            (
                state.revision.checked_add(1).ok_or(Error::Integrity)?,
                current,
            )
        };
        let hub = Self::prepare(
            configuration,
            differential.then_some(current.as_ref()),
            &cancel,
            &self.closed,
            &self.tracking,
        )
        .await?;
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
    /// Close admission and join current, retired and partially initialized
    /// connections. Accepted requests keep their exact provider until completion.
    /// Dropping a waiter leaves cleanup owned; repeated callers join it again.
    /// Failed or executor-interrupted teardown is a stable Integrity error.
    pub async fn shutdown(&self) -> Result<()> {
        self.close()?;
        // Preparation must leave before observing an empty completion set.
        let _gate = self.reload.lock().await;
        self.tracking.wait().await
    }
    fn snapshot(&self) -> Result<Arc<Generation>> {
        self.state
            .read()
            .map_err(|_| Error::Integrity)?
            .current
            .clone()
            .ok_or(Error::Cancelled)
    }
    pub(super) fn resource_server_instructions(
        &self,
        server: &str,
    ) -> Result<super::McpServerInstructions> {
        super::McpResourceProvider::server_instructions(self.snapshot()?.view()?.as_ref(), server)
    }
    async fn prepare(
        configuration: McpConfiguration,
        previous: Option<&Generation>,
        cancel: &CancellationToken,
        closed: &CancellationToken,
        tracking: &super::quiescence::Quiescence,
    ) -> Result<Generation> {
        tokio::select! { biased;
            _ = closed.cancelled() => Err(Error::Cancelled),
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = Generation::prepare(configuration, previous, tracking) => result,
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
        self.snapshot()?.view()?.instructions()
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let generation = self.snapshot()?;
        generation.view()?.catalog().await
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        let generation = self.snapshot()?;
        generation.view()?.check_definition(expected).await
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        let generation = self.snapshot()?;
        generation
            .view()?
            .execute_checked(expected, call, cancel)
            .await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        let generation = self.snapshot()?;
        generation.view()?.execute(call, cancel).await
    }
}
