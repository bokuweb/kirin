//! Shared host-owned ancestry and publication epochs for composition adapters.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak},
};
use tokio::sync::watch;

/// Literal composition identity. Empty is global; components are not paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
pub struct ScopePath(Vec<String>);
impl ScopePath {
    pub fn try_new(components: Vec<String>) -> Result<Self> {
        if components.len() > 32
            || components
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 128 || s.chars().any(char::is_control))
        {
            return Err(Error::Invalid("composition scope".into()));
        }
        Ok(Self(components))
    }
    pub fn components(&self) -> &[String] {
        &self.0
    }
}
impl TryFrom<Vec<String>> for ScopePath {
    type Error = Error;
    fn try_from(value: Vec<String>) -> Result<Self> {
        Self::try_new(value)
    }
}
impl From<ScopePath> for Vec<String> {
    fn from(value: ScopePath) -> Self {
        value.0
    }
}
struct State {
    parents: BTreeMap<ScopePath, ScopePath>,
    revision: u64,
}
impl State {
    fn chain(&self, scope: &ScopePath) -> Vec<ScopePath> {
        std::iter::successors(Some(scope.clone()), |cursor| {
            if cursor.0.is_empty() {
                return None;
            }
            Some(self.parents.get(cursor).cloned().unwrap_or_else(|| {
                let mut parent = cursor.clone();
                parent.0.pop();
                parent
            }))
        })
        .collect()
    }
    fn check_parent(&self, scope: &ScopePath, parent: &ScopePath) -> Result<()> {
        if scope.0.is_empty() || self.chain(parent).contains(scope) {
            return Err(Error::Invalid(
                "composition parent cycle or global scope".into(),
            ));
        }
        Ok(())
    }
}
struct Inner {
    state: RwLock<State>,
    capacity: usize,
    changes: watch::Sender<u64>,
}
/// Share one topology across adapters composed into the same host. Every
/// publication advances a common epoch, including changes hidden by shadowing.
#[derive(Clone)]
pub struct ScopeTopology {
    inner: Arc<Inner>,
}
impl ScopeTopology {
    pub fn try_new(binding_capacity: usize) -> Result<Self> {
        if !(1..=256).contains(&binding_capacity) {
            return Err(Error::Invalid("composition parent binding capacity".into()));
        }
        let (changes, _) = watch::channel(0);
        Ok(Self {
            inner: Arc::new(Inner {
                state: RwLock::new(State {
                    parents: BTreeMap::new(),
                    revision: 0,
                }),
                capacity: binding_capacity,
                changes,
            }),
        })
    }
    pub fn revision(&self) -> Result<u64> {
        Ok(self.read()?.revision())
    }
    /// Notifications are unfiltered. Refetch through the caller's own view.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.changes.subscribe()
    }
    pub fn bind_parent(&self, scope: ScopePath, parent: ScopePath) -> Result<ScopeParentBinding> {
        self.write()?.bind_parent(scope, parent)
    }
    /// Adapter lock order: topology, registry, view. Never hold a guard over
    /// provider I/O, await points, or adapter destruction.
    pub fn read(&self) -> Result<ScopeTopologyRead<'_>> {
        Ok(ScopeTopologyRead {
            state: self.inner.state.read().map_err(|_| Error::Integrity)?,
        })
    }
    /// Serialize ancestry and adapter mutations. Validate before `advance`, then
    /// commit adapter state while this guard remains held. Readers cannot observe
    /// a new epoch with old state. Release all guards before dropping adapters.
    pub fn write(&self) -> Result<ScopeTopologyWrite<'_>> {
        Ok(ScopeTopologyWrite {
            state: self.inner.state.write().map_err(|_| Error::Integrity)?,
            inner: &self.inner,
        })
    }
}
pub struct ScopeTopologyRead<'a> {
    state: RwLockReadGuard<'a, State>,
}
impl ScopeTopologyRead<'_> {
    pub fn revision(&self) -> u64 {
        self.state.revision
    }
    /// Nearest first, followed by ancestors and global exactly once.
    pub fn chain(&self, scope: &ScopePath) -> Vec<ScopePath> {
        self.state.chain(scope)
    }
}
pub struct ScopeTopologyWrite<'a> {
    state: RwLockWriteGuard<'a, State>,
    inner: &'a Arc<Inner>,
}
impl ScopeTopologyWrite<'_> {
    /// Inspect ancestry in the same transaction that validates and publishes an
    /// adapter contribution. Ordering is identical to the read guard's chain.
    pub fn chain(&self, scope: &ScopePath) -> Vec<ScopePath> {
        self.state.chain(scope)
    }
    pub fn advance(&mut self) -> Result<u64> {
        let next = self.state.revision.checked_add(1).ok_or(Error::Integrity)?;
        self.state.revision = next;
        self.inner.changes.send_replace(next);
        Ok(next)
    }
    pub fn bind_parent(
        &mut self,
        scope: ScopePath,
        parent: ScopePath,
    ) -> Result<ScopeParentBinding> {
        if self.state.parents.contains_key(&scope) {
            return Err(Error::Invalid("composition scope already bound".into()));
        }
        self.state.check_parent(&scope, &parent)?;
        if self.state.parents.len() == self.inner.capacity {
            return Err(Error::Invalid(
                "composition parent binding capacity exceeded".into(),
            ));
        }
        self.advance()?;
        self.state.parents.insert(scope.clone(), parent);
        Ok(ScopeParentBinding {
            inner: Arc::downgrade(self.inner),
            scope,
        })
    }
    /// Apply an existing capability within an adapter's publication transaction.
    /// A capability from another topology is rejected without changing either.
    pub fn rebind(&mut self, binding: &ScopeParentBinding, parent: ScopePath) -> Result<bool> {
        if !Weak::ptr_eq(&binding.inner, &Arc::downgrade(self.inner)) {
            return Err(Error::Invalid(
                "foreign composition parent capability".into(),
            ));
        }
        let current = self
            .state
            .parents
            .get(&binding.scope)
            .ok_or(Error::Integrity)?;
        if current == &parent {
            return Ok(false);
        }
        self.state.check_parent(&binding.scope, &parent)?;
        self.advance()?;
        self.state.parents.insert(binding.scope.clone(), parent);
        Ok(true)
    }
}
/// Exclusive host authority for one identity. Drop retains ancestry; this weak
/// capability does not retain adapters or the topology. Never expose it to tools.
/// Before reparenting a session, the host must ensure no old-parent context is
/// retained: topology alone cannot inspect session history.
pub struct ScopeParentBinding {
    inner: Weak<Inner>,
    scope: ScopePath,
}
impl ScopeParentBinding {
    pub fn rebind(&self, parent: ScopePath) -> Result<bool> {
        let topology = ScopeTopology {
            inner: self.inner.upgrade().ok_or(Error::Cancelled)?,
        };
        topology.write()?.rebind(self, parent)
    }
}
