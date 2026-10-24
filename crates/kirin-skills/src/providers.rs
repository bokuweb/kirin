//! Scoped, source-independent skill discovery. Provider I/O never holds a
//! registry lock; every body/reference load is checked against its selection.
use kirin_core::*;
use serde_json::Value;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, VecDeque},
    sync::{Arc, RwLock, Weak},
};
use tokio::sync::watch;
mod asynchronous;
mod diagnostics;
use asynchronous::ProviderDispatch;
pub use asynchronous::{AsyncSkillProvider, SkillLookup};
pub use diagnostics::{
    SkillDiagnosticSink, SkillProviderDiagnostic, SkillProviderDiagnosticKind, SkillProviderFailure,
};

#[derive(Clone, PartialEq, Eq)]
struct LookupKey {
    layer: SkillLayer,
    lookup: Option<SkillLookup>,
}

/// A composition identity with default prefix ancestry. Host-owned parent
/// bindings can change ancestry without changing the identity of existing views.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct SkillLayer(ScopePath);
impl SkillLayer {
    pub fn try_new(path: Vec<String>) -> Result<Self> {
        if path.len() > 32 || path.iter().any(|s| !valid_skill_name(s)) {
            return Err(Error::Invalid("skill layer path".into()));
        }
        Ok(Self(ScopePath::try_new(path)?))
    }
    pub fn path(&self) -> &[String] {
        self.0.components()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SkillCandidate {
    info: SkillInfo,
    provider: String,
    rank: f64,
    locator: Value,
}
impl SkillCandidate {
    pub fn try_new(info: SkillInfo, provider: String, rank: f64, locator: Value) -> Result<Self> {
        if !valid_skill_name(&provider)
            || !rank.is_finite()
            || serde_json::to_vec(&locator)?.len() > 8192
        {
            return Err(Error::Invalid("skill candidate".into()));
        }
        Ok(Self {
            info,
            provider,
            rank: if rank == 0.0 { 0.0 } else { rank },
            locator,
        })
    }
    pub fn info(&self) -> &SkillInfo {
        &self.info
    }
    pub fn provider(&self) -> &str {
        &self.provider
    }
    pub fn rank(&self) -> f64 {
        self.rank
    }
    pub fn locator(&self) -> &Value {
        &self.locator
    }
}

#[derive(Debug, Clone)]
pub struct SkillObservation {
    candidates: Vec<SkillCandidate>,
    complete: bool,
}
impl SkillObservation {
    pub fn try_new(candidates: Vec<SkillCandidate>, complete: bool) -> Result<Self> {
        if candidates.len() > 2048 {
            return Err(Error::Invalid("skill provider catalog limit".into()));
        }
        Ok(Self {
            candidates,
            complete,
        })
    }
    pub fn candidates(&self) -> &[SkillCandidate] {
        &self.candidates
    }
    pub fn is_complete(&self) -> bool {
        self.complete
    }
}

/// Providers own their locators and must bind reference reads to the candidate's
/// digest. Discovery is metadata-only; definitions are never cached here.
pub trait SkillProvider: Send + Sync {
    fn list(&self) -> Result<SkillObservation>;
    fn get(&self, candidate: &SkillCandidate) -> Result<ActiveSkill>;
    fn reference(&self, candidate: &SkillCandidate, path: &str) -> Result<String>;
}

#[derive(Clone)]
struct Record {
    id: u64,
    layer: SkillLayer,
    name: String,
    provider: Arc<ProviderDispatch>,
    lifetime: tokio_util::sync::CancellationToken,
}
#[derive(Default)]
struct Registry {
    next_id: u64,
    records: Vec<Record>,
    cache_limit: usize,
    cache: VecDeque<(LookupKey, SkillSnapshot)>,
}
struct Inner {
    state: RwLock<Registry>,
    topology: ScopeTopology,
    diagnostics: Arc<dyn SkillDiagnosticSink>,
}
impl Inner {
    fn change(&self, id: u64, remove: bool) -> Result<bool> {
        let mut topology = self.topology.write()?;
        let mut state = self.state.write().map_err(|_| Error::Integrity)?;
        let Some(index) = state.records.iter().position(|r| r.id == id) else {
            return Ok(false);
        };
        topology.advance()?;
        let removed = remove.then(|| state.records.remove(index));
        let cached = std::mem::take(&mut state.cache);
        // A provider's destructor can notify or unregister other providers.
        // Never run adapter teardown while holding the registry lock.
        drop(state);
        drop(topology);
        drop(cached);
        if let Some(record) = &removed {
            record.lifetime.cancel();
        }
        drop(removed);
        Ok(true)
    }
}

/// Exclusive authority to change one layer's parent. Dropping this capability
/// retains the link and does not reopen initial binding. It holds a weak registry
/// reference and cannot be cloned, deserialized or constructed independently.
pub struct SkillParentBinding {
    inner: Weak<Inner>,
    binding: ScopeParentBinding,
}
impl SkillParentBinding {
    /// Publish a new ancestry, invalidating catalogs and in-progress selections.
    /// Identical parents are no-ops; cycles fail atomically. The host must uphold
    /// the blank-session contract documented on `SkillLayers::bind_parent`.
    pub fn rebind(&self, parent: SkillLayer) -> Result<bool> {
        let inner = self.inner.upgrade().ok_or(Error::Cancelled)?;
        inner.topology.write()?.rebind(&self.binding, parent.0)
    }
}
struct RegistrationLease {
    inner: Weak<Inner>,
    id: u64,
}
impl Drop for RegistrationLease {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            let _ = inner.change(self.id, true);
        }
    }
}
/// Keep a handle alive for as long as its provider should remain registered.
/// Clones share ownership; the final drop disposes it. Explicit disposal also
/// makes every retained invalidation capability inert for a replacement provider.
#[derive(Clone)]
pub struct SkillRegistration(Arc<RegistrationLease>);
impl SkillRegistration {
    pub(crate) fn lifetime(&self) -> Result<tokio_util::sync::CancellationToken> {
        let inner = self.0.inner.upgrade().ok_or(Error::Cancelled)?;
        let state = inner.state.read().map_err(|_| Error::Integrity)?;
        state
            .records
            .iter()
            .find(|record| record.id == self.0.id)
            .map(|record| record.lifetime.clone())
            .ok_or(Error::Cancelled)
    }
    pub fn invalidate(&self) -> Result<bool> {
        self.0
            .inner
            .upgrade()
            .map_or(Ok(false), |inner| inner.change(self.0.id, false))
    }
    pub fn dispose(&self) -> Result<bool> {
        self.0
            .inner
            .upgrade()
            .map_or(Ok(false), |inner| inner.change(self.0.id, true))
    }
}

#[derive(Clone)]
pub struct SkillLayers {
    inner: Arc<Inner>,
}
impl Default for SkillLayers {
    fn default() -> Self {
        Self::try_new(0).expect("zero cache capacity is valid")
    }
}
impl SkillLayers {
    /// Cache at most this many completed layer catalogs, using LRU eviction.
    /// Zero (the default) polls providers on every observation. With caching,
    /// mutable providers must call their registration's `invalidate()` on change.
    pub fn try_new(cache_max_entries: usize) -> Result<Self> {
        Self::try_with_topology(cache_max_entries, ScopeTopology::try_new(256)?)
    }
    /// Share ancestry and publication epochs with other host adapters.
    pub fn try_with_topology(cache_max_entries: usize, topology: ScopeTopology) -> Result<Self> {
        Self::try_with_topology_and_diagnostics(
            cache_max_entries,
            topology,
            Arc::new(diagnostics::NoSkillDiagnostics),
        )
    }
    /// Report discovery problems directly to a trusted host, including refreshes
    /// performed through `SkillSource`. The default constructors report nothing.
    pub fn try_with_diagnostics(
        cache_max_entries: usize,
        diagnostics: Arc<dyn SkillDiagnosticSink>,
    ) -> Result<Self> {
        Self::try_with_topology_and_diagnostics(
            cache_max_entries,
            ScopeTopology::try_new(256)?,
            diagnostics,
        )
    }
    /// Share ancestry/epochs and install host reporting at construction time.
    pub fn try_with_topology_and_diagnostics(
        cache_max_entries: usize,
        topology: ScopeTopology,
        diagnostics: Arc<dyn SkillDiagnosticSink>,
    ) -> Result<Self> {
        if cache_max_entries > 1024 {
            return Err(Error::Invalid("skill collection cache limit".into()));
        }
        Ok(Self {
            inner: Arc::new(Inner {
                state: RwLock::new(Registry {
                    cache_limit: cache_max_entries,
                    ..Registry::default()
                }),
                topology,
                diagnostics,
            }),
        })
    }
    pub fn revision(&self) -> Result<u64> {
        self.inner.topology.revision()
    }
    /// Changes are unfiltered. Subscribers refetch using their own view.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.inner.topology.subscribe()
    }
    /// Override a non-global layer's prefix parent once. Only the returned
    /// capability may rebind it. At most 256 links per topology are retained (a
    /// shared topology may set a lower limit), independently of
    /// provider and cache capacity. Existing views and descendants follow the
    /// current chain; registration ownership stays at its original identity.
    ///
    /// Host-only: before moving a session, ensure no context produced under its
    /// old parent is retained (the blank-session contract). This registry cannot
    /// inspect session history. No model argument can select or change a parent.
    pub fn bind_parent(&self, layer: SkillLayer, parent: SkillLayer) -> Result<SkillParentBinding> {
        let binding = self.inner.topology.bind_parent(layer.0, parent.0)?;
        Ok(SkillParentBinding {
            inner: Arc::downgrade(&self.inner),
            binding,
        })
    }
    pub fn view(&self, layer: SkillLayer) -> SkillView {
        SkillView {
            inner: self.inner.clone(),
            key: LookupKey {
                layer,
                lookup: None,
            },
            published: Arc::new(RwLock::new(PublishedSkills::default())),
            revalidation_attempts: 0,
        }
    }
    /// Bind an explicit, lexically normalized working directory to lookups.
    pub fn view_in(&self, layer: SkillLayer, lookup: SkillLookup) -> SkillView {
        SkillView {
            inner: self.inner.clone(),
            key: LookupKey {
                layer,
                lookup: Some(lookup),
            },
            published: Arc::new(RwLock::new(PublishedSkills::default())),
            revalidation_attempts: 0,
        }
    }
    pub fn register_provider(
        &self,
        layer: SkillLayer,
        name: &str,
        provider: Arc<dyn SkillProvider>,
    ) -> Result<SkillRegistration> {
        self.register(
            layer,
            name,
            Arc::new(ProviderDispatch::Sync(provider)),
            false,
        )
    }
    pub fn register_async_provider(
        &self,
        layer: SkillLayer,
        name: &str,
        provider: Arc<dyn AsyncSkillProvider>,
    ) -> Result<SkillRegistration> {
        self.register(
            layer,
            name,
            Arc::new(ProviderDispatch::Async(provider)),
            false,
        )
    }
    fn register(
        &self,
        layer: SkillLayer,
        name: &str,
        provider: Arc<ProviderDispatch>,
        runtime: bool,
    ) -> Result<SkillRegistration> {
        if !valid_skill_name(name) || (name == "runtime") != runtime {
            return Err(Error::Invalid("skill provider name".into()));
        }
        let mut topology = self.inner.topology.write()?;
        let mut state = self.inner.state.write().map_err(|_| Error::Integrity)?;
        if state.records.len() >= 1024
            || (!runtime
                && state
                    .records
                    .iter()
                    .any(|r| r.layer == layer && r.name == name))
        {
            return Err(Error::Invalid(
                "duplicate provider or registration limit".into(),
            ));
        }
        let id = state.next_id.checked_add(1).ok_or(Error::Integrity)?;
        topology.advance()?;
        state.records.push(Record {
            id,
            layer,
            name: name.into(),
            provider,
            lifetime: tokio_util::sync::CancellationToken::new(),
        });
        let cached = std::mem::take(&mut state.cache);
        state.next_id = id;
        drop(state);
        drop(topology);
        drop(cached);
        Ok(SkillRegistration(Arc::new(RegistrationLease {
            inner: Arc::downgrade(&self.inner),
            id,
        })))
    }
    pub fn register_source(
        &self,
        layer: SkillLayer,
        name: &str,
        rank: f64,
        source: Arc<dyn SkillSource>,
    ) -> Result<SkillRegistration> {
        if !rank.is_finite() || !valid_skill_name(name) || name == "runtime" {
            return Err(Error::Invalid("skill source registration".into()));
        }
        self.register_provider(
            layer,
            name,
            Arc::new(SourceProvider {
                source,
                name: name.into(),
                rank,
            }),
        )
    }
    /// Register an immutable instruction-only skill at the runtime rank (250).
    /// Packages with resources should register a provider owning those resources.
    pub fn register_skill(
        &self,
        layer: SkillLayer,
        skill: ActiveSkill,
    ) -> Result<SkillRegistration> {
        if !skill.references.is_empty() {
            return Err(Error::Invalid(
                "embedded skill references require a provider".into(),
            ));
        }
        self.register(
            layer,
            "runtime",
            Arc::new(ProviderDispatch::Sync(Arc::new(EmbeddedProvider(skill)))),
            true,
        )
    }
}

#[derive(Clone)]
struct Selected {
    candidate: SkillCandidate,
    owner: u64,
    depth: usize,
    local_order: usize,
    provider: Arc<ProviderDispatch>,
    lifetime: tokio_util::sync::CancellationToken,
}
impl Selected {
    fn priority(&self, other: &Self) -> Ordering {
        other
            .depth
            .cmp(&self.depth)
            .then_with(|| self.candidate.rank.total_cmp(&other.candidate.rank))
            .then_with(|| self.owner.cmp(&other.owner))
            .then_with(|| self.local_order.cmp(&other.local_order))
    }
}
#[derive(Clone)]
pub struct SkillSnapshot {
    winners: BTreeMap<String, Selected>,
    revision: u64,
    complete: bool,
    stable: bool,
    incomplete_providers: Vec<String>,
    diagnostics: Vec<SkillProviderDiagnostic>,
}
impl SkillSnapshot {
    pub fn catalog(&self) -> Vec<SkillInfo> {
        self.winners
            .values()
            .map(|s| s.candidate.info.clone())
            .collect()
    }
    pub fn provider(&self, name: &str) -> Option<&str> {
        self.winners
            .get(name)
            .map(|s| s.candidate.provider.as_str())
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn is_complete(&self) -> bool {
        self.complete
    }
    pub fn incomplete_providers(&self) -> &[String] {
        &self.incomplete_providers
    }
    /// Problems from this observation, in registration order. At most one per
    /// visible registration (1024 total); incomplete snapshots are never cached.
    /// A revision race can also make a snapshot incomplete without provider issues.
    /// Caller/async operation cancellation returns an error instead of a snapshot.
    pub fn diagnostics(&self) -> &[SkillProviderDiagnostic] {
        &self.diagnostics
    }
}

enum CollectionStart {
    Cached(SkillSnapshot),
    Fresh {
        revision: u64,
        records: Vec<(Record, usize)>,
    },
}
#[derive(Default)]
struct Collection {
    winners: BTreeMap<String, Selected>,
    incomplete_providers: Vec<String>,
    candidate_count: usize,
    diagnostics: Vec<SkillProviderDiagnostic>,
}
impl Collection {
    fn add(
        &mut self,
        record: Record,
        depth: usize,
        observation: Result<SkillObservation>,
        sink: &dyn SkillDiagnosticSink,
    ) -> Result<()> {
        let observation = match observation {
            Ok(value) => value,
            Err(error) => {
                let diagnostic = SkillProviderDiagnostic::try_new(
                    &record,
                    SkillProviderDiagnosticKind::Failed(SkillProviderFailure::from_error(&error)),
                )?;
                sink.report(&diagnostic);
                self.diagnostics.push(diagnostic);
                self.incomplete_providers.push(record.name);
                return Ok(());
            }
        };
        if !observation.complete {
            let diagnostic =
                SkillProviderDiagnostic::try_new(&record, SkillProviderDiagnosticKind::Incomplete)?;
            sink.report(&diagnostic);
            self.diagnostics.push(diagnostic);
            self.incomplete_providers.push(record.name.clone());
        }
        self.candidate_count += observation.candidates.len();
        if self.candidate_count > 8192 {
            return Err(Error::Invalid("merged skill catalog limit".into()));
        }
        for (local_order, candidate) in observation.candidates.into_iter().enumerate() {
            if candidate.provider != record.name {
                return Err(Error::Invalid("skill provider ownership".into()));
            }
            let name = candidate.info.name.clone();
            let selected = Selected {
                candidate,
                owner: record.id,
                depth,
                local_order,
                provider: record.provider.clone(),
                lifetime: record.lifetime.clone(),
            };
            if self
                .winners
                .get(&name)
                .is_none_or(|old| selected.priority(old).is_lt())
            {
                self.winners.insert(name, selected);
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct PublishedSkills {
    complete: Option<SkillSnapshot>,
    selection: Option<SkillSnapshot>,
}
#[derive(Clone)]
pub struct SkillView {
    inner: Arc<Inner>,
    key: LookupKey,
    published: Arc<RwLock<PublishedSkills>>,
    revalidation_attempts: usize,
}
impl SkillView {
    /// Opt into bounded async read revalidation after a notification race.
    /// Only the identical registration, candidate, source locator and precedence
    /// may survive revalidation; this never replaces the published catalog.
    /// The default remains strict revision rejection. Accepts 1..=8 attempts.
    pub fn try_with_revalidation(mut self, max_attempts: usize) -> Result<Self> {
        if !(1..=8).contains(&max_attempts) {
            return Err(Error::Invalid("skill revalidation limit".into()));
        }
        self.revalidation_attempts = max_attempts;
        Ok(self)
    }
    /// Return the current observation, including partial candidates from
    /// incomplete providers. One revision race retries; another is incomplete.
    pub fn observe(&self) -> Result<SkillSnapshot> {
        for attempt in 0..2 {
            let (revision, records) = match self.start_collection(false)? {
                CollectionStart::Cached(snapshot) => return Ok(snapshot),
                CollectionStart::Fresh { revision, records } => (revision, records),
            };
            let mut collection = Collection::default();
            for (record, depth) in records {
                let observation = record.provider.list();
                collection.add(record, depth, observation, self.inner.diagnostics.as_ref())?;
            }
            if let Some(snapshot) = self.finish_collection(revision, collection, attempt)? {
                return Ok(snapshot);
            }
        }
        unreachable!("bounded collection returns on its second observation")
    }
    fn start_collection(&self, asynchronous: bool) -> Result<CollectionStart> {
        let topology = self.inner.topology.read()?;
        let mut state = self.inner.state.write().map_err(|_| Error::Integrity)?;
        // Other adapters admit identities outside the skill-name grammar. Keep
        // ancestry as checked common paths; never construct unchecked layers.
        let chain = topology.chain(&self.key.layer.0).into_iter();
        let ancestry: BTreeMap<_, _> = chain
            .rev()
            .enumerate()
            .map(|(depth, layer)| (layer, depth))
            .collect();
        // Validate the entire visible set before cache access or adapter I/O.
        if state.records.iter().any(|r| {
            ancestry.contains_key(&r.layer.0)
                && r.provider.is_async()
                && (!asynchronous || self.key.lookup.is_none())
        }) {
            return Err(Error::Invalid(
                "async skill providers require an async lookup with cwd".into(),
            ));
        }
        if let Some(index) = state.cache.iter().position(|(key, snapshot)| {
            *key == self.key && snapshot.revision == topology.revision()
        }) {
            let entry = state.cache.remove(index).ok_or(Error::Integrity)?;
            let snapshot = entry.1.clone();
            state.cache.push_back(entry);
            return Ok(CollectionStart::Cached(snapshot));
        }
        Ok(CollectionStart::Fresh {
            revision: topology.revision(),
            records: state
                .records
                .iter()
                .filter_map(|r| ancestry.get(&r.layer.0).map(|depth| (r.clone(), *depth)))
                .collect(),
        })
    }
    fn finish_collection(
        &self,
        revision: u64,
        collection: Collection,
        attempt: usize,
    ) -> Result<Option<SkillSnapshot>> {
        let topology = self.inner.topology.read()?;
        let mut state = self.inner.state.write().map_err(|_| Error::Integrity)?;
        let current = topology.revision();
        if current != revision && attempt == 0 {
            // Collection owns adapters; release the lock before dropping it.
            drop(state);
            return Ok(None);
        }
        let snapshot = SkillSnapshot {
            winners: collection.winners,
            revision: current,
            complete: collection.incomplete_providers.is_empty() && current == revision,
            stable: current == revision,
            incomplete_providers: collection.incomplete_providers,
            diagnostics: collection.diagnostics,
        };
        let evicted = if snapshot.complete && state.cache_limit != 0 {
            let replaced = state
                .cache
                .iter()
                .position(|(key, _)| *key == self.key)
                .and_then(|index| state.cache.remove(index));
            state.cache.push_back((self.key.clone(), snapshot.clone()));
            let oldest = (state.cache.len() > state.cache_limit)
                .then(|| state.cache.pop_front())
                .flatten();
            (replaced, oldest)
        } else {
            (None, None)
        };
        drop(state);
        drop(topology);
        drop(evicted);
        Ok(Some(snapshot))
    }
    fn publish(&self, observation: SkillSnapshot) -> Result<()> {
        if !observation.complete {
            return Err(Error::Transient);
        }
        self.publish_selection(observation).map(|_| ())
    }
    fn publish_selection(&self, observation: SkillSnapshot) -> Result<SkillCatalogRefresh> {
        let topology = self.inner.topology.read()?;
        if !observation.stable || topology.revision() != observation.revision {
            return Err(Error::Transient);
        }
        let mut published = self.published.write().map_err(|_| Error::Integrity)?;
        let status = if observation.complete {
            SkillCatalogRefresh::Complete
        } else {
            SkillCatalogRefresh::Incomplete
        };
        let previous_complete = observation
            .complete
            .then(|| published.complete.replace(observation.clone()));
        let previous_selection = published.selection.replace(observation);
        // Snapshots own adapters, whose destructors may call back into the registry.
        drop(published);
        drop(topology);
        drop((previous_complete, previous_selection));
        Ok(status)
    }
    fn selected(&self, name: &str) -> Result<(u64, Selected)> {
        let (revision, selected) = self.pinned(name)?;
        self.check_selection(revision, &selected)?;
        Ok((revision, selected))
    }
    fn pinned(&self, name: &str) -> Result<(u64, Selected)> {
        // Release the view lock before reading the registry: publication takes
        // these locks in the opposite direction, and registry writers can wait.
        let (revision, selected) = {
            let published = self.published.read().map_err(|_| Error::Integrity)?;
            let snapshot = published
                .selection
                .as_ref()
                .ok_or_else(|| Error::Invalid("refresh skill view before loading".into()))?;
            let selected = snapshot
                .winners
                .get(name)
                .cloned()
                .ok_or_else(|| Error::Invalid("unknown skill".into()))?;
            (snapshot.revision, selected)
        };
        Ok((revision, selected))
    }
    fn check_selection(&self, revision: u64, selected: &Selected) -> Result<()> {
        let topology = self.inner.topology.read()?;
        let state = self.inner.state.read().map_err(|_| Error::Integrity)?;
        if topology.revision() != revision || !state.records.iter().any(|r| r.id == selected.owner)
        {
            return Err(Error::Integrity);
        }
        Ok(())
    }
}
#[async_trait::async_trait]
impl SkillSource for SkillView {
    async fn refresh_async(&self, cancel: tokio_util::sync::CancellationToken) -> Result<()> {
        SkillView::refresh_async(self, cancel).await
    }
    async fn refresh_selection_async(
        &self,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        SkillView::refresh_selection_async(self, cancel).await
    }
    async fn refresh_catalog_async(
        &self,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        SkillView::refresh_catalog_async(self, cancel).await
    }
    async fn activate_for_async(
        &self,
        name: &str,
        origin: SkillOrigin,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<ActiveSkill> {
        SkillView::activate_for_async(self, name, origin, cancel).await
    }
    async fn reference_at_async(
        &self,
        skill: &str,
        path: &str,
        expected_digest: &str,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<String> {
        SkillView::reference_at_async(self, skill, path, expected_digest, cancel).await
    }
    fn refresh(&self) -> Result<()> {
        self.publish(self.observe()?)
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        self.published
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .complete
            .as_ref()
            .map_or_else(Vec::new, SkillSnapshot::catalog)
    }
    fn selection_catalog(&self) -> Vec<SkillInfo> {
        self.published
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .selection
            .as_ref()
            .map_or_else(Vec::new, SkillSnapshot::catalog)
    }
    fn selection_catalog_for(&self, origin: SkillOrigin) -> Vec<SkillInfo> {
        self.selection_catalog()
            .into_iter()
            .filter(|s| s.permits(origin))
            .collect()
    }
    fn activate(&self, name: &str) -> Result<ActiveSkill> {
        let (revision, selected) = self.selected(name)?;
        let loaded = selected.provider.get(&selected.candidate)?;
        if loaded.info != selected.candidate.info {
            self.inner.change(selected.owner, false)?;
            return Err(Error::Integrity);
        }
        self.check_selection(revision, &selected)?;
        Ok(loaded)
    }
    fn reference(&self, skill: &str, path: &str) -> Result<String> {
        let (revision, selected) = self.selected(skill)?;
        let content = selected.provider.reference(&selected.candidate, path)?;
        self.check_selection(revision, &selected)?;
        Ok(content)
    }
    fn reference_at(&self, skill: &str, path: &str, expected_digest: &str) -> Result<String> {
        let (revision, selected) = self.selected(skill)?;
        if selected.candidate.info.digest != expected_digest {
            return Err(Error::Integrity);
        }
        let content = selected.provider.reference(&selected.candidate, path)?;
        self.check_selection(revision, &selected)?;
        Ok(content)
    }
}

struct SourceProvider {
    source: Arc<dyn SkillSource>,
    name: String,
    rank: f64,
}
impl SkillProvider for SourceProvider {
    fn list(&self) -> Result<SkillObservation> {
        self.source.refresh()?;
        let candidates = self
            .source
            .catalog()
            .into_iter()
            .map(|info| {
                let locator = Value::String(info.name.clone());
                SkillCandidate::try_new(info, self.name.clone(), self.rank, locator)
            })
            .collect::<Result<_>>()?;
        SkillObservation::try_new(candidates, true)
    }
    fn get(&self, candidate: &SkillCandidate) -> Result<ActiveSkill> {
        self.source.activate(&candidate.info.name)
    }
    fn reference(&self, candidate: &SkillCandidate, path: &str) -> Result<String> {
        self.source
            .reference_at(&candidate.info.name, path, &candidate.info.digest)
    }
}
struct EmbeddedProvider(ActiveSkill);
impl SkillProvider for EmbeddedProvider {
    fn list(&self) -> Result<SkillObservation> {
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                self.0.info.clone(),
                "runtime".into(),
                250.0,
                Value::Null,
            )?],
            true,
        )
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        Ok(self.0.clone())
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        Err(Error::Invalid("embedded skill has no references".into()))
    }
}
