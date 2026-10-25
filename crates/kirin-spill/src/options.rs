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
            },
        })
    }
    pub fn directory(&self) -> &Path {
        &self.data.directory
    }
    pub fn max_inline_bytes(&self) -> usize {
        self.data.max_inline_bytes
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
        Self::try_new(data.directory, data.max_inline_bytes)
    }
}
impl From<LocalSpillOptions> for Data {
    fn from(options: LocalSpillOptions) -> Self {
        options.data
    }
}
