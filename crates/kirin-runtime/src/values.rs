//! Typed host registrations sharing routing, epochs and lifetime ownership.
use super::{RuntimeScope, ScopedRuntime};
use kirin_core::{Error, Result, ScopePath, ScopeTopology};
use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, RwLock, Weak},
};

struct Stored<K, T: ?Sized> {
    id: u64,
    name: K,
    value: Arc<T>,
}
struct Layer<K, T: ?Sized> {
    // The first publication identifies this nonempty generation even when its
    // first entry is removed. A later drained/recreated layer gets a new ID.
    generation: u64,
    entries: Vec<Stored<K, T>>,
}
struct Registry<K, T: ?Sized> {
    identity: Arc<()>,
    topology: ScopeTopology,
    capacity: usize,
    layers: RwLock<BTreeMap<ScopePath, Layer<K, T>>>,
}

/// An insertion-ordered typed host registry. Values may be trait objects.
/// The 1..=256 capacity bounds all registrations, including shadowed layers.
/// Only owners from the creating runtime may register or obtain a scoped view.
pub struct ScopedRegistry<T: ?Sized> {
    inner: Arc<Registry<String, T>>,
}
impl<T: ?Sized> Clone for ScopedRegistry<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}
impl<T: ?Sized + Send + Sync + 'static> ScopedRegistry<T> {
    pub(super) fn try_new(runtime: &ScopedRuntime, capacity: usize) -> Result<Self> {
        Ok(Self {
            inner: Registry::try_new(runtime, capacity)?,
        })
    }
    /// A routing view does not retain its owner. It may still inherit live
    /// ancestor values after that owner closes, like skills/resource views.
    pub fn view(&self, owner: &RuntimeScope) -> Result<ScopedValueView<T>> {
        self.inner.check_owner(owner)?;
        Ok(ScopedValueView {
            registry: self.clone(),
            path: ScopePath::try_new(owner.layer().path().to_vec())?,
        })
    }
    pub(super) fn insert(
        &self,
        owner: &RuntimeScope,
        name: &str,
        value: Arc<T>,
    ) -> Result<Box<dyn ValueRemoval>> {
        self.inner.check_owner(owner)?;
        check_name(name)?;
        self.inner.insert(owner, name.to_owned(), value, true)
    }
}

// String keys implement named uniqueness; unit keys allow independent anonymous
// contributions. Exact receipts use only the unique publication ID in both.
impl<K: Eq + Send + Sync + 'static, T: ?Sized + Send + Sync + 'static> Registry<K, T> {
    fn try_new(runtime: &ScopedRuntime, capacity: usize) -> Result<Arc<Self>> {
        if !(1..=256).contains(&capacity) {
            return Err(Error::Invalid("scoped value registry capacity".into()));
        }
        Ok(Arc::new(Self {
            identity: runtime.identity.clone(),
            topology: runtime.topology.clone(),
            capacity,
            layers: RwLock::new(BTreeMap::new()),
        }))
    }
    fn check_owner(&self, owner: &RuntimeScope) -> Result<()> {
        if !Arc::ptr_eq(&self.identity, &owner.0.runtime.identity) {
            return Err(Error::Invalid("foreign scoped value registry".into()));
        }
        Ok(())
    }
    fn insert(
        self: &Arc<Self>,
        owner: &RuntimeScope,
        name: K,
        value: Arc<T>,
        unique: bool,
    ) -> Result<Box<dyn ValueRemoval>> {
        self.check_owner(owner)?;
        let path = ScopePath::try_new(owner.layer().path().to_vec())?;
        let mut topology = self.topology.write()?;
        let mut layers = self.layers.write().map_err(|_| Error::Integrity)?;
        if layers
            .values()
            .map(|layer| layer.entries.len())
            .sum::<usize>()
            == self.capacity
        {
            return Err(Error::Invalid(
                "scoped value registry capacity exceeded".into(),
            ));
        }
        if unique
            && layers
                .get(&path)
                .is_some_and(|layer| layer.entries.iter().any(|s| s.name == name))
        {
            return Err(Error::Invalid("duplicate scoped value name".into()));
        }
        let id = topology.advance()?;
        layers
            .entry(path.clone())
            .or_insert_with(|| Layer {
                generation: id,
                entries: Vec::new(),
            })
            .entries
            .push(Stored { id, name, value });
        Ok(Box::new(Removal {
            registry: Arc::downgrade(self),
            path,
            id,
        }))
    }
}

/// A stable, retained observation. Shadowing keeps the first inherited name's
/// position; new names append in layer/insertion order. Existing Arc values
/// remain usable after removal. Removal does not join callers retaining a value.
pub struct ScopedValueSnapshot<T: ?Sized> {
    revision: u64,
    entries: Vec<(String, Arc<T>)>,
}
impl<T: ?Sized> ScopedValueSnapshot<T> {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn entries(&self) -> impl ExactSizeIterator<Item = (&str, &Arc<T>)> {
        self.entries
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }
    pub fn get(&self, name: &str) -> Option<&Arc<T>> {
        self.entries
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value)
    }
}

pub struct ScopedValueView<T: ?Sized> {
    registry: ScopedRegistry<T>,
    path: ScopePath,
}
impl<T: ?Sized> Clone for ScopedValueView<T> {
    fn clone(&self) -> Self {
        Self {
            registry: self.registry.clone(),
            path: self.path.clone(),
        }
    }
}
impl<T: ?Sized + Send + Sync + 'static> ScopedValueView<T> {
    /// Iterate the current nonempty exact layer, excluding inherited values.
    /// An absent layer returns None without allocating or publishing a change.
    pub fn local_entries(&self) -> Result<Option<ScopedValueCursor<T>>> {
        Ok(self
            .registry
            .inner
            .cursor(&self.path)?
            .map(ScopedValueCursor))
    }
    /// Capture values and their common MCP/skills/routing publication epoch
    /// atomically. Reads do not allocate a layer or advance that epoch.
    pub fn snapshot(&self) -> Result<ScopedValueSnapshot<T>> {
        let topology = self.registry.inner.topology.read()?;
        let layers = self
            .registry
            .inner
            .layers
            .read()
            .map_err(|_| Error::Integrity)?;
        let mut entries: Vec<(String, Arc<T>)> = Vec::new();
        let mut positions = BTreeMap::new();
        for path in topology.chain(&self.path).into_iter().rev() {
            if let Some(layer) = layers.get(&path) {
                for stored in &layer.entries {
                    if let Some(&index) = positions.get(&stored.name) {
                        entries[index] = (stored.name.clone(), stored.value.clone());
                    } else {
                        positions.insert(stored.name.clone(), entries.len());
                        entries.push((stored.name.clone(), stored.value.clone()));
                    }
                }
            }
        }
        Ok(ScopedValueSnapshot {
            revision: topology.revision(),
            entries,
        })
    }
    pub fn get(&self, name: &str) -> Result<Option<Arc<T>>> {
        check_name(name)?;
        let topology = self.registry.inner.topology.read()?;
        let layers = self
            .registry
            .inner
            .layers
            .read()
            .map_err(|_| Error::Integrity)?;
        for path in topology.chain(&self.path) {
            if let Some(stored) = layers
                .get(&path)
                .and_then(|layer| layer.entries.iter().find(|s| s.name == name))
            {
                return Ok(Some(stored.value.clone()));
            }
        }
        Ok(None)
    }
}

/// An insertion-ordered, typed anonymous registry with 1..=256 registrations
/// across all layers. Each append has independent identity, even for equal Arcs.
pub struct ScopedAnonymousRegistry<T: ?Sized> {
    inner: Arc<Registry<(), T>>,
}
impl<T: ?Sized> Clone for ScopedAnonymousRegistry<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}
impl<T: ?Sized + Send + Sync + 'static> ScopedAnonymousRegistry<T> {
    pub(super) fn try_new(runtime: &ScopedRuntime, capacity: usize) -> Result<Self> {
        Ok(Self {
            inner: Registry::try_new(runtime, capacity)?,
        })
    }
    /// A view retains the registry and routing identity, not its lifetime owner.
    pub fn view(&self, owner: &RuntimeScope) -> Result<ScopedAnonymousView<T>> {
        self.inner.check_owner(owner)?;
        Ok(ScopedAnonymousView {
            registry: self.clone(),
            path: ScopePath::try_new(owner.layer().path().to_vec())?,
        })
    }
    pub(super) fn insert(
        &self,
        owner: &RuntimeScope,
        value: Arc<T>,
    ) -> Result<Box<dyn ValueRemoval>> {
        self.inner.insert(owner, (), value, false)
    }
}

/// A stable retained observation of anonymous values and their common
/// MCP/skills/routing epoch. Removal does not wait for externally retained Arcs.
pub struct ScopedAnonymousSnapshot<T: ?Sized> {
    revision: u64,
    values: Vec<Arc<T>>,
}
impl<T: ?Sized> ScopedAnonymousSnapshot<T> {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    pub fn values(&self) -> impl ExactSizeIterator<Item = &Arc<T>> {
        self.values.iter()
    }
}

pub struct ScopedAnonymousView<T: ?Sized> {
    registry: ScopedAnonymousRegistry<T>,
    path: ScopePath,
}
impl<T: ?Sized> Clone for ScopedAnonymousView<T> {
    fn clone(&self) -> Self {
        Self {
            registry: self.registry.clone(),
            path: self.path.clone(),
        }
    }
}
impl<T: ?Sized + Send + Sync + 'static> ScopedAnonymousView<T> {
    /// Iterate the current nonempty exact layer, excluding inherited values.
    /// An absent layer returns None without allocating or publishing a change.
    pub fn local_values(&self) -> Result<Option<ScopedAnonymousCursor<T>>> {
        Ok(self
            .registry
            .inner
            .cursor(&self.path)?
            .map(ScopedAnonymousCursor))
    }
    /// Capture global, farthest-to-nearest ancestor, then exact contributions
    /// in insertion order. Equal values are preserved. No layer is allocated.
    pub fn snapshot(&self) -> Result<ScopedAnonymousSnapshot<T>> {
        self.capture(false)
    }
    /// Capture the same visible contributions in registry-wide publication order,
    /// independent of their layer. Suitable for serial scoped event listeners.
    /// The snapshot retains accepted values across removal during dispatch.
    pub fn snapshot_registration_order(&self) -> Result<ScopedAnonymousSnapshot<T>> {
        self.capture(true)
    }
    fn capture(&self, publication_order: bool) -> Result<ScopedAnonymousSnapshot<T>> {
        let topology = self.registry.inner.topology.read()?;
        let layers = self
            .registry
            .inner
            .layers
            .read()
            .map_err(|_| Error::Integrity)?;
        let mut values = Vec::new();
        for path in topology.chain(&self.path).into_iter().rev() {
            if let Some(layer) = layers.get(&path) {
                values.extend(layer.entries.iter());
            }
        }
        if publication_order {
            values.sort_unstable_by_key(|stored| stored.id);
        }
        Ok(ScopedAnonymousSnapshot {
            revision: topology.revision(),
            values: values
                .into_iter()
                .map(|stored| stored.value.clone())
                .collect(),
        })
    }
}

/// A fallible live cursor over one nonempty named layer generation. Appends and
/// removals before the next read are observed in insertion order. Draining the
/// layer or reaching the end permanently exhausts it, even after re-insertion.
/// It retains neither the owner nor unvisited values; yielded Arcs are retained
/// by the caller. Routing changes do not change the selected exact layer.
pub struct ScopedValueCursor<T: ?Sized>(Cursor<String, T>);
impl<T: ?Sized + Send + Sync + 'static> ScopedValueCursor<T> {
    pub fn try_next(&mut self) -> Result<Option<(String, Arc<T>)>> {
        self.0.try_next()
    }
}

/// A live cursor over one anonymous layer generation. Equal values remain
/// independent entries. It has the same lifetime and exhaustion contract as
/// `ScopedValueCursor` and never traverses inherited layers.
pub struct ScopedAnonymousCursor<T: ?Sized>(Cursor<(), T>);
impl<T: ?Sized + Send + Sync + 'static> ScopedAnonymousCursor<T> {
    pub fn try_next(&mut self) -> Result<Option<Arc<T>>> {
        Ok(self.0.try_next()?.map(|(_, value)| value))
    }
}

struct Cursor<K, T: ?Sized> {
    registry: Arc<Registry<K, T>>,
    path: ScopePath,
    generation: u64,
    after: u64,
    exhausted: bool,
}
impl<K: Eq + Send + Sync + 'static, T: ?Sized + Send + Sync + 'static> Registry<K, T> {
    fn cursor(self: &Arc<Self>, path: &ScopePath) -> Result<Option<Cursor<K, T>>> {
        let _topology = self.topology.read()?;
        let layers = self.layers.read().map_err(|_| Error::Integrity)?;
        Ok(layers.get(path).map(|layer| Cursor {
            registry: self.clone(),
            path: path.clone(),
            generation: layer.generation,
            after: 0,
            exhausted: false,
        }))
    }
}
impl<K: Clone, T: ?Sized> Cursor<K, T> {
    fn try_next(&mut self) -> Result<Option<(K, Arc<T>)>> {
        if self.exhausted {
            return Ok(None);
        }
        let _topology = self.registry.topology.read()?;
        let layers = self.registry.layers.read().map_err(|_| Error::Integrity)?;
        let next = layers
            .get(&self.path)
            .filter(|layer| layer.generation == self.generation)
            .and_then(|layer| layer.entries.iter().find(|stored| stored.id > self.after));
        match next {
            Some(stored) => {
                self.after = stored.id;
                Ok(Some((stored.name.clone(), stored.value.clone())))
            }
            None => {
                self.exhausted = true;
                Ok(None)
            }
        }
    }
}

fn check_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(Error::Invalid("scoped value name".into()));
    }
    Ok(())
}

pub(super) trait ValueRemoval: Send + Sync {
    fn dispose(&self) -> Result<bool>;
}
struct Removal<K, T: ?Sized> {
    registry: Weak<Registry<K, T>>,
    path: ScopePath,
    id: u64,
}
impl<K: Send + Sync + 'static, T: ?Sized + Send + Sync + 'static> ValueRemoval for Removal<K, T> {
    fn dispose(&self) -> Result<bool> {
        let Some(registry) = self.registry.upgrade() else {
            return Ok(false);
        };
        let removed = {
            let mut topology = registry.topology.write()?;
            let mut layers = registry.layers.write().map_err(|_| Error::Integrity)?;
            let Some(index) = layers
                .get(&self.path)
                .and_then(|layer| layer.entries.iter().position(|s| s.id == self.id))
            else {
                return Ok(false);
            };
            topology.advance()?;
            let layer = layers.get_mut(&self.path).expect("selected layer");
            let removed = layer.entries.remove(index);
            if layer.entries.is_empty() {
                layers.remove(&self.path);
            }
            removed
        };
        // Destructors may call the host again. Never execute one under either
        // lock; a panic cannot skip the owner's older cleanup registrations.
        catch_unwind(AssertUnwindSafe(|| drop(removed))).map_err(|_| Error::Integrity)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirin_skills::SkillLayer;

    #[test]
    fn accepted_registration_rolls_back_when_close_wins_publication() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_registry::<usize>(1).unwrap();
        let owner = runtime.try_scope(SkillLayer::default(), 1).unwrap();
        // Hold publication, then observe admission under the owner mutex. No
        // production hook or scheduling delay is needed to fix this ordering.
        let publication = runtime.topology().write().unwrap();
        let registering = owner.clone();
        let values = registry.clone();
        let worker =
            std::thread::spawn(move || registering.register_value(&values, "held", Arc::new(1)));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let admitted = loop {
            if owner.0.state.lock().unwrap().pending == 1 {
                break true;
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
            std::thread::yield_now();
        };
        if !admitted {
            drop(publication);
            let _ = worker.join();
            panic!("registration was not admitted");
        }
        let mut waiting = Box::pin(owner.dispose());
        let pending = std::future::Future::poll(
            waiting.as_mut(),
            &mut std::task::Context::from_waker(futures::task::noop_waker_ref()),
        )
        .is_pending();
        drop(waiting);
        drop(publication);
        assert!(matches!(worker.join().unwrap(), Err(Error::Cancelled)));
        assert!(pending, "close must join an already accepted registration");
        futures::executor::block_on(owner.dispose()).unwrap();
        assert!(
            registry
                .view(&owner)
                .unwrap()
                .snapshot()
                .unwrap()
                .is_empty()
        );
        assert_eq!(runtime.topology().revision().unwrap(), 2);
    }
}
