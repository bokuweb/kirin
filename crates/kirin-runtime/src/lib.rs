//! Host-owned composition of scoped tools, MCP resources, skills and typed values.
mod closing;
mod effects;
mod tool_execution;
mod tool_middleware;
mod tool_output;
mod tool_post_policy;
mod tool_pre_policy;
mod tool_scheduler;
mod tool_stages;
mod tools;
mod values;
pub use effects::{EffectSetup, ScopeEffect};
use kirin_core::{Error, Result, ScopeTopology};
use kirin_mcp::{
    McpResourceProvider, McpResourceRegistration, McpResourceScope, ScopedMcpResourceView,
    ScopedMcpResources,
};
use kirin_skills::{
    AsyncSkillProvider, SkillLayer, SkillLayers, SkillProvider, SkillRegistration, SkillView,
};
pub use kirin_tool_sdk::{ProgramFormat, PythonSdk, TypeScriptSdk};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::watch;
pub use tool_execution::{ToolExecution, ToolExecutionToken};
pub use tool_middleware::{ToolMiddleware, ToolNext};
pub use tool_output::{
    NativeTool, ToolOutput, ToolPresentation, ToolRunContext, ToolValueExecutor,
};
pub use tool_post_policy::{ToolPostDecision, ToolPostNext, ToolPostPolicy};
pub use tool_pre_policy::{
    ToolApproval, ToolApprovalOutcome, ToolApprovalRequest, ToolPreDecision, ToolPreNext,
    ToolPrePolicy,
};
pub use tool_scheduler::{
    ToolConcurrency, ToolExecutionMode, ToolScheduleCommit, ToolScheduleDriver, ToolScheduleHandle,
    ToolScheduleStart, ToolScheduleTicket,
};
pub use tool_stages::{DispatchedTool, PreparedTool};
pub use tools::{ScopedToolRegistry, ScopedToolbox, ToolGuard, ToolRestriction};
pub use values::{
    ScopedAnonymousCursor, ScopedAnonymousRegistry, ScopedAnonymousSnapshot, ScopedAnonymousView,
    ScopedRegistry, ScopedValueCursor, ScopedValueSnapshot, ScopedValueView,
};

/// Shared routing and registries. Owners created here have independent lifetimes,
/// even when they use the same identity or their routing ancestry changes.
#[derive(Clone)]
pub struct ScopedRuntime {
    identity: Arc<()>,
    topology: ScopeTopology,
    skills: SkillLayers,
    resources: ScopedMcpResources,
}
impl ScopedRuntime {
    pub fn try_new(resource_capacity: usize, skill_cache_capacity: usize) -> Result<Self> {
        let topology = ScopeTopology::try_new(256)?;
        let skills = SkillLayers::try_with_topology(skill_cache_capacity, topology.clone())?;
        let resources = ScopedMcpResources::try_with_topology(resource_capacity, topology.clone())?;
        Ok(Self {
            identity: Arc::new(()),
            topology,
            skills,
            resources,
        })
    }
    pub fn topology(&self) -> &ScopeTopology {
        &self.topology
    }
    pub fn skill_layers(&self) -> &SkillLayers {
        &self.skills
    }
    pub fn resource_registry(&self) -> &ScopedMcpResources {
        &self.resources
    }
    /// Create a typed, bounded named registry sharing this runtime's topology.
    pub fn try_registry<T: ?Sized + Send + Sync + 'static>(
        &self,
        capacity: usize,
    ) -> Result<ScopedRegistry<T>> {
        ScopedRegistry::try_new(self, capacity)
    }

    /// Create a bounded insertion-ordered registry where equal values remain
    /// independent registrations. Capacity includes all scopes.
    pub fn try_anonymous_registry<T: ?Sized + Send + Sync + 'static>(
        &self,
        capacity: usize,
    ) -> Result<ScopedAnonymousRegistry<T>> {
        ScopedAnonymousRegistry::try_new(self, capacity)
    }

    /// Admit 1..=256 simultaneous registrations/admissions for this owner.
    /// The checked skill identity also satisfies the resource identity grammar.
    pub fn try_scope(&self, layer: SkillLayer, capacity: usize) -> Result<RuntimeScope> {
        self.scope(layer, capacity, 0, None)
    }
    fn scope(
        &self,
        layer: SkillLayer,
        capacity: usize,
        depth: u8,
        parent: Option<ParentLink>,
    ) -> Result<RuntimeScope> {
        if !(1..=256).contains(&capacity) {
            return Err(Error::Invalid("scope registration capacity".into()));
        }
        let resource_scope = McpResourceScope::try_new(layer.path().to_vec())?;
        let (changes, _) = watch::channel(Phase::Open);
        Ok(RuntimeScope(Arc::new(Owner {
            runtime: self.clone(),
            layer,
            resource_scope,
            capacity,
            depth,
            parent,
            changes,
            state: Mutex::new(State {
                phase: Phase::Open,
                failed: false,
                pending: 0,
                next_id: 0,
                records: BTreeMap::new(),
                before_close: vec![],
                parent_join: None,
            }),
        })))
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Open,
    Closing,
    Closed(bool),
}
struct State {
    phase: Phase,
    failed: bool,
    pending: usize,
    next_id: u64,
    records: BTreeMap<u64, Entry>,
    before_close: Vec<closing::Hook>,
    parent_join: Option<Ticket>,
}
enum Entry {
    Skill(SkillRegistration),
    Resource(McpResourceRegistration),
    Child(Arc<Owner>),
    Effect(Arc<effects::Effect>),
    Value(Box<dyn values::ValueRemoval>),
}
impl Entry {
    fn dispose(&self) -> Result<bool> {
        match self {
            Self::Skill(r) => r.dispose(),
            Self::Resource(r) => r.dispose(),
            Self::Child(child) => child.start_dispose().map(|()| true),
            Self::Effect(effect) => effect.close(None).map(|()| true),
            Self::Value(value) => value.dispose(),
        }
    }
}
struct Owner {
    runtime: ScopedRuntime,
    layer: SkillLayer,
    resource_scope: McpResourceScope,
    capacity: usize,
    depth: u8,
    parent: Option<ParentLink>,
    state: Mutex<State>,
    changes: watch::Sender<Phase>,
}
struct ParentLink {
    owner: Weak<Owner>,
    id: u64,
}

/// A context's registration owner. Clones share ownership; the last drop removes
/// its registrations. Returned capabilities do not keep the owner alive.
/// Children and effects are retained until closing finishes. Session history
/// remains a host responsibility.
#[derive(Clone)]
pub struct RuntimeScope(Arc<Owner>);
impl RuntimeScope {
    /// Append an independently owned value; equal values are not deduplicated.
    /// Values inherit global then ancestor insertion order without shadowing.
    pub fn append_value<T: ?Sized + Send + Sync + 'static>(
        &self,
        registry: &ScopedAnonymousRegistry<T>,
        value: Arc<T>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let registration = registry.insert(self, value)?;
        ticket.publish(Entry::Value(registration))
    }
    /// Retain a named value until exact disposal or owner closure. A nearest
    /// layer shadows ancestors without changing the name's insertion position.
    /// Foreign registries are rejected; views cannot change ownership or routing.
    pub fn register_value<T: ?Sized + Send + Sync + 'static>(
        &self,
        registry: &ScopedRegistry<T>,
        name: &str,
        value: Arc<T>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let registration = registry.insert(self, name, value)?;
        ticket.publish(Entry::Value(registration))
    }
    /// Create a lifetime-owned child, spending one slot in this owner's budget.
    /// Its routing identity/ancestry remains independent of ownership. Children
    /// may nest 64 levels; explicit child closure releases the exact parent slot.
    pub fn try_child(&self, layer: SkillLayer, capacity: usize) -> Result<Self> {
        let ticket = self.0.reserve()?;
        if self.0.depth == 64 {
            return Err(Error::Invalid("scope ownership depth exceeded".into()));
        }
        let child = self.0.runtime.scope(
            layer,
            capacity,
            self.0.depth + 1,
            Some(ParentLink {
                owner: Arc::downgrade(&self.0),
                id: ticket.id,
            }),
        )?;
        ticket.publish(Entry::Child(child.0.clone()))?;
        Ok(child)
    }
    pub fn layer(&self) -> &SkillLayer {
        &self.0.layer
    }
    /// Views route by identity. They can still observe ancestors after this owner
    /// closes, just as a host can query a disposed context's composition key.
    pub fn skills(&self) -> SkillView {
        self.0.runtime.skills.view(self.0.layer.clone())
    }
    pub fn resources(&self) -> Result<ScopedMcpResourceView> {
        self.0.runtime.resources.view(self.0.resource_scope.clone())
    }
    pub fn register_skill_provider(
        &self,
        name: &str,
        provider: Arc<dyn SkillProvider>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let registration =
            self.0
                .runtime
                .skills
                .register_provider(self.0.layer.clone(), name, provider)?;
        ticket.publish(Entry::Skill(registration))
    }
    pub fn register_async_skill_provider(
        &self,
        name: &str,
        provider: Arc<dyn AsyncSkillProvider>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let registration =
            self.0
                .runtime
                .skills
                .register_async_provider(self.0.layer.clone(), name, provider)?;
        ticket.publish(Entry::Skill(registration))
    }
    pub fn register_resource(
        &self,
        server: &str,
        provider: Arc<dyn McpResourceProvider>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let registration =
            self.0
                .runtime
                .resources
                .register(self.0.resource_scope.clone(), server, provider)?;
        ticket.publish(Entry::Resource(registration))
    }
    /// Request closure without waiting for its completion. Accepted before-close
    /// hooks and teardown remain owned even if the caller immediately returns.
    /// Use this from work which closure itself must join, then finish that work;
    /// awaiting `dispose` from such work would wait on itself.
    pub fn request_close(&self) -> Result<()> {
        self.0.start_dispose()
    }
    /// Close admission, join before-close hooks, then remove registrations in
    /// reverse registration order.
    /// Concurrent callers join the same completion, including accepted admissions
    /// and individual/descendant disposal already in progress. Cancellation of a
    /// waiting caller cannot strand cleanup: joins are owned by the closing tree,
    /// and effect cleanup runs independently on its admitted Tokio executor.
    ///
    /// Skill reads are cancelled by their registration lifetimes. Already
    /// accepted MCP requests retain their exact provider and may finish later;
    /// this is registration quiescence, not a join of network requests.
    pub async fn dispose(&self) -> Result<()> {
        self.request_close()?;
        let mut changes = self.0.changes.subscribe();
        loop {
            let phase = *changes.borrow_and_update();
            if let Phase::Closed(failed) = phase {
                return if failed {
                    Err(Error::Integrity)
                } else {
                    Ok(())
                };
            }
            changes.changed().await.map_err(|_| Error::Integrity)?;
        }
    }
}

/// Authority for one registration. Dropping it does not remove the registration;
/// its context owns it. Repeated disposal cannot affect a later replacement.
#[derive(Clone)]
pub struct ScopeRegistration {
    owner: Weak<Owner>,
    id: u64,
}
impl ScopeRegistration {
    pub fn dispose(&self) -> Result<bool> {
        let Some(owner) = self.owner.upgrade() else {
            return Ok(false);
        };
        let entry = {
            let mut state = owner.state.lock().map_err(|_| Error::Integrity)?;
            let Some(entry) = state.records.remove(&self.id) else {
                return Ok(false);
            };
            state.pending += 1;
            entry
        };
        let mut ticket = Ticket {
            owner,
            id: self.id,
            failed: false,
            published: false,
        };
        let result = entry.dispose();
        ticket.failed = result.is_err();
        drop(entry);
        result
    }
    /// Publish a skill provider change. Resource registrations and disposed
    /// capabilities return false. No adapter code runs under the owner lock.
    pub fn invalidate(&self) -> Result<bool> {
        let Some(owner) = self.owner.upgrade() else {
            return Ok(false);
        };
        let registration = {
            let state = owner.state.lock().map_err(|_| Error::Integrity)?;
            match state.records.get(&self.id) {
                Some(Entry::Skill(r)) => Some(r.clone()),
                _ => None,
            }
        };
        registration.map_or(Ok(false), |r| r.invalidate())
    }
}

// Reserve before calling an adapter, but release the owner lock first. Adapters
// can drop cached providers, whose destructors can reenter this same owner.
// A ticket joins cleanup and rolls back admission on every early-return path.
struct Ticket {
    owner: Arc<Owner>,
    id: u64,
    failed: bool,
    published: bool,
}
impl Ticket {
    fn publish(mut self, entry: Entry) -> Result<ScopeRegistration> {
        {
            let mut state = self.owner.state.lock().map_err(|_| Error::Integrity)?;
            if matches!(state.phase, Phase::Open) {
                state.records.insert(self.id, entry);
                // Transfer this reservation under the same lock as publication.
                // Otherwise another admission can count both the new record and
                // its still-pending ticket, spuriously exhausting capacity.
                state.pending -= 1;
                self.published = true;
                return Ok(ScopeRegistration {
                    owner: Arc::downgrade(&self.owner),
                    id: self.id,
                });
            }
        }
        // A concurrent close won admission publication. Roll back before the
        // ticket releases the join, and drop the provider outside every lock.
        self.failed = entry.dispose().is_err();
        drop(entry);
        Err(Error::Cancelled)
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        let completion = {
            let mut state = self
                .owner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.failed |= self.failed || std::thread::panicking();
            state.pending -= 1;
            if matches!(state.phase, Phase::Closing) && state.pending == 0 {
                state.phase = Phase::Closed(state.failed);
                Some((state.phase, state.parent_join.take()))
            } else {
                None
            }
        };
        if let Some((phase, mut parent_join)) = completion {
            self.owner.detach_parent();
            // A user-supplied future waker may reenter the host. Wake only after
            // releasing admission, just as provider teardown releases its locks.
            self.owner.changes.send_replace(phase);
            if let Some(join) = &mut parent_join {
                join.failed |= matches!(phase, Phase::Closed(true));
            }
            // Child and parent locks are both released before propagating joins.
            drop(parent_join);
        }
    }
}
impl Owner {
    fn close_effect(self: &Arc<Self>, effect: &Arc<effects::Effect>) -> Result<()> {
        self.state.lock().map_err(|_| Error::Integrity)?.pending += 1;
        effect.close(Some(Ticket {
            owner: self.clone(),
            id: 0,
            failed: false,
            published: false,
        }))
    }
    fn detach_parent(&self) {
        let Some(link) = &self.parent else {
            return;
        };
        let Some(parent) = link.owner.upgrade() else {
            return;
        };
        let entry = {
            let mut state = parent
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.records.remove(&link.id)
        };
        drop(entry);
    }
    fn close_child(self: &Arc<Self>, child: &Arc<Self>) -> Result<()> {
        self.state.lock().map_err(|_| Error::Integrity)?.pending += 1;
        let mut join = Ticket {
            owner: self.clone(),
            id: 0,
            failed: false,
            published: false,
        };
        if let Err(error) = child.start_dispose() {
            join.failed = true;
            return Err(error);
        }
        let mut state = child.state.lock().map_err(|_| Error::Integrity)?;
        match state.phase {
            Phase::Closed(failed) => {
                join.failed |= failed;
                drop(state);
                drop(join);
            }
            _ => {
                // Each child has exactly one lifetime parent and its parent
                // record is claimed exactly once. Keep its join until terminal.
                if state.parent_join.is_some() {
                    drop(state);
                    join.failed = true;
                    return Err(Error::Integrity);
                }
                state.parent_join = Some(join);
            }
        }
        Ok(())
    }
    fn reserve(self: &Arc<Self>) -> Result<Ticket> {
        let mut state = self.state.lock().map_err(|_| Error::Integrity)?;
        if !matches!(state.phase, Phase::Open) {
            return Err(Error::Cancelled);
        }
        if state.records.len() + state.before_close.len() + state.pending >= self.capacity {
            return Err(Error::Invalid(
                "scope registration capacity exceeded".into(),
            ));
        }
        let id = state.next_id.checked_add(1).ok_or(Error::Integrity)?;
        state.next_id = id;
        state.pending += 1;
        Ok(Ticket {
            owner: self.clone(),
            id,
            failed: false,
            published: false,
        })
    }
    fn start_dispose(self: &Arc<Self>) -> Result<()> {
        let (records, hooks) = {
            let mut state = self.state.lock().map_err(|_| Error::Integrity)?;
            if !matches!(state.phase, Phase::Open) {
                return Ok(());
            }
            state.phase = Phase::Closing;
            state.pending += 1;
            (
                std::mem::take(&mut state.records),
                std::mem::take(&mut state.before_close),
            )
        };
        closing::start(
            records,
            hooks,
            Some(Ticket {
                owner: self.clone(),
                id: 0,
                failed: false,
                published: false,
            }),
        );
        Ok(())
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        // No ticket or other strong owner remains. Do not run destructors under
        // even this exclusively owned mutex; weak capabilities are already inert.
        let state = self
            .state
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        closing::start(
            std::mem::take(&mut state.records),
            std::mem::take(&mut state.before_close),
            None,
        );
    }
}
