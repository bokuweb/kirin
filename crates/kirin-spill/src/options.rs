use crate::SpillConfig;
use kirin_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "Data", into = "Data")]
pub struct LocalSpillOptions {
    data: Data,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    directory: PathBuf,
    max_inline_bytes: usize,
    #[serde(
        default = "default_cleanup_days",
        skip_serializing_if = "is_default_cleanup_days"
    )]
    cleanup_period_days: u32,
}
fn default_cleanup_days() -> u32 {
    30
}
fn is_default_cleanup_days(days: &u32) -> bool {
    *days == default_cleanup_days()
}
impl LocalSpillOptions {
    pub fn try_new(directory: PathBuf, max_inline_bytes: usize) -> Result<Self> {
        crate::policy::check_budget(max_inline_bytes)?;
        if directory.file_name().is_none()
            || directory
                .to_str()
                .is_none_or(|s| s.is_empty() || s.len() > 7000 || s.chars().any(char::is_control))
        {
            return Err(Error::Invalid("spill directory".into()));
        }
        Ok(Self {
            data: Data {
                directory,
                max_inline_bytes,
                cleanup_period_days: default_cleanup_days(),
            },
        })
    }
    pub fn directory(&self) -> &Path {
        &self.data.directory
    }
    pub fn max_inline_bytes(&self) -> usize {
        self.data.max_inline_bytes
    }
    pub fn cleanup_period_days(&self) -> u32 {
        self.data.cleanup_period_days
    }
    pub fn try_with_cleanup_period_days(mut self, days: u64) -> Result<Self> {
        self.data.cleanup_period_days = crate::cleanup::check_days(days)?;
        Ok(self)
    }
    /// Open storage and register one nonblocking startup sweep with this owner.
    /// Explicitly dispose the owner before stopping its executor.
    #[cfg(unix)]
    pub fn try_open_in(&self, owner: &kirin_runtime::RuntimeScope) -> Result<SpillConfig> {
        let store = std::sync::Arc::new(crate::LocalSpillStore::try_new(self.directory())?);
        let request = crate::SpillCleanup::try_new(
            u64::from(self.cleanup_period_days()),
            std::time::SystemTime::now(),
        )?;
        if request.cutoff().is_some() {
            store.try_start_cleanup(owner, request)?;
        }
        SpillConfig::try_new(store.clone(), store, self.max_inline_bytes())
    }
    #[cfg(not(unix))]
    pub fn try_open_in(&self, _: &kirin_runtime::RuntimeScope) -> Result<SpillConfig> {
        self.try_open()
    }
    #[cfg(unix)]
    pub fn try_open(&self) -> Result<SpillConfig> {
        let store = std::sync::Arc::new(crate::LocalSpillStore::try_new(self.directory())?);
        SpillConfig::try_new(store.clone(), store, self.max_inline_bytes())
    }
    #[cfg(not(unix))]
    pub fn try_open(&self) -> Result<SpillConfig> {
        Err(Error::Invalid("local spill requires Unix".into()))
    }
}
impl TryFrom<Data> for LocalSpillOptions {
    type Error = Error;
    fn try_from(data: Data) -> Result<Self> {
        Self::try_new(data.directory, data.max_inline_bytes)?
            .try_with_cleanup_period_days(u64::from(data.cleanup_period_days))
    }
}
impl From<LocalSpillOptions> for Data {
    fn from(options: LocalSpillOptions) -> Self {
        options.data
    }
}
