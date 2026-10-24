//! Atomic publication of host-prepared per-session adapters.
use crate::{HostData, Inner, Runtime, SessionRef};
use kirin_core::*;
use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Weak},
};

pub(super) struct Adapters {
    pub model: Arc<dyn Model>,
    pub tools: Arc<dyn Toolbox>,
    pub skills: Option<Arc<dyn SkillSource>>,
    pub durable: Option<Arc<crate::durable::ClaimedStore>>,
}
impl Adapters {
    pub fn store<'a>(&'a self, fallback: &'a dyn CheckpointStore) -> &'a dyn CheckpointStore {
        self.durable.as_deref().map_or(fallback, |claim| claim)
    }
}
pub(super) enum Composition {
    Shared(Arc<Adapters>),
    Sessions { capacity: usize },
}

pub(super) fn release_sessions(inner: &Inner, sessions: BTreeMap<String, Arc<Adapters>>) {
    if sessions.is_empty() {
        return;
    }
    // Destructors may reenter the host. Release outside its lock, but keep all
    // shutdown waiters joined until release succeeds or records a sticky failure.
    let failed = catch_unwind(AssertUnwindSafe(|| drop(sessions))).is_err();
    {
        let mut active = inner.active.lock().unwrap_or_else(|e| e.into_inner());
        active.releasing_sessions = false;
        active.failed |= failed;
    }
    inner.changes.send_replace(());
}

impl Runtime {
    /// Create a host with explicit, bounded session composition and no fallback.
    /// Register each prepared session before invoking it. Host identity, budget,
    /// system instructions and persistence remain fixed across registrations.
    pub fn try_new_scoped(
        host: HostData,
        store: Arc<dyn CheckpointStore>,
        capacity: usize,
    ) -> Result<Self> {
        host.validate()?;
        if !(1..=4096).contains(&capacity) {
            return Err(Error::Invalid("session adapter capacity".into()));
        }
        Ok(Self::from_validated(
            host,
            store,
            Composition::Sessions { capacity },
            None,
        ))
    }

    /// Prepare sessions with automatically bound global and session-local lifecycle
    /// listeners. Each preparation receives a fresh routing subject, including
    /// same-name replacements and hosts sharing a registry. Synchronous
    /// `register_session` does not emit lifecycle events.
    pub fn try_new_scoped_with_lifecycle(
        host: HostData,
        store: Arc<dyn CheckpointStore>,
        capacity: usize,
        lifecycle: crate::SessionLifecycleRegistry,
    ) -> Result<Self> {
        host.validate()?;
        if !(1..=4096).contains(&capacity) {
            return Err(Error::Invalid("session adapter capacity".into()));
        }
        Ok(Self::from_validated(
            host,
            store,
            Composition::Sessions { capacity },
            Some(lifecycle),
        ))
    }

    /// Validate and publish a complete adapter set for this host's exact session.
    /// Publication is atomic with invocation admission and shutdown. An existing
    /// registration conflicts; remove it explicitly before publishing a replacement.
    /// Accepted runs retain their selected adapters, even if this registration is
    /// removed or replaced. Mutable adapter contents retain their own revalidation
    /// policies. This handle owns registration only; the host owns adapter cleanup.
    pub fn register_session(
        &self,
        session: String,
        model: Arc<dyn Model>,
        tools: Arc<dyn Toolbox>,
        skills: Option<Arc<dyn SkillSource>>,
    ) -> Result<SessionRegistration> {
        let scope = self.scope(session)?;
        let key = scope.key()?;
        let reference = SessionRef::try_new(&self.inner, scope, Arc::new(()))?;
        let Composition::Sessions { capacity } = self.inner.composition else {
            return Err(Error::Invalid("runtime uses shared adapters".into()));
        };
        // Host callbacks run before publication, outside the admission lock.
        Engine::try_new(EngineOptions {
            model: model.as_ref(),
            tools: tools.as_ref(),
            store: self.inner.store.as_ref(),
            skills: skills.as_deref(),
            events: &NoEvents,
            budget: self.inner.host.budget.clone(),
            system: self.inner.host.system.clone(),
        })?;
        let adapters = Arc::new(Adapters {
            model,
            tools,
            skills,
            durable: None,
        });
        let registration = SessionRegistration {
            inner: Arc::downgrade(&self.inner),
            key: key.clone(),
            adapters: Arc::downgrade(&adapters),
            reference: reference.clone(),
        };
        {
            let mut active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
            if active.closed {
                return Err(Error::Cancelled);
            }
            if active.sessions.contains_key(&key) || active.preparations.contains_key(&key) {
                return Err(Error::Conflict);
            }
            if occupied(&active) == capacity {
                return Err(Error::Invalid("session adapter capacity exceeded".into()));
            }
            active.sessions.insert(key, adapters);
            active.registry.publish(reference, None, false, None);
        }
        self.inner.changes.send_replace(());
        Ok(registration)
    }
}

/// Exact registration capability. Dropping it unregisters this adapter set.
/// It retains neither the runtime nor the adapters. Old handles cannot remove a
/// replacement, cancel accepted runs or delete durable session history.
#[must_use = "dropping the handle immediately unregisters the session adapters"]
pub struct SessionRegistration {
    inner: Weak<Inner>,
    key: String,
    adapters: Weak<Adapters>,
    reference: SessionRef,
}
impl SessionRegistration {
    /// Read-only identity; cloning it does not keep this registration alive.
    pub fn session(&self) -> &SessionRef {
        &self.reference
    }
    pub fn dispose(&self) -> Result<bool> {
        let Some(inner) = self.inner.upgrade() else {
            return Ok(false);
        };
        let (removed, observation) = {
            let mut active = inner.active.lock().map_err(|_| Error::Integrity)?;
            if active
                .sessions
                .get(&self.key)
                .is_some_and(|current| Weak::ptr_eq(&self.adapters, &Arc::downgrade(current)))
            {
                let observation = active.registry.detach(&self.reference);
                (active.sessions.remove(&self.key), observation)
            } else {
                (None, None)
            }
        };
        drop(observation);
        inner.changes.send_replace(());
        Ok(removed.is_some())
    }
}
impl Drop for SessionRegistration {
    fn drop(&mut self) {
        let _ = self.dispose();
    }
}

pub(super) fn occupied(active: &crate::Active) -> usize {
    active.sessions.len()
        + active
            .preparations
            .keys()
            .filter(|key| !active.sessions.contains_key(*key))
            .count()
}
