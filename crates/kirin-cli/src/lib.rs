//! Host-bound invocation API. Configuration and request DTOs are untrusted until validated.
mod durable;
mod lifecycle;
mod lifecycle_registry;
mod preparation;
mod session_corpus;
mod session_observation;
mod session_projection;
mod session_registry;
mod session_search;
mod sessions;
mod task;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use kirin_core::*;
pub use lifecycle::{
    ScopedSessionLifecycle, SessionLifecycle, SessionLifecycleEvent, SessionLifecycleKind,
    SessionStartSource,
};
pub use lifecycle_registry::SessionLifecycleRegistry;
pub use preparation::{PreparedSessionAdapters, SessionPreparation, SessionSetup};
use serde::{Deserialize, Serialize};
pub use session_registry::SessionRef;
pub use sessions::SessionRegistration;
use sessions::{Adapters, Composition};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    sync::{Arc, Mutex},
};
pub use task::TaskData;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostData {
    pub principal: String,
    pub tenant: String,
    pub system: String,
    #[serde(default)]
    pub budget: Budget,
}
impl HostData {
    pub fn validate(&self) -> Result<()> {
        Scope::try_new(ScopeData {
            principal: self.principal.clone(),
            tenant: self.tenant.clone(),
            session: "validation".into(),
        })?;
        self.budget.validate()?;
        if self.system.trim().is_empty() || self.system.len() > 100_000 {
            return Err(Error::Invalid("system instructions".into()));
        }
        Ok(())
    }
}
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InvocationData {
    pub session: String,
    #[serde(default)]
    pub prompt: Option<String>,
    /// Opt in to canonical /skill gestures in this direct prompt.
    #[serde(default)]
    pub invoke_skill_gestures: bool,
    /// Explicit skill command stack; mutually exclusive with prompt.
    #[serde(default)]
    pub skill_command: Option<String>,
    #[serde(default)]
    pub approved: BTreeSet<String>,
    #[serde(default)]
    pub rejected: BTreeSet<String>,
    #[serde(default)]
    pub local_result: Option<LocalResult>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub deactivate_skills: Vec<String>,
}
struct Inner {
    host: HostData,
    composition: Composition,
    lifecycle: Option<SessionLifecycleRegistry>,
    store: Arc<dyn CheckpointStore>,
    active: Mutex<Active>,
    changes: tokio::sync::watch::Sender<()>,
    prepared_search: Option<kirin_search::PreparedSearchCache>,
    spill: Option<kirin_spill::SpillConfig>,
    completion_gate: Option<CompletionGate>,
    loop_reminders: bool,
    repetition_guard: bool,
    output_limit_recovery: bool,
    empty_answer_recovery: bool,
    task_reminder_interval: Option<NonZeroU32>,
}
#[derive(Default)]
struct Active {
    closed: bool,
    failed: bool,
    runs: BTreeMap<String, CancellationToken>,
    observations: BTreeMap<String, session_observation::RunObservation>,
    sessions: BTreeMap<String, Arc<Adapters>>,
    registry: session_registry::Registry,
    releasing_sessions: bool,
    preparations: BTreeMap<String, preparation::Slot>,
}
#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}
struct Registration {
    inner: Arc<Inner>,
    key: String,
    completed: bool,
    adapters: Option<Arc<Adapters>>,
}
impl Registration {
    fn release_adapters(&mut self) -> Result<()> {
        // Also runs during unwinding or an unpolled worker's destruction. The
        // admission stays active until this worker's selected reference is gone.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(self.adapters.take())))
            .map_err(|_| Error::Integrity)
    }
    fn complete(&mut self) -> Result<()> {
        self.release_adapters()?;
        self.completed = true;
        Ok(())
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        let release_failed = self.release_adapters().is_err();
        let observation = {
            let mut active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
            active.runs.remove(&self.key);
            active.failed |= !self.completed || release_failed;
            active.observations.remove(&self.key)
        };
        drop(observation);
        self.inner.changes.send_replace(());
    }
}
impl Runtime {
    pub fn try_new(
        host: HostData,
        model: Arc<dyn Model>,
        tools: Arc<dyn Toolbox>,
        store: Arc<dyn CheckpointStore>,
        skills: Option<Arc<dyn SkillSource>>,
    ) -> Result<Self> {
        host.validate()?;
        Engine::try_new(EngineOptions {
            model: model.as_ref(),
            tools: tools.as_ref(),
            store: store.as_ref(),
            skills: skills.as_deref(),
            events: &NoEvents,
            budget: host.budget.clone(),
            system: host.system.clone(),
        })?;
        Ok(Self::from_validated(
            host,
            store,
            Composition::Shared(Arc::new(Adapters {
                model,
                tools,
                skills,
                durable: None,
            })),
            None,
        ))
    }
    fn from_validated(
        host: HostData,
        store: Arc<dyn CheckpointStore>,
        composition: Composition,
        lifecycle: Option<SessionLifecycleRegistry>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                host,
                composition,
                lifecycle,
                store,
                active: Mutex::new(Active::default()),
                changes: tokio::sync::watch::channel(()).0,
                prepared_search: None,
                spill: None,
                completion_gate: None,
                loop_reminders: false,
                repetition_guard: false,
                output_limit_recovery: false,
                empty_answer_recovery: false,
                task_reminder_interval: None,
            }),
        }
    }
    /// Enable reminders for read loops, blank responses, the last two tool calls,
    /// tool error and no-progress streaks one step from stopping, and the last work turn
    /// with tools available.
    pub fn try_with_loop_reminders(mut self) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner)
            .ok_or_else(|| Error::Invalid("configure reminders before sharing runtime".into()))?;
        inner.loop_reminders = true;
        Ok(self)
    }
    /// Interrupt sustained exact repetition in model text or reasoning.
    pub fn try_with_repetition_guard(mut self) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner).ok_or_else(|| {
            Error::Invalid("configure repetition guard before sharing runtime".into())
        })?;
        inner.repetition_guard = true;
        Ok(self)
    }
    /// Retry one output-limited work response per run in read-only mode.
    pub fn try_with_output_limit_recovery(mut self) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner).ok_or_else(|| {
            Error::Invalid("configure output recovery before sharing runtime".into())
        })?;
        inner.output_limit_recovery = true;
        Ok(self)
    }
    /// Request a public answer after a reasoning-only response. Shares the
    /// read-only recovery allowance with output limit recovery.
    pub fn try_with_empty_answer_recovery(mut self) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner).ok_or_else(|| {
            Error::Invalid("configure output recovery before sharing runtime".into())
        })?;
        inner.empty_answer_recovery = true;
        Ok(self)
    }
    /// Remind the model of unchanged open plans at a host-selected interval.
    pub fn try_with_task_reminders(mut self, interval: NonZeroU32) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner)
            .ok_or_else(|| Error::Invalid("configure reminders before sharing runtime".into()))?;
        inner.task_reminder_interval = Some(interval);
        Ok(self)
    }
    /// Configure a trusted completion check before sharing the runtime.
    pub fn try_with_completion_gate(mut self, gate: CompletionGate) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner)
            .ok_or_else(|| Error::Invalid("configure completion before sharing runtime".into()))?;
        inner.completion_gate = Some(gate);
        Ok(self)
    }
    /// Configure derived indexes before cloning or registering sessions. Share
    /// the same cache handle with a FileStoreReader to serialize both surfaces.
    pub fn try_with_prepared_search(
        mut self,
        cache: kirin_search::PreparedSearchCache,
    ) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner)
            .ok_or_else(|| Error::Invalid("configure search before sharing runtime".into()))?;
        inner.prepared_search = Some(cache);
        Ok(self)
    }
    /// Configure before sharing. Each invocation binds retrieval to the complete
    /// host identity and session; the inner toolbox keeps its dynamic routing.
    pub fn try_with_spill(mut self, spill: kirin_spill::SpillConfig) -> Result<Self> {
        let inner = Arc::get_mut(&mut self.inner)
            .ok_or_else(|| Error::Invalid("configure spill before sharing runtime".into()))?;
        inner.spill = Some(spill);
        Ok(self)
    }
    fn scope(&self, session: String) -> Result<Scope> {
        Scope::try_new(ScopeData {
            principal: self.inner.host.principal.clone(),
            tenant: self.inner.host.tenant.clone(),
            session,
        })
    }
    pub async fn invoke(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
    ) -> Result<RunResult> {
        self.invoke_with_events(data, cancel, Arc::new(NoEvents))
            .await
    }
    /// Observations are tentative; the detached run retains mutation/read-back ownership.
    pub async fn invoke_with_events(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        events: Arc<dyn EventSink>,
    ) -> Result<RunResult> {
        self.start_admitted(data, cancel, events, None, None)?
            .await
            .map_err(|_| Error::Adapter("run task failed".into()))?
    }
    /// Attach a host-authenticated inbox to this invocation only. Keep a clone
    /// to submit clarifications and check for undelivered input after the run.
    pub async fn invoke_with_steering(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        events: Arc<dyn EventSink>,
        steering: Arc<Steering>,
    ) -> Result<RunResult> {
        self.start_admitted(data, cancel, events, None, Some(steering))?
            .await
            .map_err(|_| Error::Adapter("run task failed".into()))?
    }
    fn start_admitted(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        events: Arc<dyn EventSink>,
        admission: Option<SessionAdmission>,
        steering: Option<Arc<Steering>>,
    ) -> Result<tokio::task::JoinHandle<Result<RunResult>>> {
        let scope = self.scope(data.session)?;
        if let Some(inbox) = &steering {
            inbox.validate_scope(&scope)?;
        }
        let key = scope.key()?;
        let input = RunInput::try_new(RunInputData {
            scope,
            prompt: data.prompt,
            invoke_skill_gestures: data.invoke_skill_gestures,
            skill_command: data.skill_command.map(SkillCommand::try_new).transpose()?,
            approved: data.approved,
            rejected: data.rejected,
            local_result: data.local_result,
            skills: data.skills,
            deactivate_skills: data.deactivate_skills,
        })?;
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("invocation requires a Tokio runtime".into()))?;
        let cancel = cancel.child_token();
        let adapters = {
            let mut active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed {
                return Err(Error::Cancelled);
            }
            if active
                .preparations
                .get(&key)
                .is_some_and(preparation::Slot::is_closing)
            {
                return Err(Error::Cancelled);
            }
            if active.runs.contains_key(&key) {
                return Err(Error::Conflict);
            }
            let adapters = match &self.inner.composition {
                Composition::Shared(adapters) => adapters.clone(),
                Composition::Sessions { .. } => active
                    .sessions
                    .get(&key)
                    .cloned()
                    .ok_or_else(|| Error::Invalid("session adapters not registered".into()))?,
            };
            // Published entries may still be announcing creation. User work
            // starts only after every accepted callback has finished.
            if active
                .preparations
                .get(&key)
                .is_some_and(preparation::Slot::is_setting_up)
            {
                return Err(Error::Conflict);
            }
            active.runs.insert(key.clone(), cancel.clone());
            let owner = active
                .registry
                .observation(&key)
                .map(|(reference, _)| reference);
            active.observations.insert(
                key.clone(),
                session_observation::RunObservation {
                    owner,
                    checkpoint: None,
                },
            );
            adapters
        };
        let registration = Registration {
            inner: self.inner.clone(),
            key,
            completed: false,
            adapters: Some(adapters),
        };
        let inner = self.inner.clone();
        // A disconnected client must not abort a mutation between dispatch and read-back.
        Ok(handle.spawn(async move {
            let mut registration = registration;
            let result = async {
                let adapters = registration.adapters.as_ref().ok_or(Error::Integrity)?;
                let observer = session_observation::RunObserver {
                    inner: &inner,
                    key: &registration.key,
                };
                let spill_tools = inner
                    .spill
                    .as_ref()
                    .map(|config| config.try_toolbox(input.scope.clone(), adapters.tools.clone()))
                    .transpose()?;
                let tools: &dyn Toolbox = spill_tools
                    .as_ref()
                    .map(|t| t as &dyn Toolbox)
                    .unwrap_or(adapters.tools.as_ref());
                let engine = Engine::try_new_observed(
                    EngineOptions {
                        model: adapters.model.as_ref(),
                        tools,
                        store: adapters.store(inner.store.as_ref()),
                        skills: adapters.skills.as_deref(),
                        events: events.as_ref(),
                        budget: inner.host.budget.clone(),
                        system: inner.host.system.clone(),
                    },
                    &observer,
                )?;
                let engine = match steering.as_deref() {
                    Some(inbox) => engine.with_steering(inbox),
                    None => engine,
                };
                let engine = match &inner.completion_gate {
                    Some(gate) => engine.with_completion_gate(gate),
                    None => engine,
                };
                let engine = match inner.task_reminder_interval {
                    Some(interval) => engine.with_task_reminders(interval),
                    None => engine,
                };
                let engine = if inner.loop_reminders {
                    engine.with_loop_reminders()
                } else {
                    engine
                };
                let engine = if inner.repetition_guard {
                    engine.with_repetition_guard()
                } else {
                    engine
                };
                let engine = if inner.output_limit_recovery {
                    engine.with_output_limit_recovery()
                } else {
                    engine
                };
                let engine = if inner.empty_answer_recovery {
                    engine.with_empty_answer_recovery()
                } else {
                    engine
                };
                match admission.or_else(|| adapters.durable.as_ref().map(|claim| claim.admission()))
                {
                    Some(admission) => engine.run_admitted(input, cancel, admission).await,
                    None => engine.run(input, cancel).await,
                }
            }
            .await;
            registration.complete()?;
            result
        }))
    }
    /// Permanently close admission, cancel every run, and join durable completion.
    /// Clones share shutdown. Dropping a waiter never aborts an accepted run.
    /// Failed adapter release or a panicked/interrupted worker makes shutdown
    /// permanently return Integrity. Clones join the same adapter release.
    pub async fn shutdown(&self) -> Result<()> {
        let mut changes = self.inner.changes.subscribe();
        let (tokens, sessions, observations) = {
            let mut active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
            active.closed = true;
            let observations = active.registry.detach_registrations();
            active.releasing_sessions |= !active.sessions.is_empty();
            (
                active
                    .runs
                    .values()
                    .chain(active.preparations.values().map(|slot| &slot.cancel))
                    .cloned()
                    .collect::<Vec<_>>(),
                std::mem::take(&mut active.sessions),
                observations,
            )
        };
        drop(observations);
        for token in tokens {
            token.cancel();
        }
        sessions::release_sessions(&self.inner, sessions);
        loop {
            changes.borrow_and_update();
            {
                let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
                if active.runs.is_empty()
                    && active.preparations.is_empty()
                    && !active.releasing_sessions
                {
                    return if active.failed {
                        Err(Error::Integrity)
                    } else {
                        Ok(())
                    };
                }
            }
            changes.changed().await.map_err(|_| Error::Integrity)?;
        }
    }
    pub fn cancel(&self, session: String) -> Result<bool> {
        let key = self.scope(session)?.key()?;
        let token = self
            .inner
            .active
            .lock()
            .map_err(|_| Error::Integrity)?
            .runs
            .get(&key)
            .cloned();
        if let Some(token) = token {
            token.cancel();
            Ok(true)
        } else {
            Ok(false)
        }
    }
    pub fn router(self, bearer: String) -> Result<Router> {
        if bearer.len() < 8 || bearer.len() > 4096 || bearer.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "HTTP bearer must contain 8..4096 non-control bytes".into(),
            ));
        }
        Ok(Router::new()
            .route(
                "/ping",
                get(|| async { Json(serde_json::json!({"status":"ok"})) }),
            )
            .route("/invocations", post(invoke))
            .route("/invocations/stream", post(streaming::invoke))
            .route("/cancel", post(cancel))
            .layer(DefaultBodyLimit::max(1_000_000))
            .with_state(self)
            .layer(middleware::from_fn_with_state(
                Arc::new(bearer),
                authenticate,
            )))
    }
}
async fn authenticate(State(secret): State<Arc<String>>, request: Request, next: Next) -> Response {
    let expected = format!("Bearer {secret}");
    let actual = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let mismatch = expected
        .as_bytes()
        .iter()
        .zip(actual.as_bytes())
        .fold(0u8, |d, (a, b)| d | (a ^ b));
    if expected.len() != actual.len() || mismatch != 0 {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    next.run(request).await
}
async fn invoke(State(runtime): State<Runtime>, Json(data): Json<InvocationData>) -> Response {
    match runtime.invoke(data, CancellationToken::new()).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => http_error(e),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelData {
    session: String,
}
async fn cancel(State(runtime): State<Runtime>, Json(data): Json<CancelData>) -> Response {
    match runtime.cancel(data.session) {
        Ok(found) => Json(serde_json::json!({"cancelled":found})).into_response(),
        Err(e) => http_error(e),
    }
}
fn http_error(error: Error) -> Response {
    let (status, code) = match error {
        Error::Invalid(_) | Error::Json(_) => (StatusCode::BAD_REQUEST, "invalid_input"),
        Error::Conflict => (StatusCode::CONFLICT, "session_busy"),
        Error::Cancelled => (StatusCode::REQUEST_TIMEOUT, "cancelled"),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "runtime_error"),
    };
    (status, Json(serde_json::json!({"error":code}))).into_response()
}
mod demo;
pub use demo::demo;
mod mcp_server;
pub use mcp_server::{McpSessionQueries, serve_mcp, serve_mcp_with_sessions};

mod streaming;
pub use streaming::{
    InvocationStream, InvocationStreamError, InvocationStreamItem, write_headless_error,
};
