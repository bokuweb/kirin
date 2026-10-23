//! CLI-owned polling of MCP-only configuration, with last-good publication.
use super::ConfigData;
use kirin_core::{Error, Result};
use kirin_mcp::{McpConfiguration, ReloadableMcpTools};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

const CONFIG_LIMIT: u64 = 1_000_000;
const INTERVAL: Duration = Duration::from_millis(500);

/// Keep a lexical absolute path so atomic replacement and temporary removal of
/// the configured file remain observable, independently of process cwd changes.
pub(super) struct ConfigFile {
    path: PathBuf,
}
pub(super) struct LoadedConfig {
    pub(super) config: ConfigData,
    pub(super) mcp: McpConfiguration,
    pub(super) model: kirin_model::ConfiguredModel,
    key: Value,
}
impl ConfigFile {
    pub(super) fn try_new(path: PathBuf) -> Result<Self> {
        if path.as_os_str().is_empty() {
            return Err(Error::Invalid("configuration path is empty".into()));
        }
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir()?.join(path)
        };
        Ok(Self { path })
    }
    pub(super) async fn load(&self) -> Result<LoadedConfig> {
        let mut bytes = Vec::new();
        tokio::fs::File::open(&self.path)
            .await?
            .take(CONFIG_LIMIT + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() as u64 > CONFIG_LIMIT {
            return Err(Error::Invalid("configuration exceeds 1 MB".into()));
        }
        let config: ConfigData = serde_json::from_slice(&bytes)?;
        config.host.validate()?;
        // Validation has no network side effects. Other host settings are only
        // applied at startup, but a malformed full configuration is rejected.
        let model = kirin_model::ConfiguredModel::try_new(config.model.clone())?;
        let key = serde_json::to_value((
            &config.mcp,
            &config.mcp_reconnect,
            &config.mcp_startup,
            &config.mcp_request_timeout_ms,
            &config.mcp_protocols,
        ))?;
        let mcp = McpConfiguration::try_with_timeouts(
            config.mcp.clone(),
            config.mcp_reconnect.clone(),
            config.mcp_startup.clone(),
            config.mcp_request_timeout_ms.clone(),
        )?
        .try_with_protocols(config.mcp_protocols.clone())?;
        Ok(LoadedConfig {
            config,
            mcp,
            model,
            key,
        })
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Scan {
    Unchanged,
    Applied(u64),
}
struct Monitor {
    source: ConfigFile,
    tools: Arc<ReloadableMcpTools>,
    applied: Value,
}
impl Monitor {
    async fn scan(&mut self, cancel: &CancellationToken) -> Result<Scan> {
        let loaded = tokio::select! { biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = self.source.load() => result?,
        };
        if loaded.key == self.applied {
            return Ok(Scan::Unchanged);
        }
        let revision = self
            .tools
            .reload_changed(loaded.mcp, cancel.clone())
            .await?;
        // Cache only successful publication. Identical failed bytes must retry
        // when a server becomes available without another file write.
        self.applied = loaded.key;
        Ok(Scan::Applied(revision))
    }
}
/// The command owns this guard for its entire lifetime. Dropping it cancels
/// discovery and aborts the observer; it never closes accepted runtime calls.
pub(super) struct McpWatcher {
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}
impl McpWatcher {
    /// Stop observation and wait for in-flight discovery to leave the monitor.
    pub(super) async fn stop(mut self) -> Result<()> {
        self.cancel.cancel();
        (&mut self.task).await.map_err(|_| Error::Integrity)
    }
    pub(super) fn try_start(
        source: ConfigFile,
        tools: Arc<ReloadableMcpTools>,
        initial: &LoadedConfig,
    ) -> Result<Self> {
        Self::try_with_interval(source, tools, initial.key.clone(), INTERVAL)
    }
    fn try_with_interval(
        source: ConfigFile,
        tools: Arc<ReloadableMcpTools>,
        applied: Value,
        period: Duration,
    ) -> Result<Self> {
        if period < Duration::from_millis(10) || period > Duration::from_secs(60) {
            return Err(Error::Invalid("MCP observation interval".into()));
        }
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("MCP observation requires a Tokio runtime".into()))?;
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let mut monitor = Monitor {
            source,
            tools,
            applied,
        };
        let task = handle.spawn(async move {
            let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut failed = false;
            loop {
                tokio::select! { biased;
                    _ = stop.cancelled() => break,
                    _ = ticks.tick() => {},
                }
                match monitor.scan(&stop).await {
                    Ok(Scan::Applied(revision)) => {
                        failed = false;
                        eprintln!("kirin: MCP configuration applied (revision {revision})");
                    }
                    Ok(Scan::Unchanged) => {
                        if failed {
                            eprintln!("kirin: MCP configuration observation recovered");
                        }
                        failed = false;
                    }
                    Err(_) if stop.is_cancelled() => break,
                    Err(_) => {
                        if !failed {
                            // Do not print paths, parse snippets, URLs or process
                            // arguments: configuration may contain credentials.
                            eprintln!("kirin: MCP configuration update rejected; retaining current connections and retrying");
                        }
                        failed = true;
                    }
                }
            }
        });
        Ok(Self { cancel, task })
    }
}
impl Drop for McpWatcher {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

#[cfg(test)]
mod tests;
