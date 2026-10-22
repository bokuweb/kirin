//! Cwd-aware filesystem adapter with bounded, registration-owned observation.
use crate::{
    AsyncSkillProvider, SkillCandidate, SkillDiscovery, SkillDiscoveryData, SkillLayer,
    SkillLayers, SkillLookup, SkillObservation, SkillRegistration, SkillWatch, SkillWatchOptions,
};
use async_trait::async_trait;
use kirin_core::{ActiveSkill, Error, Result, SkillSource};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Locator {
    cwd: PathBuf,
    project: PathBuf,
    source: String,
}

struct Signals {
    cancel: CancellationToken,
    registration: Mutex<Option<SkillRegistration>>,
}
impl Signals {
    fn check(&self, cancel: &CancellationToken) -> Result<()> {
        if self.cancel.is_cancelled() || cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
    fn invalidate(&self) -> Result<()> {
        // Clone before invoking registry callbacks; adapter teardown may reenter.
        let registration = self
            .registration
            .lock()
            .map_err(|_| Error::Integrity)?
            .clone();
        if let Some(registration) = registration {
            registration.invalidate()?;
        }
        Ok(())
    }
}

struct Mount {
    project: PathBuf,
    _watches: Vec<SkillWatch>,
    forwarding: Option<JoinHandle<()>>,
}
impl Mount {
    fn try_new(
        discovery: &SkillDiscovery,
        options: Option<SkillWatchOptions>,
        signals: &Arc<Signals>,
    ) -> Result<Self> {
        let layers = SkillLayers::try_new(0)?;
        let mut watches = vec![];
        if let Some(options) = options {
            for directory in discovery.directories() {
                watches.push(directory.registry().register_watched(
                    &layers,
                    SkillLayer::default(),
                    directory.name(),
                    directory.rank(),
                    options,
                )?);
            }
        }
        // Subscribe after registration so mount bookkeeping cannot emit a late
        // invalidation after the listing that created it has already published.
        let forwarding = if watches.is_empty() {
            None
        } else {
            let mut changes = layers.subscribe();
            let signals = signals.clone();
            Some(tokio::spawn(async move {
                // Keep this private registry alive for the exact mount lifetime.
                let _layers = layers;
                loop {
                    tokio::select! { biased;
                        _ = signals.cancel.cancelled() => break,
                        result = changes.changed() => {
                            if result.is_err() || signals.invalidate().is_err() { break; }
                        }
                    }
                }
            }))
        };
        Ok(Self {
            project: discovery.project_root().into(),
            _watches: watches,
            forwarding,
        })
    }
}
impl Drop for Mount {
    fn drop(&mut self) {
        // Abort before the source guards publish disposal changes.
        if let Some(task) = self.forwarding.take() {
            task.abort();
        }
    }
}

/// Re-resolves project roots on every uncached lookup. Custom roots, homes and
/// the bundle are captured as absolute paths at admission. At most `max_projects`
/// (1..=64) project mounts are retained in least-recently-used order.
///
/// Body/reference reads are uncached and bound to lookup cwd, canonical project
/// and candidate digest. Eviction releases observation without rebinding reads.
pub struct SkillFilesystem {
    name: String,
    input: SkillDiscoveryData,
    max_projects: usize,
    options: Option<SkillWatchOptions>,
    mounts: Arc<Mutex<VecDeque<Mount>>>,
    signals: Arc<Signals>,
}
impl SkillFilesystem {
    pub fn try_new(
        input: SkillDiscoveryData,
        max_projects: usize,
        options: Option<SkillWatchOptions>,
    ) -> Result<Self> {
        if !(1..=64).contains(&max_projects) {
            return Err(Error::Invalid("skill filesystem project limit".into()));
        }
        let discovery = SkillDiscovery::try_new(input)?;
        Self::try_from_discovery(discovery, max_projects, options)
    }
    /// Reuse a fully admitted plan without rescanning it at construction.
    pub fn try_from_discovery(
        discovery: SkillDiscovery,
        max_projects: usize,
        options: Option<SkillWatchOptions>,
    ) -> Result<Self> {
        if !(1..=64).contains(&max_projects) {
            return Err(Error::Invalid("skill filesystem project limit".into()));
        }
        let signals = Arc::new(Signals {
            cancel: CancellationToken::new(),
            registration: Mutex::new(None),
        });
        let mount = Mount::try_new(&discovery, options, &signals)?;
        Ok(Self {
            name: "filesystem".into(),
            input: discovery.input,
            max_projects,
            options,
            mounts: Arc::new(Mutex::new(VecDeque::from([mount]))),
            signals,
        })
    }

    /// Own observation and invalidation with the exact outer registration. With
    /// no watches, use uncached layers or explicitly invalidate after mutations.
    /// `.git` boundary changes also require uncached lookup or host invalidation.
    pub fn register(
        mut self,
        layers: &SkillLayers,
        layer: SkillLayer,
        name: &str,
    ) -> Result<SkillFilesystemRegistration> {
        if !kirin_core::valid_skill_name(name) || name == "runtime" {
            return Err(Error::Invalid("skill filesystem provider name".into()));
        }
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("skill filesystem registration requires Tokio".into()))?;
        self.name = name.into();
        let provider = Arc::new(self);
        let registration = layers.register_async_provider(layer, name, provider.clone())?;
        *provider
            .signals
            .registration
            .lock()
            .map_err(|_| Error::Integrity)? = Some(registration.clone());
        let lifetime = registration.lifetime()?;
        let weak = Arc::downgrade(&provider);
        let cleanup = runtime.spawn(async move {
            lifetime.cancelled().await;
            if let Some(provider) = weak.upgrade() {
                provider.close();
            }
        });
        Ok(SkillFilesystemRegistration {
            provider,
            registration,
            cleanup,
        })
    }

    /// Canonical project mounts, oldest first. This reports observation only;
    /// published candidates and package contents are not a body cache.
    pub fn mounted_projects(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .mounts
            .lock()
            .map_err(|_| Error::Integrity)?
            .iter()
            .map(|m| m.project.clone())
            .collect())
    }
    fn close(&self) {
        self.signals.cancel.cancel();
        let retired = self
            .mounts
            .lock()
            .map(|mut mounts| std::mem::take(&mut *mounts));
        drop(retired);
    }
    async fn discover(
        &self,
        context: &SkillLookup,
        cancel: &CancellationToken,
    ) -> Result<SkillDiscovery> {
        self.signals.check(cancel)?;
        let mut input = self.input.clone();
        input.cwd = context.cwd().into();
        let result = tokio::select! { biased;
            _ = self.signals.cancel.cancelled() => return Err(Error::Cancelled),
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = tokio::task::spawn_blocking(move || SkillDiscovery::try_new(input)) => result.map_err(|_| Error::Integrity)?,
        };
        self.signals.check(cancel)?;
        result
    }
    async fn retain(&self, discovery: SkillDiscovery, cancel: &CancellationToken) -> Result<()> {
        let mounts = self.mounts.clone();
        let signals = self.signals.clone();
        let options = self.options;
        let max_projects = self.max_projects;
        let cancel = cancel.clone();
        let wait_cancel = cancel.clone();
        let work = tokio::task::spawn_blocking(move || {
            let project = discovery.project_root();
            // Fast path only holds the lock for LRU bookkeeping, never I/O.
            {
                let mut current = mounts.lock().map_err(|_| Error::Integrity)?;
                signals.check(&cancel)?;
                if let Some(index) = current.iter().position(|m| m.project == project) {
                    let mount = current.remove(index).ok_or(Error::Integrity)?;
                    current.push_back(mount);
                    return Ok(());
                }
            }
            let mount = Mount::try_new(&discovery, options, &signals)?;
            let retired = {
                let mut current = mounts.lock().map_err(|_| Error::Integrity)?;
                signals.check(&cancel)?;
                // A concurrent list may have admitted this project first.
                if let Some(index) = current.iter().position(|m| m.project == project) {
                    let existing = current.remove(index).ok_or(Error::Integrity)?;
                    current.push_back(existing);
                    None
                } else {
                    current.push_back(mount);
                    if current.len() > max_projects {
                        current.pop_front()
                    } else {
                        None
                    }
                }
            };
            // Native teardown and exact-registration invalidation run unlocked.
            drop(retired);
            signals.invalidate()?;
            Ok(())
        });
        tokio::select! { biased;
            _ = self.signals.cancel.cancelled() => Err(Error::Cancelled),
            _ = wait_cancel.cancelled() => Err(Error::Cancelled),
            result = work => result.map_err(|_| Error::Integrity)?,
        }
    }
    async fn selected(
        &self,
        candidate: &SkillCandidate,
        context: &SkillLookup,
        cancel: &CancellationToken,
    ) -> Result<crate::SkillRegistry> {
        self.signals.check(cancel)?;
        let locator: Locator =
            serde_json::from_value(candidate.locator().clone()).map_err(|_| Error::Integrity)?;
        if locator.cwd != context.cwd() || candidate.provider() != self.name {
            return Err(Error::Integrity);
        }
        let discovery = self.discover(context, cancel).await?;
        if locator.project != discovery.project_root() {
            return Err(Error::Integrity);
        }
        let directory = discovery
            .directories()
            .iter()
            .find(|d| d.name() == locator.source && d.rank() == candidate.rank())
            .ok_or(Error::Integrity)?;
        if !directory
            .registry()
            .catalog()
            .iter()
            .any(|info| info == candidate.info())
        {
            return Err(Error::Integrity);
        }
        Ok(directory.registry().clone())
    }
}
impl Drop for SkillFilesystem {
    fn drop(&mut self) {
        self.close();
    }
}

/// Registration-scoped owner: drop disposes the provider and all project watches,
/// even when another handle cloned the outer registration.
pub struct SkillFilesystemRegistration {
    provider: Arc<SkillFilesystem>,
    registration: SkillRegistration,
    cleanup: JoinHandle<()>,
}
impl SkillFilesystemRegistration {
    pub fn registration(&self) -> &SkillRegistration {
        &self.registration
    }
    pub fn mounted_projects(&self) -> Result<Vec<PathBuf>> {
        self.provider.mounted_projects()
    }
}
impl Drop for SkillFilesystemRegistration {
    fn drop(&mut self) {
        let _ = self.registration.dispose();
        self.provider.close();
        self.cleanup.abort();
    }
}

#[async_trait]
impl AsyncSkillProvider for SkillFilesystem {
    async fn list(
        &self,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<SkillObservation> {
        let cancel = cancel.child_token();
        let _guard = cancel.clone().drop_guard();
        let discovery = self.discover(context, &cancel).await?;
        let mut candidates = vec![];
        for directory in discovery.directories() {
            let locator = serde_json::to_value(Locator {
                cwd: context.cwd().into(),
                project: discovery.project_root().into(),
                source: directory.name().into(),
            })?;
            for info in directory.registry().catalog() {
                candidates.push(SkillCandidate::try_new(
                    info,
                    self.name.clone(),
                    directory.rank(),
                    locator.clone(),
                )?);
            }
        }
        let observation = SkillObservation::try_new(candidates, true)?;
        self.retain(discovery, &cancel).await?;
        self.signals.check(&cancel)?;
        Ok(observation)
    }
    async fn get(
        &self,
        candidate: &SkillCandidate,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<ActiveSkill> {
        let cancel = cancel.child_token();
        let _guard = cancel.clone().drop_guard();
        let registry = self.selected(candidate, context, &cancel).await?;
        let name = candidate.info().name.clone();
        let loaded = tokio::select! { biased;
            _ = self.signals.cancel.cancelled() => return Err(Error::Cancelled),
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            loaded = tokio::task::spawn_blocking(move || registry.activate(&name)) => loaded.map_err(|_| Error::Integrity)??,
        };
        self.signals.check(&cancel)?;
        if &loaded.info != candidate.info() {
            return Err(Error::Integrity);
        }
        Ok(loaded)
    }
    async fn reference(
        &self,
        candidate: &SkillCandidate,
        path: &str,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<String> {
        let cancel = cancel.child_token();
        let _guard = cancel.clone().drop_guard();
        let registry = self.selected(candidate, context, &cancel).await?;
        let info = candidate.info().clone();
        let path = path.to_owned();
        let loaded = tokio::select! { biased;
            _ = self.signals.cancel.cancelled() => return Err(Error::Cancelled),
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            loaded = tokio::task::spawn_blocking(move || registry.reference_at(&info.name, &path, &info.digest)) => loaded.map_err(|_| Error::Integrity)??,
        };
        self.signals.check(&cancel)?;
        Ok(loaded)
    }
}
