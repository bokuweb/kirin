//! Command-owned adapters and ordered, cancellation-safe shutdown.
use crate::{
    mcp_watch::{ConfigFile, McpWatcher},
    skill_host::SkillHost,
};
use kirin_cli::Runtime;
use kirin_core::{Error, Result, Toolbox};
use kirin_mcp::ReloadableMcpTools;
use kirin_store::{FileStore, FileStoreReader};
use std::{path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;

pub(super) struct SignalHandler(tokio::task::JoinHandle<()>);
impl SignalHandler {
    pub(super) fn try_new(cancel: CancellationToken) -> Result<Self> {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("signal observation requires a Tokio runtime".into()))?;
        Ok(Self(handle.spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancel.cancel();
        })))
    }
}
impl Drop for SignalHandler {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) struct CommandRuntime {
    runtime: Runtime,
    sessions: Option<FileStoreReader>,
    owner: kirin_runtime::RuntimeScope,
}
impl CommandRuntime {
    pub(super) async fn try_new(
        path: PathBuf,
        watch_mcp: bool,
        watch_skills: bool,
    ) -> Result<Self> {
        let source = ConfigFile::try_new(path)?;
        let loaded = source.load().await?;
        let owner = Self::try_owner()?;
        let result = async {
            let spill = loaded
                .config
                .spill
                .as_ref()
                .map(|options| options.try_open_in(&owner))
                .transpose()?;
            let cache = loaded
                .config
                .session_search_cache
                .as_ref()
                .map(kirin_search::PreparedSearchCache::try_new)
                .transpose()?;
            let store = Arc::new(FileStore::try_new(&loaded.config.state_dir)?);
            let mut reader = FileStoreReader::try_new(&loaded.config.state_dir)?;
            if let Some(cache) = &cache {
                reader = reader.try_with_prepared_search(cache.clone())?;
            }
            let skills = SkillHost::try_from_config(&loaded.config, watch_skills)?;
            let tools = Arc::new(
                ReloadableMcpTools::connect(loaded.mcp.clone(), CancellationToken::new()).await?,
            );
            tools.catalog().await?;
            let watcher = watch_mcp
                .then(|| McpWatcher::try_start(source, tools.clone(), &loaded))
                .transpose()?;
            let mut runtime = Runtime::try_new(
                loaded.config.host,
                Arc::new(loaded.model),
                tools.clone(),
                store,
                Some(skills.source()),
            )?;
            if let Some(cache) = cache {
                runtime = runtime.try_with_prepared_search(cache)?;
            }
            if let Some(spill) = spill {
                runtime = runtime.try_with_spill(spill)?;
            }
            let mut host = Self::try_own(runtime, tools, skills, watcher, owner.clone()).await?;
            host.sessions = Some(reader);
            Ok(host)
        }
        .await;
        if result.is_err()
            && let Err(error) = owner.dispose().await
        {
            eprintln!("kirin: startup cleanup failed: {error}");
        }
        result
    }
    fn try_owner() -> Result<kirin_runtime::RuntimeScope> {
        kirin_runtime::ScopedRuntime::try_new(1, 0)?
            .try_scope(kirin_skills::SkillLayer::default(), 2)
    }
    async fn try_own(
        runtime: Runtime,
        tools: Arc<ReloadableMcpTools>,
        skills: SkillHost,
        watcher: Option<McpWatcher>,
        owner: kirin_runtime::RuntimeScope,
    ) -> Result<Self> {
        let runs = runtime.clone();
        owner
            .try_effect(move |setup| async move {
                // Callbacks run in reverse order, including after an earlier failure.
                setup.defer(move || async move {
                    let result = tools.shutdown().await;
                    let skills = skills.shutdown().await;
                    result.and(skills)
                })?;
                setup.defer(move || async move { runs.shutdown().await })?;
                setup.defer(move || async move {
                    match watcher {
                        Some(watcher) => watcher.stop().await,
                        None => Ok(()),
                    }
                })?;
                Ok(())
            })?
            .ready()
            .await?;
        Ok(Self {
            runtime,
            sessions: None,
            owner,
        })
    }
    pub(super) fn session_reader(&self) -> Result<FileStoreReader> {
        self.sessions
            .clone()
            .ok_or_else(|| kirin_core::Error::Invalid("command has no session reader".into()))
    }
    pub(super) async fn execute<F, Fut>(&self, command: F) -> Result<std::process::ExitCode>
    where
        F: FnOnce(Runtime) -> Fut,
        Fut: std::future::Future<Output = Result<std::process::ExitCode>>,
    {
        let result = command(self.runtime.clone()).await;
        let cleanup = self.owner.dispose().await;
        // Preserve the command's error, but never silently lose cleanup failure.
        if let Err(error) = &cleanup {
            eprintln!("kirin: command cleanup failed: {error}");
        }
        result.and_then(|exit| cleanup.map(|()| exit))
    }
}
#[cfg(test)]
#[path = "command_runtime_tests.rs"]
mod tests;
