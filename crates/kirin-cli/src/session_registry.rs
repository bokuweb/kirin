//! Non-owning, exact-generation references to published session agents.
use crate::{Inner, Runtime};
use kirin_core::{Checkpoint, Error, Result, Scope};
use std::{
    fmt,
    sync::{Arc, Weak},
};

/// Read-only identity issued by a checked session publication. Retaining it does
/// not retain the host, adapters, durable lease or preparation lifetime. Equal
/// session names in different hosts or later publications have distinct identities.
/// A detached reference can still identify the owner of an independently live child.
#[derive(Clone)]
pub struct SessionRef {
    inner: Weak<Inner>,
    scope: Scope,
    key: String,
    identity: Arc<()>,
}
impl SessionRef {
    pub(super) fn try_new(inner: &Arc<Inner>, scope: Scope, identity: Arc<()>) -> Result<Self> {
        let key = scope.key()?;
        Ok(Self {
            inner: Arc::downgrade(inner),
            scope,
            key,
            identity,
        })
    }
    /// Validated host and session identity; not a current-liveness guarantee.
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub(super) fn belongs_to(&self, inner: &Weak<Inner>) -> bool {
        Weak::ptr_eq(&self.inner, inner)
    }
}
impl PartialEq for SessionRef {
    fn eq(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.inner, &other.inner) && Arc::ptr_eq(&self.identity, &other.identity)
    }
}
impl Eq for SessionRef {}
impl fmt::Debug for SessionRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionRef")
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

struct Entry {
    reference: SessionRef,
    parent: Option<SessionRef>,
    prepared: bool,
    checkpoint: Option<Arc<Checkpoint>>,
}
#[derive(Default)]
pub(super) struct Registry {
    entries: Vec<Entry>,
}
impl Registry {
    // Caller holds host admission and has already checked uniqueness/capacity.
    pub fn publish(
        &mut self,
        reference: SessionRef,
        parent: Option<SessionRef>,
        prepared: bool,
        checkpoint: Option<Arc<Checkpoint>>,
    ) {
        self.entries.push(Entry {
            reference,
            parent,
            prepared,
            checkpoint,
        });
    }
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .map(|entry| entry.reference.key.as_str())
    }
    pub fn observation(&self, key: &str) -> Option<(SessionRef, Option<Arc<Checkpoint>>)> {
        self.entries
            .iter()
            .find(|entry| entry.reference.key == key)
            .map(|entry| (entry.reference.clone(), entry.checkpoint.clone()))
    }
    pub fn observe(
        &mut self,
        reference: &SessionRef,
        checkpoint: Arc<Checkpoint>,
    ) -> Option<Arc<Checkpoint>> {
        self.entries
            .iter_mut()
            .find(|entry| entry.reference == *reference)
            .and_then(|entry| entry.checkpoint.replace(checkpoint))
    }
    // Release checkpoint bodies outside the host lock, including bulk shutdown.
    pub fn detach(&mut self, reference: &SessionRef) -> Option<Arc<Checkpoint>> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.reference == *reference)?;
        self.entries.remove(index).checkpoint
    }
    pub fn detach_registrations(&mut self) -> Vec<Arc<Checkpoint>> {
        let mut removed = Vec::new();
        self.entries.retain_mut(|entry| {
            if entry.prepared {
                return true;
            }
            removed.extend(entry.checkpoint.take());
            false
        });
        removed
    }
}
impl Runtime {
    /// Find the currently published generation. Preparation is visible during
    /// creation announcements, before invocation admission, and remains visible
    /// through joined scope cleanup and durable lease release. Disposal callbacks
    /// see it detached. Shared-adapter runtimes have no published session agents.
    pub fn get_session(&self, session: &str) -> Result<Option<SessionRef>> {
        let key = self.scope(session.into())?.key()?;
        let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
        Ok(active
            .registry
            .entries
            .iter()
            .find(|entry| entry.reference.key == key)
            .map(|entry| entry.reference.clone()))
    }
    /// Snapshot all published agents in publication order, including agents whose
    /// creation callbacks or joined teardown are still running.
    pub fn sessions(&self) -> Result<Vec<SessionRef>> {
        let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
        Ok(active
            .registry
            .entries
            .iter()
            .map(|entry| entry.reference.clone())
            .collect())
    }
    /// Published agents with no declared parent, in publication order. Removing a
    /// parent does not promote its children or change their declared ownership.
    pub fn root_sessions(&self) -> Result<Vec<SessionRef>> {
        let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
        Ok(active
            .registry
            .entries
            .iter()
            .filter(|entry| entry.parent.is_none())
            .map(|entry| entry.reference.clone())
            .collect())
    }
    /// Test exact declared ownership of a currently published child. A detached
    /// parent still identifies its children; a detached child returns false.
    /// Foreign-host references are invalid, even when their scope values match.
    pub fn is_session_owned_by(&self, child: &SessionRef, parent: &SessionRef) -> Result<bool> {
        let inner = Arc::downgrade(&self.inner);
        if !child.belongs_to(&inner) || !parent.belongs_to(&inner) {
            return Err(Error::Invalid("foreign session reference".into()));
        }
        let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
        Ok(active
            .registry
            .entries
            .iter()
            .any(|entry| entry.reference == *child && entry.parent.as_ref() == Some(parent)))
    }
}
