//! Ordered, rollback-covered announcements for one checked preparation.
use crate::SessionRef;
use async_trait::async_trait;
use futures::FutureExt;
use kirin_core::{Error, Result, Scope};
use kirin_runtime::{RuntimeScope, ScopedAnonymousRegistry, ScopedAnonymousView};
use std::{panic::AssertUnwindSafe, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionLifecycleKind {
    SessionCreated,
    AgentCreated,
    AgentDisposed,
    SessionDisposed,
}

/// How this live binding was prepared, independent of its durable history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStartSource {
    Prepared,
    Created,
    Resumed,
}

/// Host-generated metadata. Only checked session admission can construct it.
#[derive(Clone, Debug)]
pub struct SessionLifecycleEvent {
    session: SessionRef,
    kind: SessionLifecycleKind,
    source: SessionStartSource,
}
impl SessionLifecycleEvent {
    pub fn scope(&self) -> &Scope {
        self.session.scope()
    }
    /// Exact host-issued generation, including after registry detachment. Retaining
    /// an event retains neither its host nor the preparation, adapters or lease.
    pub fn session(&self) -> &SessionRef {
        &self.session
    }
    pub fn kind(&self) -> SessionLifecycleKind {
        self.kind
    }
    pub fn source(&self) -> SessionStartSource {
        self.source
    }
}

/// Trusted host adapter. Events for one preparation are serial and joined;
/// distinct preparations may call this adapter concurrently. Creation failure
/// rolls back; disposal failure is sticky but never skips the remaining event.
///
/// Callbacks must finish cooperatively. They may request scope/parent closure,
/// but must return instead of awaiting disposal/shutdown that joins them. Drive
/// the session after `SessionPreparation::ready`, not from a creation callback.
#[async_trait]
pub trait SessionLifecycle: Send + Sync {
    async fn on_event(&self, event: SessionLifecycleEvent, cancel: CancellationToken)
    -> Result<()>;
}

/// A checked routing adapter over the common scope topology. Register listeners
/// with `RuntimeScope::append_value` on a `dyn SessionLifecycle` anonymous registry.
/// The caller selects the subject routing scope when wiring a preparation; it is
/// independent of session parent ownership and the preparation's cleanup scope.
///
/// Each event captures the current global/ancestor/exact listeners in publication
/// order. Accepted listeners finish even if removed meanwhile. Later events see
/// removals, additions and routing changes, including during rollback. No past
/// events are replayed. This adapter retains neither the subject nor its owners.
#[derive(Clone)]
pub struct ScopedSessionLifecycle {
    view: ScopedAnonymousView<dyn SessionLifecycle>,
}
impl ScopedSessionLifecycle {
    pub fn try_new(
        registry: &ScopedAnonymousRegistry<dyn SessionLifecycle>,
        subject: &RuntimeScope,
    ) -> Result<Self> {
        Ok(Self {
            view: registry.view(subject)?,
        })
    }
}
#[async_trait]
impl SessionLifecycle for ScopedSessionLifecycle {
    async fn on_event(
        &self,
        event: SessionLifecycleEvent,
        cancel: CancellationToken,
    ) -> Result<()> {
        let listeners = self.view.snapshot_registration_order()?;
        let disposing = matches!(
            event.kind(),
            SessionLifecycleKind::AgentDisposed | SessionLifecycleKind::SessionDisposed
        );
        let mut failed = false;
        for listener in listeners.values() {
            if disposing {
                // Contain both callback factory and future panics independently;
                // disposal of one observer cannot starve another observer.
                failed |= AssertUnwindSafe(async {
                    listener.on_event(event.clone(), cancel.clone()).await
                })
                .catch_unwind()
                .await
                .map_or(true, |result| result.is_err());
            } else {
                listener.on_event(event.clone(), cancel.clone()).await?;
            }
        }
        if failed {
            Err(Error::Integrity)
        } else {
            Ok(())
        }
    }
}

pub(super) struct Announcements {
    sink: Arc<dyn SessionLifecycle>,
    session: SessionRef,
    source: SessionStartSource,
    cancel: CancellationToken,
    session_started: bool,
    agent_started: bool,
}
impl Announcements {
    pub(super) fn try_new(
        sink: Arc<dyn SessionLifecycle>,
        session: SessionRef,
        source: SessionStartSource,
        cancel: CancellationToken,
    ) -> Result<Self> {
        session.scope().key()?;
        Ok(Self {
            sink,
            session,
            source,
            cancel,
            session_started: false,
            agent_started: false,
        })
    }
    async fn deliver(&self, kind: SessionLifecycleKind) -> Result<()> {
        self.sink
            .on_event(
                SessionLifecycleEvent {
                    session: self.session.clone(),
                    kind,
                    source: self.source,
                },
                self.cancel.clone(),
            )
            .await
    }
    pub(super) async fn create(&mut self) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        // Record before even calling the adapter factory: partial delivery and
        // panics must still receive exactly one paired disposal announcement.
        self.session_started = true;
        self.deliver(SessionLifecycleKind::SessionCreated).await?;
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.agent_started = true;
        self.deliver(SessionLifecycleKind::AgentCreated).await?;
        Ok(())
    }
    pub(super) async fn dispose(&self) -> Result<()> {
        let mut failed = false;
        for (started, kind) in [
            (self.agent_started, SessionLifecycleKind::AgentDisposed),
            (self.session_started, SessionLifecycleKind::SessionDisposed),
        ] {
            if started {
                failed |= AssertUnwindSafe(self.deliver(kind))
                    .catch_unwind()
                    .await
                    .map_or(true, |result| result.is_err());
            }
        }
        if failed {
            Err(Error::Integrity)
        } else {
            Ok(())
        }
    }
}
