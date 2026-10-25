//! Owned tool routes, intersecting restrictions, guards and dispatch middleware.
use super::tool_middleware::{self, ToolMiddleware};
use super::tool_output::NativeTool;
use super::tool_post_policy::{self, ToolPostPolicy};
use super::tool_pre_policy::{self, ToolApproval, ToolPrePolicy};
use super::{Entry, RuntimeScope, ScopeRegistration, ScopedRuntime, values::ValueRemoval};
use async_trait::async_trait;
use kirin_core::{
    Error, HarnessControl, Result, ScopePath, ScopeTopology, ToolCall, ToolDenial, ToolResult,
    ToolSpec, Toolbox, canonical_tool_definition, valid_tool_name, validate_arguments,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, RwLock, Weak},
};
use tokio_util::sync::CancellationToken;

const CONTROLS: [HarnessControl; 4] = [
    HarnessControl::UpdateTaskState,
    HarnessControl::PresentUi,
    HarnessControl::ActivateSkill,
    HarnessControl::LoadSkillReference,
];

/// Validated name filter. `Some([])` permits an explicitly empty allow/deny
/// list; omitting both lists is invalid. Deny wins over allow. Duplicate names
/// are canonicalized. Each input list is bounded to 256 valid tool names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ToolRestriction {
    #[serde(skip_serializing_if = "Option::is_none")]
    allow: Option<BTreeSet<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deny: Option<BTreeSet<String>>,
}
impl ToolRestriction {
    pub fn try_new(allow: Option<Vec<String>>, deny: Option<Vec<String>>) -> Result<Self> {
        if allow.is_none() && deny.is_none()
            || [&allow, &deny].into_iter().flatten().any(|names| {
                names.len() > 256 || names.iter().any(|n| !valid_tool_name(n) || n == "run_code")
            })
        {
            return Err(Error::Invalid("tool restriction".into()));
        }
        Ok(Self {
            allow: allow.map(|names| names.into_iter().collect()),
            deny: deny.map(|names| names.into_iter().collect()),
        })
    }
    fn admits(&self, name: &str) -> bool {
        self.allow.as_ref().is_none_or(|set| set.contains(name))
            && self.deny.as_ref().is_none_or(|set| !set.contains(name))
    }
    fn names(&self) -> impl Iterator<Item = &str> {
        self.allow
            .iter()
            .chain(self.deny.iter())
            .flatten()
            .map(String::as_str)
    }
}
impl<'de> Deserialize<'de> for ToolRestriction {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            allow: Option<Vec<String>>,
            deny: Option<Vec<String>>,
        }
        let input = Input::deserialize(deserializer)?;
        Self::try_new(input.allow, input.deny).map_err(serde::de::Error::custom)
    }
}

/// Monotonic policy: a reason rejects the call, `None` leaves it allowed.
/// Implementations must be synchronous and side-effect-free: cache admission
/// and dispatch can evaluate them separately. Call identity and arguments are
/// immutable. Panics fail closed. No guard can override an earlier rejection.
pub trait ToolGuard: Send + Sync {
    fn denial(&self, call: &ToolCall) -> Option<ToolDenial>;
    /// Execution-aware check. Cache admission also invokes this method, with
    /// its own fresh observation token; it is not a tool execution.
    fn denial_in_context(&self, execution: &super::ToolExecution) -> Option<ToolDenial> {
        self.denial(execution.call())
    }
}
impl<F> ToolGuard for F
where
    F: Fn(&ToolCall) -> Option<ToolDenial> + Send + Sync,
{
    fn denial(&self, call: &ToolCall) -> Option<ToolDenial> {
        self(call)
    }
}

pub(super) struct RegisteredTool {
    pub(super) definition: ToolSpec,
    pub(super) backend: Arc<dyn Toolbox>,
    pub(super) output: Option<Arc<NativeTool>>,
}
enum Contribution {
    Tool(Arc<RegisteredTool>),
    Restriction(ToolRestriction),
    Guard(Arc<dyn ToolGuard>),
    Middleware(Arc<dyn ToolMiddleware>),
    PrePolicy(Arc<dyn ToolPrePolicy>),
    PostPolicy(Arc<dyn ToolPostPolicy>),
}
struct Stored {
    id: u64,
    path: ScopePath,
    value: Contribution,
}
struct Registry {
    identity: Arc<()>,
    topology: ScopeTopology,
    capacity: usize,
    approval: Option<Arc<dyn ToolApproval>>,
    entries: RwLock<Vec<Stored>>,
}

/// A bounded registry of routes, restrictions, guards and middleware, sharing
/// the runtime's topology, epochs and exact registration ownership. Capacity
/// includes hidden routes and every restriction, guard, pre/post policy and wrapper.
#[derive(Clone)]
pub struct ScopedToolRegistry {
    inner: Arc<Registry>,
}
impl ScopedRuntime {
    pub fn try_tool_registry(&self, capacity: usize) -> Result<ScopedToolRegistry> {
        self.tool_registry(capacity, None)
    }
    /// Bind one trusted approval channel for scoped pre-execute `Ask` decisions.
    /// The ordinary constructor fails such requests closed without a channel.
    pub fn try_tool_registry_with_approval(
        &self,
        capacity: usize,
        approval: Arc<dyn ToolApproval>,
    ) -> Result<ScopedToolRegistry> {
        self.tool_registry(capacity, Some(approval))
    }
    fn tool_registry(
        &self,
        capacity: usize,
        approval: Option<Arc<dyn ToolApproval>>,
    ) -> Result<ScopedToolRegistry> {
        if !(1..=256).contains(&capacity) {
            return Err(Error::Invalid("scoped tool registry capacity".into()));
        }
        Ok(ScopedToolRegistry {
            inner: Arc::new(Registry {
                identity: self.identity.clone(),
                topology: self.topology.clone(),
                capacity,
                approval,
                entries: RwLock::new(Vec::new()),
            }),
        })
    }
}
impl RuntimeScope {
    /// Own an asynchronous pre-execute policy. Visible listeners run in
    /// registration order, then approval and the mandatory monotonic guards.
    pub fn before_tools(
        &self,
        registry: &ScopedToolRegistry,
        policy: Arc<dyn ToolPrePolicy>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let receipt = registry.insert(self, Contribution::PrePolicy(policy))?;
        ticket.publish(Entry::Value(receipt))
    }
    /// Own a post-execute decision over normalized external tool results.
    /// Visible listeners run in registration order; admitted calls retain their
    /// captured listeners and native output contract across later disposal.
    pub fn after_tools(
        &self,
        registry: &ScopedToolRegistry,
        policy: Arc<dyn ToolPostPolicy>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let receipt = registry.insert(self, Contribution::PostPolicy(policy))?;
        ticket.publish(Entry::Value(receipt))
    }
    /// Own an around-dispatch wrapper. Visible global, ancestor and own wrappers
    /// run in registration order. Exact disposal and closure affect subsequent
    /// admissions; an accepted waterfall keeps its captured route and wrappers.
    pub fn wrap_tools(
        &self,
        registry: &ScopedToolRegistry,
        middleware: Arc<dyn ToolMiddleware>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let receipt = registry.insert(self, Contribution::Middleware(middleware))?;
        ticket.publish(Entry::Value(receipt))
    }
    /// Own a guard in this layer. Global and inherited guards run farthest
    /// first, then own guards, in registration order. Exact receipt disposal
    /// and scope closure remove only the corresponding contributions.
    pub fn guard_tools(
        &self,
        registry: &ScopedToolRegistry,
        guard: Arc<dyn ToolGuard>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let receipt = registry.insert(self, Contribution::Guard(guard))?;
        ticket.publish(Entry::Value(receipt))
    }
    /// Register one validated definition with its executing adapter. Definitions
    /// stay fixed until removed/replaced; the backend's current full definition
    /// is checked again before execution or cached-result admission.
    pub fn register_tool(
        &self,
        registry: &ScopedToolRegistry,
        definition: ToolSpec,
        backend: Arc<dyn Toolbox>,
    ) -> Result<ScopeRegistration> {
        self.register_tool_route(registry, definition, backend, None)
    }
    /// Register a native body with its immutable value validation/render contract.
    pub fn register_value_tool(
        &self,
        registry: &ScopedToolRegistry,
        tool: NativeTool,
    ) -> Result<ScopeRegistration> {
        let tool = Arc::new(tool);
        self.register_tool_route(
            registry,
            tool.definition().clone(),
            tool.clone(),
            Some(tool),
        )
    }
    fn register_tool_route(
        &self,
        registry: &ScopedToolRegistry,
        definition: ToolSpec,
        backend: Arc<dyn Toolbox>,
        output: Option<Arc<NativeTool>>,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        if definition.name == "run_code" || CONTROLS.iter().any(|c| c.name() == definition.name) {
            return Err(Error::Invalid("reserved scoped tool name".into()));
        }
        let definition = canonical_tool_definition(definition)?;
        let receipt = registry.insert(
            self,
            Contribution::Tool(Arc::new(RegisteredTool {
                definition,
                backend,
                output,
            })),
        )?;
        ticket.publish(Entry::Value(receipt))
    }
    /// Intersect an inherited-tool filter with all other filters in the current
    /// ancestry. Global scopes, unknown names and names present only in this
    /// exact layer are rejected atomically. Harness controls are implicit global
    /// capabilities and may be restricted by their names.
    pub fn restrict_tools(
        &self,
        registry: &ScopedToolRegistry,
        restriction: ToolRestriction,
    ) -> Result<ScopeRegistration> {
        let ticket = self.0.reserve()?;
        let receipt = registry.insert(self, Contribution::Restriction(restriction))?;
        ticket.publish(Entry::Value(receipt))
    }
}
impl ScopedToolRegistry {
    fn check_owner(&self, owner: &RuntimeScope) -> Result<ScopePath> {
        if !Arc::ptr_eq(&self.inner.identity, &owner.0.runtime.identity) {
            return Err(Error::Invalid("foreign scoped tool registry".into()));
        }
        ScopePath::try_new(owner.layer().path().to_vec())
    }
    /// Views do not retain the owner. After closure they can still observe live
    /// ancestors. An admitted call retains its exact adapter and may finish after
    /// later removal, restriction or closure; teardown does not join tool calls.
    pub fn view(&self, owner: &RuntimeScope) -> Result<ScopedToolbox> {
        Ok(ScopedToolbox {
            registry: self.clone(),
            path: self.check_owner(owner)?,
            cache: Arc::new(Mutex::new(Epoch::default())),
        })
    }
    fn insert(&self, owner: &RuntimeScope, value: Contribution) -> Result<Box<dyn ValueRemoval>> {
        let path = self.check_owner(owner)?;
        let mut topology = self.inner.topology.write()?;
        let mut entries = self.inner.entries.write().map_err(|_| Error::Integrity)?;
        match &value {
            Contribution::Guard(_) | Contribution::Middleware(_) | Contribution::PrePolicy(_) | Contribution::PostPolicy(_) => {}
            Contribution::Tool(tool) => {
                if entries.iter().any(|e| e.path == path && matches!(&e.value, Contribution::Tool(t) if t.definition.name == tool.definition.name)) {
                    return Err(Error::Invalid("duplicate scoped tool name".into()));
                }
            }
            Contribution::Restriction(filter) => {
                if path.components().is_empty() { return Err(Error::Invalid("global tool restriction".into())); }
                let chain = topology.chain(&path);
                let mut known = CONTROLS.iter().map(|c| c.name()).collect::<BTreeSet<_>>();
                for entry in entries.iter().filter(|e| e.path != path && chain.contains(&e.path)) {
                    if let Contribution::Tool(t) = &entry.value { known.insert(&t.definition.name); }
                }
                if filter.names().any(|name| !known.contains(name)) { return Err(Error::Invalid("unknown inherited tool".into())); }
            }
        }
        if entries.len() == self.inner.capacity {
            return Err(Error::Invalid(
                "scoped tool registry capacity exceeded".into(),
            ));
        }
        let id = topology.advance()?;
        entries.push(Stored { id, path, value });
        Ok(Box::new(Removal {
            registry: Arc::downgrade(&self.inner),
            id,
        }))
    }
}
struct Removal {
    registry: Weak<Registry>,
    id: u64,
}
impl ValueRemoval for Removal {
    fn dispose(&self) -> Result<bool> {
        let Some(registry) = self.registry.upgrade() else {
            return Ok(false);
        };
        let removed = {
            let mut topology = registry.topology.write()?;
            let mut entries = registry.entries.write().map_err(|_| Error::Integrity)?;
            let Some(index) = entries.iter().position(|e| e.id == self.id) else {
                return Ok(false);
            };
            topology.advance()?;
            entries.remove(index)
        };
        catch_unwind(AssertUnwindSafe(|| drop(removed))).map_err(|_| Error::Integrity)?;
        Ok(true)
    }
}

#[derive(Clone)]
struct Route {
    id: u64,
    tool: Arc<RegisteredTool>,
}
struct Snapshot {
    revision: u64,
    routes: Vec<Route>,
    controls: [bool; 4],
    guards: Vec<Arc<dyn ToolGuard>>,
    middleware: Vec<Arc<dyn ToolMiddleware>>,
    pre_policies: Vec<Arc<dyn ToolPrePolicy>>,
    post_policies: Vec<Arc<dyn ToolPostPolicy>>,
}
#[derive(Default)]
struct Epoch {
    fingerprint: Option<(u64, Vec<(u64, u64)>)>,
    value: u64,
}
/// Native tool presentation/dispatch adapter. Inherited routes are filtered by
/// every restriction in the ancestry; exact-layer routes are overlaid last and
/// exempt. Only visible adapters contribute guidance and cache epochs. All
/// inherited and own guards apply even to exact-layer tools. Owned middleware
/// wraps external dispatch after pre-policy and guards; post-policy examines the
/// normalized result. PTC remains a separate concern.
#[derive(Clone)]
pub struct ScopedToolbox {
    registry: ScopedToolRegistry,
    path: ScopePath,
    cache: Arc<Mutex<Epoch>>,
}
impl ScopedToolbox {
    fn snapshot(&self) -> Result<Snapshot> {
        let topology = self.registry.inner.topology.read()?;
        let entries = self
            .registry
            .inner
            .entries
            .read()
            .map_err(|_| Error::Integrity)?;
        let chain = topology.chain(&self.path);
        let filters = entries
            .iter()
            .filter_map(|e| match &e.value {
                Contribution::Restriction(filter) if chain.contains(&e.path) => Some(filter),
                _ => None,
            })
            .collect::<Vec<_>>();
        let admits = |name: &str| filters.iter().all(|filter| filter.admits(name));
        let mut routes = Vec::new();
        for scope in chain.iter().rev().filter(|p| **p != self.path) {
            for entry in entries.iter().filter(|e| &e.path == scope) {
                overlay(&mut routes, entry);
            }
        }
        routes.retain(|r| admits(&r.tool.definition.name));
        for entry in entries.iter().filter(|e| e.path == self.path) {
            overlay(&mut routes, entry);
        }
        let guards = chain
            .iter()
            .rev()
            .flat_map(|scope| {
                entries.iter().filter_map(move |entry| match &entry.value {
                    Contribution::Guard(guard) if &entry.path == scope => Some(guard.clone()),
                    _ => None,
                })
            })
            .collect();
        Ok(Snapshot {
            post_policies: entries
                .iter()
                .filter_map(|entry| match &entry.value {
                    Contribution::PostPolicy(p) if chain.contains(&entry.path) => Some(p.clone()),
                    _ => None,
                })
                .collect(),
            pre_policies: entries
                .iter()
                .filter_map(|entry| match &entry.value {
                    Contribution::PrePolicy(p) if chain.contains(&entry.path) => Some(p.clone()),
                    _ => None,
                })
                .collect(),
            middleware: entries
                .iter()
                .filter_map(|entry| match &entry.value {
                    Contribution::Middleware(m) if chain.contains(&entry.path) => Some(m.clone()),
                    _ => None,
                })
                .collect(),
            guards,
            revision: topology.revision(),
            routes,
            controls: CONTROLS.map(|c| admits(c.name())),
        })
    }
    fn admit(&self, expected: &ToolSpec) -> Result<Arc<RegisteredTool>> {
        let expected = canonical_tool_definition(expected.clone())?;
        self.snapshot()?
            .routes
            .into_iter()
            .find(|r| r.tool.definition == expected)
            .map(|r| r.tool)
            .ok_or(Error::ToolDefinitionChanged)
    }
}
fn overlay(routes: &mut Vec<Route>, entry: &Stored) {
    let Contribution::Tool(tool) = &entry.value else {
        return;
    };
    let route = Route {
        id: entry.id,
        tool: tool.clone(),
    };
    if let Some(current) = routes
        .iter_mut()
        .find(|r| r.tool.definition.name == tool.definition.name)
    {
        *current = route;
    } else {
        routes.push(route);
    }
}
#[async_trait]
impl Toolbox for ScopedToolbox {
    fn check_call(&self, call: &ToolCall) -> Result<()> {
        let snapshot = self.snapshot()?;
        let route = snapshot
            .routes
            .iter()
            .find(|r| r.tool.definition.name == call.name);
        let execution = super::ToolExecution::try_new(
            call,
            route.map(|r| &r.tool.definition),
            Some(&self.path),
        )?;
        check_execution_guards(&snapshot.guards, &execution)
            .map_err(tool_pre_policy::PreFailure::into_error)?;
        if let Some(route) = route {
            route.tool.backend.check_call(call)?;
        }
        Ok(())
    }

    fn control_visible(&self, control: HarnessControl) -> bool {
        self.snapshot().ok().is_some_and(|s| {
            CONTROLS
                .iter()
                .position(|c| *c == control)
                .is_some_and(|i| s.controls[i])
        })
    }
    fn cache_epoch(&self) -> Result<u64> {
        let snapshot = self.snapshot()?;
        // Adapter callbacks and destruction always happen outside registry and
        // topology locks. View clones share a never-reused cache identity.
        let epochs = snapshot
            .routes
            .iter()
            .map(|r| Ok((r.id, r.tool.backend.cache_epoch()?)))
            .collect::<Result<Vec<_>>>()?;
        let fingerprint = (snapshot.revision, epochs);
        let mut cache = self.cache.lock().map_err(|_| Error::Integrity)?;
        if cache.fingerprint.as_ref() != Some(&fingerprint) {
            cache.value = cache.value.checked_add(1).ok_or(Error::Integrity)?;
            cache.fingerprint = Some(fingerprint);
        }
        Ok(cache.value)
    }
    fn instructions(&self) -> Result<String> {
        let snapshot = self.snapshot()?;
        let mut seen: Vec<Arc<dyn Toolbox>> = Vec::new();
        let mut instructions = Vec::new();
        for route in &snapshot.routes {
            if !seen.iter().any(|b| Arc::ptr_eq(b, &route.tool.backend)) {
                instructions.push(route.tool.backend.instructions()?);
                seen.push(route.tool.backend.clone());
            }
        }
        Ok(instructions
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"))
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(self
            .snapshot()?
            .routes
            .into_iter()
            .map(|r| r.tool.definition.clone())
            .collect())
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        let route = self.admit(expected)?;
        route.backend.check_definition(&route.definition).await
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        self.execute_snapshot(Some(expected), call, cancel, None)
            .await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        self.execute_snapshot(None, call, cancel, None).await
    }
}
impl ScopedToolbox {
    /// Dispatch through this view's complete pipeline with the enclosing body's
    /// cancellation, root call ID and immediate parent token. Cancelling a child
    /// cannot cancel its parent or siblings. This view determines visibility;
    /// parent metadata grants no authority and remains readable after settlement.
    /// Composite bodies explicitly forward additional contexts and successful
    /// conclusion requests from the returned result to their own live context.
    /// This runtime API does not enqueue Engine checkpoints or verification for
    /// children. The composite's policy and verification must cover its effects.
    pub async fn execute_nested(
        &self,
        parent: &super::ToolRunContext,
        call: &ToolCall,
    ) -> Result<ToolResult> {
        self.execute_snapshot(
            None,
            call,
            parent.cancellation().child_token(),
            Some(parent.execution()),
        )
        .await
    }
    /// Nested dispatch bound to a captured definition. A changed definition is
    /// rejected before the body, as in `Toolbox::execute_checked`.
    pub async fn execute_nested_checked(
        &self,
        parent: &super::ToolRunContext,
        expected: &ToolSpec,
        call: &ToolCall,
    ) -> Result<ToolResult> {
        self.execute_snapshot(
            Some(expected),
            call,
            parent.cancellation().child_token(),
            Some(parent.execution()),
        )
        .await
    }
    async fn execute_snapshot(
        &self,
        expected: Option<&ToolSpec>,
        call: &ToolCall,
        cancel: CancellationToken,
        parent: Option<&super::ToolExecution>,
    ) -> Result<ToolResult> {
        let Snapshot {
            routes,
            guards,
            middleware,
            pre_policies,
            post_policies,
            ..
        } = self.snapshot()?;
        // Capture the visible route and its finalizer before validation/policies.
        // No lookup after an await may select a replacement definition.
        let route = routes
            .into_iter()
            .find(|r| r.tool.definition.name == call.name);
        let output = route.as_ref().and_then(|r| r.tool.output.clone());
        let execution = super::ToolExecution::try_capture(
            call,
            route.as_ref().map(|r| &r.tool.definition),
            Some(&self.path),
            parent,
        )?;
        let result = async {
            if expected.is_some() && cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let route = route.ok_or(Error::ToolDefinitionChanged)?;
            if let Some(expected) = expected {
                if call.name != expected.name {
                    return Err(Error::ToolDefinitionChanged);
                }
                validate_arguments(expected, &call.arguments)?;
                if canonical_tool_definition(expected.clone())? != route.tool.definition {
                    return Err(Error::ToolDefinitionChanged);
                }
            } else {
                validate_arguments(&route.tool.definition, &call.arguments)?;
            }
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            match tool_pre_policy::prepare(
                &execution,
                &self.path,
                cancel.clone(),
                &pre_policies,
                self.registry.inner.approval.as_deref(),
            )
            .await
            {
                Ok(()) => (),
                Err(tool_pre_policy::PreFailure::Decision(error)) => {
                    return tool_post_policy::finish(
                        &route.tool,
                        &execution,
                        Err(error),
                        cancel,
                        &post_policies,
                    )
                    .await;
                }
                Err(tool_pre_policy::PreFailure::Pipeline(error)) => return Err(error),
            }
            match check_execution_guards(&guards, &execution) {
                Ok(()) => (),
                Err(tool_pre_policy::PreFailure::Decision(error)) => {
                    return tool_post_policy::finish(
                        &route.tool,
                        &execution,
                        Err(error),
                        cancel,
                        &post_policies,
                    )
                    .await;
                }
                Err(tool_pre_policy::PreFailure::Pipeline(error)) => return Err(error),
            }
            drop(guards);
            if cancel.is_cancelled() {
                return tool_post_policy::finish(
                    &route.tool,
                    &execution,
                    Err(Error::ToolCancelledBeforeDispatch),
                    cancel,
                    &post_policies,
                )
                .await;
            }
            let result =
                tool_middleware::dispatch(&route.tool, &execution, cancel.clone(), &middleware)
                    .await;
            if result
                .as_ref()
                .is_err_and(|error| !matches!(error.tool_cause(), Error::Cancelled))
            {
                return result;
            }
            tool_post_policy::finish(&route.tool, &execution, result, cancel, &post_policies).await
        }
        .await;
        match output {
            Some(output) => output.finalize(&execution, result),
            None => result,
        }
    }
}

fn check_execution_guards(
    guards: &[Arc<dyn ToolGuard>],
    execution: &super::ToolExecution,
) -> std::result::Result<(), tool_pre_policy::PreFailure> {
    for guard in guards {
        let denial = catch_unwind(AssertUnwindSafe(|| guard.denial_in_context(execution)))
            .map_err(|_| {
                tool_pre_policy::PreFailure::Pipeline(Error::ToolDenied(
                    ToolDenial::try_new("tool guard failed").expect("static valid reason"),
                ))
            })?;
        if let Some(reason) = denial {
            return Err(tool_pre_policy::PreFailure::Decision(Error::ToolDenied(
                reason,
            )));
        }
    }
    Ok(())
}
