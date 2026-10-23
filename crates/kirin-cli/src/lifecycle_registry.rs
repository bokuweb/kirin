//! Automatic routing uses the preparation's actual owned scope, never caller IDs.
use crate::{ScopedSessionLifecycle, SessionLifecycle};
use kirin_core::{Error, Result};
use kirin_runtime::{RuntimeScope, ScopeRegistration, ScopedAnonymousRegistry, ScopedRuntime};
use kirin_skills::SkillLayer;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Shared, bounded global and session-local lifecycle composition. Clones and
/// configured hosts retain global registrations. All listeners together consume
/// `capacity` slots (1..=256); a preparation also has its usual 256 owner slots,
/// one reserved for its close barrier. Global listeners observe all configured
/// hosts; session-local listeners observe only their exact preparation.
#[derive(Clone)]
pub struct SessionLifecycleRegistry {
    inner: Arc<Registry>,
}
struct Registry {
    runtime: ScopedRuntime,
    listeners: ScopedAnonymousRegistry<dyn SessionLifecycle>,
    global: RuntimeScope,
    next_subject: AtomicU64,
}
impl SessionLifecycleRegistry {
    pub fn try_new(capacity: usize) -> Result<Self> {
        let runtime = ScopedRuntime::try_new(256, 0)?;
        let listeners = runtime.try_anonymous_registry(capacity)?;
        let global = runtime.try_scope(SkillLayer::default(), capacity)?;
        Ok(Self {
            inner: Arc::new(Registry {
                runtime,
                listeners,
                global,
                next_subject: AtomicU64::new(0),
            }),
        })
    }

    /// Append a global listener in publication order. Explicit receipt disposal
    /// removes it; dropping the receipt keeps it registered. Callbacks execute
    /// outside registry locks and may run concurrently for distinct sessions.
    pub fn try_listen(&self, listener: Arc<dyn SessionLifecycle>) -> Result<ScopeRegistration> {
        self.listen_in(&self.inner.global, listener)
    }

    pub(super) fn listen_in(
        &self,
        owner: &RuntimeScope,
        listener: Arc<dyn SessionLifecycle>,
    ) -> Result<ScopeRegistration> {
        owner.append_value(&self.inner.listeners, listener)
    }

    pub(super) fn observer(&self, owner: &RuntimeScope) -> Result<Arc<dyn SessionLifecycle>> {
        Ok(Arc::new(ScopedSessionLifecycle::try_new(
            &self.inner.listeners,
            owner,
        )?))
    }

    pub(super) fn try_scope(&self) -> Result<RuntimeScope> {
        let id = self
            .inner
            .next_subject
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| Error::Integrity)?;
        // Single-component subjects inherit only the global layer. Never reuse
        // a generation or consume permanent explicit topology-binding slots.
        self.inner
            .runtime
            .try_scope(SkillLayer::try_new(vec![format!("session-{id}")])?, 256)
    }
}
