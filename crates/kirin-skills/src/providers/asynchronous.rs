use super::*;
use async_trait::async_trait;
use std::{
    future::Future,
    path::{Component, Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

/// Validated lexical lookup context. Construction performs no filesystem I/O;
/// symlink aliases remain distinct contexts and need not exist on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillLookup {
    cwd: PathBuf,
}
impl SkillLookup {
    pub fn try_new(cwd: PathBuf) -> Result<Self> {
        let text = cwd
            .to_str()
            .ok_or_else(|| Error::Invalid("skill lookup cwd encoding".into()))?;
        if !cwd.is_absolute()
            || text.len() > 4096
            || text.contains('\0')
            || cwd.components().any(|part| part == Component::ParentDir)
        {
            return Err(Error::Invalid("skill lookup cwd".into()));
        }
        Ok(Self {
            cwd: cwd.components().collect(),
        })
    }
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }
}

/// Async metadata discovery and uncached definition/reference reads. Providers
/// must bind references to the candidate digest. Cancellation drops the future;
/// providers owning background work must also observe the supplied token.
#[async_trait]
pub trait AsyncSkillProvider: Send + Sync {
    async fn list(
        &self,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<SkillObservation>;
    async fn get(
        &self,
        candidate: &SkillCandidate,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<ActiveSkill>;
    async fn reference(
        &self,
        candidate: &SkillCandidate,
        path: &str,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<String>;
}

pub(super) enum ProviderDispatch {
    Sync(Arc<dyn SkillProvider>),
    Async(Arc<dyn AsyncSkillProvider>),
}
impl ProviderDispatch {
    pub(super) fn is_async(&self) -> bool {
        matches!(self, Self::Async(_))
    }
    fn sync(&self) -> Result<&dyn SkillProvider> {
        match self {
            Self::Sync(provider) => Ok(provider.as_ref()),
            Self::Async(_) => Err(Error::Invalid(
                "async skill provider requires async access".into(),
            )),
        }
    }
    pub(super) fn list(&self) -> Result<SkillObservation> {
        self.sync()?.list()
    }
    pub(super) fn get(&self, candidate: &SkillCandidate) -> Result<ActiveSkill> {
        self.sync()?.get(candidate)
    }
    pub(super) fn reference(&self, candidate: &SkillCandidate, path: &str) -> Result<String> {
        self.sync()?.reference(candidate, path)
    }
    async fn list_async(
        &self,
        context: Option<&SkillLookup>,
        cancel: CancellationToken,
    ) -> Result<SkillObservation> {
        match self {
            Self::Async(provider) => provider.list(required(context)?, cancel).await,
            Self::Sync(provider) => {
                let provider = provider.clone();
                tokio::task::spawn_blocking(move || provider.list())
                    .await
                    .map_err(|_| Error::Integrity)?
            }
        }
    }
    async fn get_async(
        &self,
        candidate: &SkillCandidate,
        context: Option<&SkillLookup>,
        cancel: CancellationToken,
    ) -> Result<ActiveSkill> {
        match self {
            Self::Async(provider) => provider.get(candidate, required(context)?, cancel).await,
            Self::Sync(provider) => {
                let provider = provider.clone();
                let candidate = candidate.clone();
                tokio::task::spawn_blocking(move || provider.get(&candidate))
                    .await
                    .map_err(|_| Error::Integrity)?
            }
        }
    }
    async fn reference_async(
        &self,
        candidate: &SkillCandidate,
        path: &str,
        context: Option<&SkillLookup>,
        cancel: CancellationToken,
    ) -> Result<String> {
        match self {
            Self::Async(provider) => {
                provider
                    .reference(candidate, path, required(context)?, cancel)
                    .await
            }
            Self::Sync(provider) => {
                let provider = provider.clone();
                let candidate = candidate.clone();
                let path = path.to_owned();
                tokio::task::spawn_blocking(move || provider.reference(&candidate, &path))
                    .await
                    .map_err(|_| Error::Integrity)?
            }
        }
    }
}
fn required(context: Option<&SkillLookup>) -> Result<&SkillLookup> {
    context.ok_or_else(|| Error::Invalid("async skill lookup requires cwd".into()))
}
fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
async fn cancellable<T, F, Fut>(
    cancel: &CancellationToken,
    lifetime: &CancellationToken,
    operation: F,
) -> Result<T>
where
    F: FnOnce(CancellationToken) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    check_cancel(cancel)?;
    let token = cancel.child_token();
    let _guard = token.clone().drop_guard();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        _ = lifetime.cancelled() => Err(Error::Integrity),
        result = operation(token) => result,
    };
    check_cancel(cancel)?;
    result
}

impl SkillView {
    async fn revalidate_selection(
        &self,
        revision: u64,
        selected: &Selected,
        cancel: &CancellationToken,
    ) -> Result<u64> {
        check_cancel(cancel)?;
        if self.check_selection(revision, selected).is_ok() {
            return Ok(revision);
        }
        for _ in 0..self.revalidation_attempts {
            let observed = self.observe_async(cancel.clone()).await?;
            if !observed.stable {
                return Err(Error::Transient);
            }
            let current = observed
                .winners
                .get(&selected.candidate.info.name)
                .ok_or(Error::Integrity)?;
            if current.owner != selected.owner
                || current.candidate != selected.candidate
                || current.depth != selected.depth
                || current.local_order != selected.local_order
            {
                return Err(Error::Integrity);
            }
            if self.check_selection(observed.revision, current).is_ok() {
                return Ok(observed.revision);
            }
            check_cancel(cancel)?;
        }
        Err(Error::Integrity)
    }
    /// Observe using async providers and offload synchronous adapters to blocking
    /// workers. Cancelling a wait cannot preempt an already running sync adapter;
    /// its late result is discarded and never published to the registry.
    pub async fn observe_async(&self, cancel: CancellationToken) -> Result<SkillSnapshot> {
        for attempt in 0..2 {
            check_cancel(&cancel)?;
            let (revision, records) = match self.start_collection(true)? {
                CollectionStart::Cached(snapshot) => return Ok(snapshot),
                CollectionStart::Fresh { revision, records } => (revision, records),
            };
            let mut collection = Collection::default();
            for (record, depth) in records {
                let observation = cancellable(&cancel, &record.lifetime, |token| {
                    record.provider.list_async(self.key.lookup.as_ref(), token)
                })
                .await;
                if matches!(observation, Err(Error::Cancelled)) {
                    return Err(Error::Cancelled);
                }
                collection.add(record, depth, observation, self.inner.diagnostics.as_ref())?;
            }
            check_cancel(&cancel)?;
            if let Some(snapshot) = self.finish_collection(revision, collection, attempt)? {
                return Ok(snapshot);
            }
        }
        unreachable!("bounded collection returns on its second observation")
    }
    pub async fn refresh_async(&self, cancel: CancellationToken) -> Result<()> {
        let observation = self.observe_async(cancel.clone()).await?;
        check_cancel(&cancel)?;
        self.publish(observation)
    }
    /// Refresh current candidates without publishing incomplete metadata.
    /// An unstable observation cannot authorize body or reference reads.
    pub async fn refresh_selection_async(
        &self,
        cancel: CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        let observation = self.observe_async(cancel.clone()).await?;
        check_cancel(&cancel)?;
        self.publish_selection(observation)
    }
    /// Refresh current candidates, retaining the last complete model catalog.
    pub async fn refresh_catalog_async(
        &self,
        cancel: CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        match self.refresh_selection_async(cancel).await {
            // Publication validates stability and revision while holding topology.
            Err(Error::Transient) => Ok(SkillCatalogRefresh::Incomplete),
            result => result,
        }
    }
    pub async fn activate_for_async(
        &self,
        name: &str,
        origin: SkillOrigin,
        cancel: CancellationToken,
    ) -> Result<ActiveSkill> {
        check_cancel(&cancel)?;
        let (revision, selected) = self.pinned(name)?;
        let revision = self
            .revalidate_selection(revision, &selected, &cancel)
            .await?;
        if !selected.candidate.info.permits(origin) {
            return Err(Error::Invalid("skill invocation is not permitted".into()));
        }
        let loaded = cancellable(&cancel, &selected.lifetime, |token| {
            selected
                .provider
                .get_async(&selected.candidate, self.key.lookup.as_ref(), token)
        })
        .await?;
        if loaded.info != selected.candidate.info {
            self.inner.change(selected.owner, false)?;
            return Err(Error::Integrity);
        }
        self.revalidate_selection(revision, &selected, &cancel)
            .await?;
        Ok(loaded)
    }
    pub async fn reference_at_async(
        &self,
        skill: &str,
        path: &str,
        expected_digest: &str,
        cancel: CancellationToken,
    ) -> Result<String> {
        check_cancel(&cancel)?;
        let (revision, selected) = self.pinned(skill)?;
        let revision = self
            .revalidate_selection(revision, &selected, &cancel)
            .await?;
        if selected.candidate.info.digest != expected_digest {
            return Err(Error::Integrity);
        }
        let content = cancellable(&cancel, &selected.lifetime, |token| {
            selected.provider.reference_async(
                &selected.candidate,
                path,
                self.key.lookup.as_ref(),
                token,
            )
        })
        .await?;
        self.revalidate_selection(revision, &selected, &cancel)
            .await?;
        Ok(content)
    }
}
