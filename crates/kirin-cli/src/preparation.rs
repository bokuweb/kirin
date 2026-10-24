//! Unpublished, cancellation-safe session composition with owned async rollback.
use crate::{
    Inner, Runtime, SessionRef,
    lifecycle::{Announcements, SessionLifecycle, SessionStartSource},
    sessions::{Adapters, Composition, occupied},
};
use futures::FutureExt;
use kirin_core::*;
use kirin_runtime::{RuntimeScope, ScopeEffect, ScopedRuntime};
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Weak},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub(super) struct Slot {
    pub(super) cancel: CancellationToken,
    identity: Arc<()>,
    closing: bool,
    setting_up: bool,
}
impl Slot {
    pub(super) fn is_closing(&self) -> bool {
        self.closing || self.cancel.is_cancelled()
    }
    pub(super) fn is_setting_up(&self) -> bool {
        self.setting_up
    }
}

// Runs synchronously at the scope's close boundary, outside its owner lock.
// Mark exact host admission closed before waking cancellation listeners. The
// returned future joins setup, commit and accepted runs before removing providers.
fn close_scope(
    inner: Weak<Inner>,
    key: String,
    identity: Arc<()>,
    cancel: CancellationToken,
) -> impl Future<Output = Result<()>> + Send + 'static {
    let selected = inner.upgrade().and_then(|inner| {
        let (matches, token, failed) = {
            let mut active = inner.active.lock().unwrap_or_else(|e| e.into_inner());
            let matches = active.preparations.get_mut(&key).is_some_and(|slot| {
                if !Arc::ptr_eq(&slot.identity, &identity) {
                    return false;
                }
                slot.closing = true;
                true
            });
            (
                matches,
                if matches {
                    active.runs.get(&key).cloned()
                } else {
                    None
                },
                inner.active.is_poisoned(),
            )
        };
        matches.then_some((inner, token, failed))
    });
    cancel.cancel();
    if let Some((_, Some(token), _)) = &selected {
        token.cancel();
    }
    async move {
        let Some((inner, _, failed)) = selected else {
            return Ok(());
        };
        let mut changes = inner.changes.subscribe();
        loop {
            changes.borrow_and_update();
            let pending = {
                let active = inner.active.lock().unwrap_or_else(|e| e.into_inner());
                active.preparations.get(&key).is_some_and(|slot| {
                    Arc::ptr_eq(&slot.identity, &identity)
                        && (slot.setting_up || active.runs.contains_key(&key))
                })
            };
            if !pending {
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

/// Trusted setup capability for one host. The isolated scope owns registrations
/// and async effects; use effect cleanups to shut down transports and workers.
/// Setup must observe cancellation and finish before shutdown can join rollback.
pub struct SessionSetup {
    inner: Arc<Inner>,
    scope: RuntimeScope,
    cancel: CancellationToken,
    identity: Arc<()>,
    durable: Option<Arc<crate::durable::ClaimedStore>>,
    checkpoint: Option<Checkpoint>,
}
impl SessionSetup {
    /// Scope closure cancels and joins setup, commit and accepted invocations
    /// before removing providers. From inside setup/commit, use `request_close`
    /// and return; awaiting `dispose` there would join the calling work itself.
    pub fn scope(&self) -> &RuntimeScope {
        &self.scope
    }
    /// Cooperative cancellation, requested by scope closure, final handle drop, dispose or shutdown.
    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancel
    }
    /// Detached validated checkpoint loaded before setup. New durable sessions
    /// expose a bound revision-zero checkpoint; ordinary preparations return None.
    pub fn checkpoint(&self) -> Option<&Checkpoint> {
        self.checkpoint.as_ref()
    }
    /// Register a listener for this exact preparation's automatic routing subject.
    /// Requires a host configured with `try_new_scoped_with_lifecycle`. Scope
    /// closure removes local listeners before disposal announcements; global
    /// listeners remain available for those announcements. Accepted snapshots
    /// finish even after removal. Dropping the receipt does not unregister it.
    pub fn try_listen_lifecycle(
        &self,
        listener: Arc<dyn SessionLifecycle>,
    ) -> Result<kirin_runtime::ScopeRegistration> {
        let registry = self.inner.lifecycle.as_ref().ok_or_else(|| {
            Error::Invalid("automatic session lifecycle is not configured".into())
        })?;
        registry.listen_in(&self.scope, listener)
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
            durable: self.durable.clone(),
        });
        validate(&self.inner, &adapters)?;
        Ok(PreparedSessionAdapters {
            inner: Arc::downgrade(&self.inner),
            identity: Arc::downgrade(&self.identity),
            adapters,
            commit: None,
            lifecycle: self
                .inner
                .lifecycle
                .as_ref()
                .map(|registry| registry.observer(&self.scope))
                .transpose()?,
            parent: None,
        })
    }
}
/// Checked setup result bound to one preparation. Construction requires a SessionSetup.
pub struct PreparedSessionAdapters {
    inner: Weak<Inner>,
    identity: Weak<()>,
    adapters: Arc<Adapters>,
    commit: Option<Box<dyn FnOnce() -> Result<()> + Send>>,
    lifecycle: Option<Arc<dyn SessionLifecycle>>,
    parent: Option<SessionRef>,
}
impl PreparedSessionAdapters {
    /// Declare one exact host-local agent owner. This registry relation does not
    /// inherit Skills/MCP providers, join lifetimes or change persisted lineage.
    /// Use `try_prepare_session_in` for caller-owned lifetime. A detached parent's
    /// checked reference remains valid and never retargets a replacement with the
    /// same session id. Foreign-host references and duplicate parents are invalid.
    pub fn try_with_parent(mut self, parent: &SessionRef) -> Result<Self> {
        if self.parent.is_some() {
            return Err(Error::Invalid("duplicate session parent".into()));
        }
        if !parent.belongs_to(&self.inner) {
            return Err(Error::Invalid("foreign session parent".into()));
        }
        self.parent = Some(parent.clone());
        Ok(self)
    }
    /// Attach one host lifecycle adapter. Creation announcements run serially
    /// after commit and durable creation, before `ready` or invocation admission.
    /// Every announcement begun is paired during rollback/disposal, after runs,
    /// scope cleanup and durable lease release. Duplicate attachment is invalid.
    pub fn try_with_lifecycle(mut self, lifecycle: Arc<dyn SessionLifecycle>) -> Result<Self> {
        if self.lifecycle.is_some() {
            return Err(Error::Invalid("duplicate session lifecycle adapter".into()));
        }
        self.lifecycle = Some(lifecycle);
        Ok(self)
    }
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
        store: adapters.store(inner.store.as_ref()),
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
    ownership: Option<ScopeEffect>,
}
impl SessionPreparation {
    /// Setup errors and panics become Integrity, after rollback has finished.
    /// Cancellation before publication becomes Cancelled. Successful publication
    /// stays observable even after disposal; this is not a current-liveness probe.
    pub async fn ready(&self) -> Result<()> {
        let mut changes = self.changes.subscribe();
        loop {
            let setup = changes.borrow_and_update().setup;
            match setup {
                SetupResult::Ready => return Ok(()),
                SetupResult::Cancelled => {
                    self.join_owner().await?;
                    return Err(Error::Cancelled);
                }
                SetupResult::Failed => {
                    self.join_owner().await?;
                    return Err(Error::Integrity);
                }
                SetupResult::Pending => {}
            }
            changes.changed().await.map_err(|_| Error::Integrity)?;
        }
    }
    /// Stop new admissions, cancel accepted runs, and join their completion before
    /// disposing the isolated scope. The exact slot remains reserved until done.
    pub async fn dispose(&self) -> Result<()> {
        self.lease.cancel.cancel();
        let result = finished(&self.changes).await;
        let ownership = self.join_owner().await;
        result.and(ownership)
    }
    async fn join_owner(&self) -> Result<()> {
        if let Some(ownership) = &self.ownership {
            ownership.dispose().await?;
        }
        Ok(())
    }
}

// Does not retain the public handle lease: dropping its final clone must still
// cancel, even when the parent keeps ownership of the completion future.
async fn finished(changes: &watch::Sender<State>) -> Result<()> {
    let mut changes = changes.subscribe();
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

impl Runtime {
    /// Reserve an exact session slot before calling setup on an owned Tokio task.
    /// Nothing is invocable until awaited setup and adapter validation succeed.
    /// Setup/rollback are retained when a waiter disappears. No persistence is
    /// created/deleted by this composition transaction. Each scope has 256 slots,
    /// one reserved for host closure.
    pub fn try_prepare_session<F, Fut>(
        &self,
        session: String,
        setup: F,
    ) -> Result<SessionPreparation>
    where
        F: FnOnce(SessionSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
    {
        self.prepare(None, session, None, setup)
    }

    /// Prepare under caller-owned lifetime admission. Spends one parent slot
    /// until the full session, including durable ownership, has closed. Skills
    /// and MCP routing remain isolated. Parent closure/final drop cancels and
    /// joins the preparation; explicit preparation disposal releases its slot.
    /// From setup/commit, request parent closure and return instead of awaiting it.
    pub fn try_prepare_session_in<F, Fut>(
        &self,
        parent: &RuntimeScope,
        session: String,
        setup: F,
    ) -> Result<SessionPreparation>
    where
        F: FnOnce(SessionSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
    {
        self.prepare(Some(parent), session, None, setup)
    }

    /// Acquire durable write ownership and validate create/resume admission before
    /// calling unpublished setup. Create persists its empty bound checkpoint only
    /// after setup and final commit succeed. Disposal retains history and releases
    /// ownership after runs and scope cleanup finish. Setup failures surface through
    /// `ready` as Integrity. Resume commits interrupted-tool repair before setup;
    /// later setup/commit failure retains that repair. Waiting approval/local calls
    /// remain pending. Reopening already repaired history does not advance revision.
    /// Cancellation during an accepted save joins it and may leave committed history.
    pub fn try_prepare_durable_session<F, Fut>(
        &self,
        session: String,
        admission: SessionAdmission,
        setup: F,
    ) -> Result<SessionPreparation>
    where
        F: FnOnce(SessionSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
    {
        self.prepare(None, session, Some(admission), setup)
    }

    /// Durable preparation with the caller-owned lifetime semantics of
    /// `try_prepare_session_in`. Parent disposal joins backing lease release,
    /// including cancelled accepted loads/saves and failed setup rollback.
    pub fn try_prepare_durable_session_in<F, Fut>(
        &self,
        parent: &RuntimeScope,
        session: String,
        admission: SessionAdmission,
        setup: F,
    ) -> Result<SessionPreparation>
    where
        F: FnOnce(SessionSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
    {
        self.prepare(Some(parent), session, Some(admission), setup)
    }

    fn prepare<F, Fut>(
        &self,
        parent: Option<&RuntimeScope>,
        session: String,
        admission: Option<SessionAdmission>,
        setup: F,
    ) -> Result<SessionPreparation>
    where
        F: FnOnce(SessionSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
    {
        let scope = self.scope(session)?;
        let key = scope.key()?;
        let Composition::Sessions { capacity } = self.inner.composition else {
            return Err(Error::Invalid("runtime uses shared adapters".into()));
        };
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("session preparation requires a Tokio runtime".into()))?;
        let owner = match &self.inner.lifecycle {
            Some(registry) => registry.try_scope()?,
            None => ScopedRuntime::try_new(256, 0)?
                .try_scope(kirin_skills::SkillLayer::default(), 256)?,
        };
        let cancel = CancellationToken::new();
        let identity = Arc::new(());
        let reference = SessionRef::try_new(&self.inner, scope.clone(), identity.clone())?;
        owner.try_before_close({
            let inner = Arc::downgrade(&self.inner);
            let key = key.clone();
            let identity = identity.clone();
            let cancel = cancel.clone();
            move || close_scope(inner, key, identity, cancel)
        })?;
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
            active.preparations.insert(
                key.clone(),
                Slot {
                    cancel: cancel.clone(),
                    identity: identity.clone(),
                    closing: false,
                    setting_up: true,
                },
            );
        }
        let changes = watch::channel(State {
            setup: SetupResult::Pending,
            finished: None,
        })
        .0;
        let mut preparation = SessionPreparation {
            lease: Arc::new(Lease {
                cancel: cancel.clone(),
            }),
            changes: changes.clone(),
            ownership: None,
        };
        let mut guard = Completion {
            inner: self.inner.clone(),
            key,
            reference,
            slot_identity: identity,
            changes,
            completed: false,
        };
        let ownership = if let Some(parent) = parent {
            let inner = Arc::downgrade(&guard.inner);
            let key = guard.key.clone();
            let identity = guard.slot_identity.clone();
            let cancel = cancel.clone();
            let changes = preparation.changes.clone();
            match parent.try_effect(move |effect| {
                // Install synchronously before the task or any user setup starts.
                // Parent ownership covers more than the isolated scope: its
                // cancellation barrier, lease release and host-slot removal too.
                let registered = effect.defer(move || {
                    let boundary = close_scope(inner, key, identity, cancel);
                    async move {
                        let boundary = boundary.await;
                        let complete = finished(&changes).await;
                        boundary.and(complete)
                    }
                });
                async move { registered }
            }) {
                Ok(effect) => Some(effect),
                Err(error) => {
                    guard.finish(SetupResult::Cancelled, false);
                    return Err(error);
                }
            }
        } else {
            None
        };
        preparation.ownership = ownership.clone();
        executor.spawn(async move {
            let _ = AssertUnwindSafe(run(guard, owner, cancel, admission, setup, &ownership))
                .catch_unwind()
                .await;
            // Do not leave a completed preparation spending a parent slot, even
            // when all external preparation handles have been dropped.
            if let Some(ownership) = ownership {
                let _ = ownership.dispose().await;
            }
        });
        Ok(preparation)
    }
}

struct Completion {
    inner: Arc<Inner>,
    key: String,
    reference: SessionRef,
    slot_identity: Arc<()>,
    changes: watch::Sender<State>,
    completed: bool,
}
impl Completion {
    fn finish(&mut self, setup: SetupResult, failed: bool) {
        let observation = {
            let mut active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
            active.preparations.remove(&self.key);
            let observation = active.registry.detach(&self.reference);
            active.failed |= failed;
            observation
        };
        drop(observation);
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

// Clear only this preparation's setup/commit join, including unwind or task abort.
struct SetupCompletion {
    inner: Arc<Inner>,
    key: String,
    identity: Arc<()>,
}
impl Drop for SetupCompletion {
    fn drop(&mut self) {
        {
            let mut active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = active.preparations.get_mut(&self.key)
                && Arc::ptr_eq(&slot.identity, &self.identity)
            {
                slot.setting_up = false;
            }
        }
        self.inner.changes.send_replace(());
    }
}

async fn run<F, Fut>(
    mut guard: Completion,
    owner: RuntimeScope,
    cancel: CancellationToken,
    admission: Option<SessionAdmission>,
    setup: F,
    ownership: &Option<ScopeEffect>,
) where
    F: FnOnce(SessionSetup) -> Fut + Send + 'static,
    Fut: Future<Output = Result<PreparedSessionAdapters>> + Send + 'static,
{
    let identity = Arc::new(());
    let setup_completion = SetupCompletion {
        inner: guard.inner.clone(),
        key: guard.key.clone(),
        identity: guard.slot_identity.clone(),
    };
    let mut durable = None;
    let mut announcements = None;
    // Catch both factory and future panics, retaining ownership of rollback.
    let prepared = AssertUnwindSafe(async {
        if let Some(ownership) = ownership {
            ownership.ready().await?;
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut checkpoint = if let Some(admission) = admission.as_ref() {
            let claim = crate::durable::ClaimedStore::try_new(
                guard.inner.store.clone(),
                guard.key.clone(),
                admission.clone(),
            )
            .await?;
            // Retain backing ownership before fallible load/validation, so even
            // a rejected admission reports lease-release failures during cleanup.
            durable = Some(claim.clone());
            let mut checkpoint = admission.try_checkpoint(claim.load(&guard.key).await?)?;
            if checkpoint
                .session_scope
                .as_ref()
                .is_some_and(|scope| scope != guard.reference.scope())
            {
                return Err(Error::Integrity);
            }
            if admission.mode == SessionMode::Create {
                checkpoint = checkpoint.try_bind_session(guard.reference.scope())?;
            }
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if admission.mode == SessionMode::Adopt && checkpoint.repair_interrupted() > 0 {
                // Repair belongs to recovery, before unpublished user setup. Never
                // dispatch uncertain calls. Keep the accepted write joined even if
                // cancellation arrives, then expose its committed revision to setup.
                let revision = claim
                    .save(&guard.key, checkpoint.revision, &checkpoint)
                    .await?;
                let mut data = checkpoint.into_data();
                data.revision = revision;
                checkpoint = Checkpoint::try_new(data)?;
            }
            Some(checkpoint)
        } else {
            None
        };
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let mut prepared = setup(SessionSetup {
            inner: guard.inner.clone(),
            scope: owner.clone(),
            cancel: cancel.clone(),
            identity: identity.clone(),
            durable: durable.clone(),
            checkpoint: checkpoint.clone(),
        })
        .await?;
        if !Weak::ptr_eq(&prepared.identity, &Arc::downgrade(&identity)) {
            return Err(Error::Invalid("foreign session preparation".into()));
        }
        validate(&guard.inner, &prepared.adapters)?;
        {
            let active = guard.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed
                || cancel.is_cancelled()
                || active
                    .preparations
                    .get(&guard.key)
                    .is_none_or(Slot::is_closing)
            {
                return Err(Error::Cancelled);
            }
        }
        if let Some(commit) = prepared.commit.take() {
            commit()?;
            // A commit can finish wiring mutable providers. Check the resulting
            // adapter set before admitting invocations, not just its setup state.
            validate(&guard.inner, &prepared.adapters)?;
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if admission
            .as_ref()
            .is_some_and(|admission| admission.mode == SessionMode::Create)
        {
            let claim = durable.as_ref().ok_or(Error::Integrity)?;
            let initial = checkpoint.take().ok_or(Error::Integrity)?;
            let revision = claim.save(&guard.key, 0, &initial).await?;
            let mut data = initial.into_data();
            data.revision = revision;
            checkpoint = Some(Checkpoint::try_new(data)?);
        }
        if let Some(sink) = prepared.lifecycle.take() {
            let source = match admission.as_ref().map(|admission| admission.mode) {
                None => SessionStartSource::Prepared,
                Some(SessionMode::Create) => SessionStartSource::Created,
                Some(SessionMode::Adopt) => SessionStartSource::Resumed,
            };
            announcements = Some(Announcements::try_new(
                sink,
                guard.reference.clone(),
                source,
                cancel.clone(),
            )?);
        }
        // A live cut is host-bound even when an adopted legacy checkpoint is not.
        // Binding this detached view must not rewrite durable recovery history.
        let checkpoint = checkpoint
            .map(|checkpoint| checkpoint.try_bind_session(guard.reference.scope()))
            .transpose()?
            .map(Arc::new);
        {
            let mut active = guard.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed
                || cancel.is_cancelled()
                || active
                    .preparations
                    .get(&guard.key)
                    .is_none_or(Slot::is_closing)
            {
                return Err(Error::Cancelled);
            }
            active
                .sessions
                .insert(guard.key.clone(), prepared.adapters.clone());
            active.registry.publish(
                guard.reference.clone(),
                prepared.parent.take(),
                true,
                checkpoint,
            );
        }
        guard.inner.changes.send_replace(());
        if let Some(announcements) = &mut announcements {
            announcements.create().await?;
        }
        {
            let mut active = guard.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed
                || cancel.is_cancelled()
                || active
                    .preparations
                    .get(&guard.key)
                    .is_none_or(Slot::is_closing)
            {
                return Err(Error::Cancelled);
            }
            active
                .preparations
                .get_mut(&guard.key)
                .ok_or(Error::Integrity)?
                .setting_up = false;
            guard
                .changes
                .send_modify(|state| state.setup = SetupResult::Ready);
        }
        Ok(prepared.adapters)
    })
    .catch_unwind()
    .await;
    drop(setup_completion);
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
    let claim_failed = catch_unwind(AssertUnwindSafe(|| {
        if let Some(claim) = durable {
            claim.close();
        }
    }))
    .is_err();
    let observation = {
        let mut active = guard.inner.active.lock().unwrap_or_else(|e| e.into_inner());
        active.registry.detach(&guard.reference)
    };
    drop(observation);
    let announcement_failed = if let Some(announcements) = &announcements {
        announcements.dispose().await.is_err()
    } else {
        false
    };
    let sink_failed = catch_unwind(AssertUnwindSafe(|| drop(announcements))).is_err();
    let failed = release_failed
        || removed_failed
        || cleanup_failed
        || claim_failed
        || announcement_failed
        || sink_failed;
    guard.finish(if failed { SetupResult::Failed } else { outcome }, failed);
}
