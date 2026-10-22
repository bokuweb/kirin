//! Host-bound invocation API. Configuration and request DTOs are untrusted until validated.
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
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    model: Arc<dyn Model>,
    tools: Arc<dyn Toolbox>,
    store: Arc<dyn CheckpointStore>,
    skills: Option<Arc<dyn SkillSource>>,
    active: Mutex<BTreeMap<String, CancellationToken>>,
}
#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}
struct Registration {
    inner: Arc<Inner>,
    key: String,
}
impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut active) = self.inner.active.lock() {
            active.remove(&self.key);
        }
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
        Ok(Self {
            inner: Arc::new(Inner {
                host,
                model,
                tools,
                store,
                skills,
                active: Mutex::new(BTreeMap::new()),
            }),
        })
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
        self.start(data, cancel, events)?
            .await
            .map_err(|_| Error::Adapter("run task failed".into()))?
    }
    fn start(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        events: Arc<dyn EventSink>,
    ) -> Result<tokio::task::JoinHandle<Result<RunResult>>> {
        self.start_admitted(data, cancel, events, None)
    }
    fn start_admitted(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        events: Arc<dyn EventSink>,
        admission: Option<SessionAdmission>,
    ) -> Result<tokio::task::JoinHandle<Result<RunResult>>> {
        let scope = self.scope(data.session)?;
        let key = scope.key()?;
        let input = RunInput::try_new(RunInputData {
            scope,
            prompt: data.prompt,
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
        {
            let mut active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.contains_key(&key) {
                return Err(Error::Conflict);
            }
            active.insert(key.clone(), cancel.clone());
        }
        let registration = Registration {
            inner: self.inner.clone(),
            key,
        };
        let inner = self.inner.clone();
        // A disconnected client must not abort a mutation between dispatch and read-back.
        Ok(handle.spawn(async move {
            let _registration = registration;
            let engine = Engine::try_new(EngineOptions {
                model: inner.model.as_ref(),
                tools: inner.tools.as_ref(),
                store: inner.store.as_ref(),
                skills: inner.skills.as_deref(),
                events: events.as_ref(),
                budget: inner.host.budget.clone(),
                system: inner.host.system.clone(),
            })?;
            match admission {
                Some(admission) => engine.run_admitted(input, cancel, admission).await,
                None => engine.run(input, cancel).await,
            }
        }))
    }
    pub fn cancel(&self, session: String) -> Result<bool> {
        let key = self.scope(session)?.key()?;
        let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
        if let Some(token) = active.get(&key) {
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
pub use mcp_server::serve_mcp;

mod streaming;
pub use streaming::{
    InvocationStream, InvocationStreamError, InvocationStreamItem, write_headless_error,
};
