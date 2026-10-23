//! Unpublished, cancellation-safe session composition with owned async rollback.
use crate::{
    Inner, Runtime,
    sessions::{Adapters, Composition, occupied},
};
use futures::FutureExt;
use kirin_core::*;
use kirin_runtime::{RuntimeScope, ScopedRuntime};
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Weak},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Trusted setup capability for one host. The isolated scope owns registrations
/// and async effects; use effect cleanups to shut down transports and workers.
/// Setup must observe cancellation and finish before shutdown can join rollback.
pub struct SessionSetup {
    inner: Arc<Inner>,
    scope: RuntimeScope,
    cancel: CancellationToken,
    identity: Arc<()>,
}
impl SessionSetup {
    pub fn scope(&self) -> &RuntimeScope {
        &self.scope
    }
    /// Cooperative cancellation, requested by final handle drop, dispose or shutdown.
    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancel
    }
    /// Validate the complete adapter set against this host. The private result is
    /// bound to this exact preparation; it is revalidated immediately before publication.
    pub fn try_adapters(
        &self,
        model: Arc<dyn Model>,
        tools: Arc<dyn Toolbox>,
        skills: Option<Arc<dyn SkillSource>>,
    ) -> Result<PreparedSessionAdapters> {
        let adapters = Arc::new(Adapters {
            model,
            tools,
            skills,
        });
        validate(&self.inner, &adapters)?;
        Ok(PreparedSessionAdapters {
            identity: Arc::downgrade(&self.identity),
            adapters,
            commit: None,
        })
    }
}
/// Checked setup result bound to one preparation. Construction requires a SessionSetup.
pub struct PreparedSessionAdapters {
    identity: Weak<()>,
    adapters: Arc<Adapters>,
    commit: Option<Box<dyn FnOnce() -> Result<()> + Send>>,
}
impl PreparedSessionAdapters {
    /// Attach one synchronous final validation/wiring callback. It runs once,
    /// after awaited setup and initial revalidation, while still unpublished and
    /// outside host locks. Duplicate attachment is rejected without executing it.
    ///
    /// Failure or panic rolls the scope back. Cancellation already observed before
    /// commit skips it; cancellation during commit prevents publication and waits
    /// for commit plus rollback. Register compensating cleanup in the setup scope
    /// before external mutations. Commit must finish promptly and cannot await.
    pub fn try_with_commit<F>(mut self, commit: F) -> Result<Self>
    where
        F: FnOnce() -> Result<()> + Send + 'static,
    {
        if self.commit.is_some() {
            return Err(Error::Invalid(
                "duplicate session publication commit".into(),
            ));
        }
        self.commit = Some(Box::new(commit));
        Ok(self)
    }
}
fn validate(inner: &Inner, adapters: &Adapters) -> Result<()> {
    Engine::try_new(EngineOptions {
        model: adapters.model.as_ref(),
        tools: adapters.tools.as_ref(),
        skills: adapters.skills.as_deref(),
        store: inner.store.as_ref(),
        events: &NoEvents,
        budget: inner.host.budget.clone(),
        system: inner.host.system.clone(),
    })?;
    Ok(())
}

#[derive(Clone, Copy)]
enum SetupResult {
    Pending,
    Ready,
    Cancelled,
    Failed,
}
#[derive(Clone, Copy)]
struct State {
    setup: SetupResult,
    finished: Option<bool>,
}
struct Lease {
    cancel: CancellationToken,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Shared preparation and cleanup completion. Final handle drop requests closure.
/// `ready` retains the setup result; `dispose` joins cleanup even if its waiter
/// was cancelled earlier. Keep Tokio alive through explicit disposal/shutdown.
#[derive(Clone)]
#[must_use = "dropping the last preparation handle requests rollback or cleanup"]
pub struct SessionPreparation {
    lease: Arc<Lease>,
    changes: watch::Sender<State>,
}
impl SessionPreparation {
    /// Setup errors and panics become Integrity, after rollback has finished.
    /// Cancellation before publication becomes Cancelled. Successful publication
    /// stays observable even after disposal; this is not a current-liveness probe.
    pub async fn ready(&self) -> Result<()> {
        let mut changes = self.changes.subscribe();
        loop {
            match changes.borrow_and_update().setup {
                SetupResult::Ready => return Ok(()),
                SetupResult::Cancelled => return Err(Error::Cancelled),
                SetupResult::Failed => return Err(Error::Integrity),
                SetupResult::Pending => {}
            }
            changes.changed().await.map_err(|_| Error::Integrity)?;
        }
    }
    /// Stop new admissions, cancel accepted runs, and join their completion before
    /// disposing the isolated scope. The exact slot remains reserved until done.
    pub async fn dispose(&self) -> Result<()> {
        self.lease.cancel.cancel();
        let mut changes = self.changes.subscribe();
        loop {
            if let Some(failed) = changes.borrow_and_update().finished {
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

impl Runtime {
    /// Reserve an exact session slot before calling setup on an owned Tokio task.
    /// Nothing is invocable until awaited setup and adapter validation succeed.
    /// Setup/rollback are retained when a waiter disappears. No persistence is
    /// created/deleted by this composition transaction. Each scope has 256 slots.
    pub fn try_prepare_session<F, Fut>(
        &self,
        session: String,
        setup: F,
    ) -> Result<SessionPreparation>
    where
        F: FnOnce(SessionSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
    {
        let key = self.scope(session)?.key()?;
        let Composition::Sessions { capacity } = self.inner.composition else {
            return Err(Error::Invalid("runtime uses shared adapters".into()));
        };
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("session preparation requires a Tokio runtime".into()))?;
        let owner =
            ScopedRuntime::try_new(256, 0)?.try_scope(kirin_skills::SkillLayer::default(), 256)?;
        let cancel = CancellationToken::new();
        {
            let mut active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed {
                return Err(Error::Cancelled);
            }
            if active.sessions.contains_key(&key)
                || active.preparations.contains_key(&key)
                || active.runs.contains_key(&key)
            {
                return Err(Error::Conflict);
            }
            if occupied(&active) == capacity {
                return Err(Error::Invalid("session adapter capacity exceeded".into()));
            }
            active.preparations.insert(key.clone(), cancel.clone());
        }
        let changes = watch::channel(State {
            setup: SetupResult::Pending,
            finished: None,
        })
        .0;
        let preparation = SessionPreparation {
            lease: Arc::new(Lease {
                cancel: cancel.clone(),
            }),
            changes: changes.clone(),
        };
        let guard = Completion {
            inner: self.inner.clone(),
            key,
            changes,
            completed: false,
        };
        executor.spawn(async move {
            run(guard, owner, cancel, setup).await;
        });
        Ok(preparation)
    }
}

struct Completion {
    inner: Arc<Inner>,
    key: String,
    changes: watch::Sender<State>,
    completed: bool,
}
impl Completion {
    fn finish(&mut self, setup: SetupResult, failed: bool) {
        {
            let mut active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
            active.preparations.remove(&self.key);
            active.failed |= failed;
        }
        self.changes.send_modify(|state| {
            if matches!(state.setup, SetupResult::Pending) {
                state.setup = setup;
            }
            state.finished = Some(failed);
        });
        self.completed = true;
        self.inner.changes.send_replace(());
    }
}
impl Drop for Completion {
    fn drop(&mut self) {
        if !self.completed {
            let removed = {
                let mut active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
                active.sessions.remove(&self.key)
            };
            let _ = catch_unwind(AssertUnwindSafe(|| drop(removed)));
            self.finish(SetupResult::Failed, true);
        }
    }
}

async fn run<F, Fut>(
    mut guard: Completion,
    owner: RuntimeScope,
    cancel: CancellationToken,
    setup: F,
) where
    F: FnOnce(SessionSetup) -> Fut + Send + 'static,
    Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
{
    let identity = Arc::new(());
    // Catch both factory and future panics, retaining ownership of rollback.
    let prepared = AssertUnwindSafe(async {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut prepared = setup(SessionSetup {
            inner: guard.inner.clone(),
            scope: owner.clone(),
            cancel: cancel.clone(),
            identity: identity.clone(),
        })
        .await?;
        if !Weak::ptr_eq(&prepared.identity, &Arc::downgrade(&identity)) {
            return Err(Error::Invalid("foreign session preparation".into()));
        }
        validate(&guard.inner, &prepared.adapters)?;
        {
            let active = guard.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed || cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
        }
        if let Some(commit) = prepared.commit.take() {
            commit()?;
            // A commit can finish wiring mutable providers. Check the resulting
            // adapter set before admitting invocations, not just its setup state.
            validate(&guard.inner, &prepared.adapters)?;
        }
        {
            let mut active = guard.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed || cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            active
                .sessions
                .insert(guard.key.clone(), prepared.adapters.clone());
            guard
                .changes
                .send_modify(|state| state.setup = SetupResult::Ready);
        }
        Ok(prepared.adapters)
    })
    .catch_unwind()
    .await;
    let (adapters, outcome) = match prepared {
        Ok(Ok(adapters)) => (Some(adapters), SetupResult::Ready),
        Ok(Err(Error::Cancelled)) => (None, SetupResult::Cancelled),
        _ => (None, SetupResult::Failed),
    };
    if adapters.is_some() {
        cancel.cancelled().await;
    }
    cancel.cancel();
    let (removed, token) = {
        let mut active = guard.inner.active.lock().unwrap_or_else(|e| e.into_inner());
        // The slot is reserved throughout setup/cleanup, so no replacement exists.
        (
            active.sessions.remove(&guard.key),
            active.runs.get(&guard.key).cloned(),
        )
    };
    let removed_failed = catch_unwind(AssertUnwindSafe(|| drop(removed))).is_err();
    if let Some(token) = token {
        token.cancel();
    }
    let mut changes = guard.inner.changes.subscribe();
    loop {
        changes.borrow_and_update();
        if !guard
            .inner
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .runs
            .contains_key(&guard.key)
        {
            break;
        }
        if changes.changed().await.is_err() {
            break;
        }
    }
    let release_failed = catch_unwind(AssertUnwindSafe(|| drop(adapters))).is_err();
    let cleanup_failed = AssertUnwindSafe(owner.dispose())
        .catch_unwind()
        .await
        .map_or(true, |result| result.is_err());
    guard.finish(
        if cleanup_failed || release_failed || removed_failed {
            SetupResult::Failed
        } else {
            outcome
        },
        release_failed || removed_failed || cleanup_failed,
    );
}
