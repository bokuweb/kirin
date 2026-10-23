//! Ordered, rollback-covered announcements for one checked preparation.
use async_trait::async_trait;
use futures::FutureExt;
use kirin_core::{Error, Result, Scope};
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
    scope: Scope,
    kind: SessionLifecycleKind,
    source: SessionStartSource,
}
impl SessionLifecycleEvent {
    pub fn scope(&self) -> &Scope {
        &self.scope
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

pub(super) struct Announcements {
    sink: Arc<dyn SessionLifecycle>,
    scope: Scope,
    source: SessionStartSource,
    cancel: CancellationToken,
    session_started: bool,
    agent_started: bool,
}
impl Announcements {
    pub(super) fn try_new(
        sink: Arc<dyn SessionLifecycle>,
        scope: Scope,
        source: SessionStartSource,
        cancel: CancellationToken,
    ) -> Result<Self> {
        scope.key()?;
        Ok(Self {
            sink,
            scope,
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
                    scope: self.scope.clone(),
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
