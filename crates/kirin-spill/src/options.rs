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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_inline_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_inline_tokens: Option<u64>,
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
        Self::try_from_budget(directory, Some(max_inline_bytes), None)
    }
    pub fn try_new_tokens(directory: PathBuf, max_inline_tokens: u64) -> Result<Self> {
        crate::tokens::check_tokens(max_inline_tokens)?;
        Self::try_from_budget(directory, None, Some(max_inline_tokens))
    }
    fn try_from_budget(
        directory: PathBuf,
        max_inline_bytes: Option<usize>,
        max_inline_tokens: Option<u64>,
    ) -> Result<Self> {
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
                max_inline_tokens,
                cleanup_period_days: default_cleanup_days(),
            },
        })
    }
    pub fn directory(&self) -> &Path {
        &self.data.directory
    }
    /// Present only when the byte budget was selected.
    pub fn max_inline_bytes(&self) -> Option<usize> {
        self.data.max_inline_bytes
    }
    /// Present only when the fixed-density token budget was selected.
    pub fn max_inline_tokens(&self) -> Option<u64> {
        self.data.max_inline_tokens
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
        self.config(store)
    }
    #[cfg(not(unix))]
    pub fn try_open_in(&self, _: &kirin_runtime::RuntimeScope) -> Result<SpillConfig> {
        self.try_open()
    }
    #[cfg(unix)]
    pub fn try_open(&self) -> Result<SpillConfig> {
        let store = std::sync::Arc::new(crate::LocalSpillStore::try_new(self.directory())?);
        self.config(store)
    }
    #[cfg(not(unix))]
    pub fn try_open(&self) -> Result<SpillConfig> {
        Err(Error::Invalid("local spill requires Unix".into()))
    }
    #[cfg(unix)]
    fn config(&self, store: std::sync::Arc<crate::LocalSpillStore>) -> Result<SpillConfig> {
        match (self.max_inline_bytes(), self.max_inline_tokens()) {
            (Some(cap), None) => SpillConfig::try_new(store.clone(), store, cap),
            (None, Some(cap)) => SpillConfig::try_new_tokens(store.clone(), store, cap),
            _ => Err(Error::Integrity),
        }
    }
}
impl TryFrom<Data> for LocalSpillOptions {
    type Error = Error;
    fn try_from(data: Data) -> Result<Self> {
        let options = match (data.max_inline_bytes, data.max_inline_tokens) {
            (Some(cap), None) => Self::try_new(data.directory, cap),
            (None, Some(cap)) => Self::try_new_tokens(data.directory, cap),
            _ => Err(Error::Invalid(
                "select exactly one spill inline byte or token budget".into(),
            )),
        }?;
        options.try_with_cleanup_period_days(u64::from(data.cleanup_period_days))
    }
}
impl From<LocalSpillOptions> for Data {
    fn from(options: LocalSpillOptions) -> Self {
        options.data
    }
}
