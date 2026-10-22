use kirin_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Untrusted configuration. Enabling shell requires at least one existing root.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InlineShellOptionsData {
    pub trusted_roots: Vec<PathBuf>,
    pub timeout_ms: u64,
    pub max_output_chars: usize,
    pub max_commands: usize,
}
impl Default for InlineShellOptionsData {
    fn default() -> Self {
        Self {
            trusted_roots: vec![],
            timeout_ms: 10_000,
            max_output_chars: 4000,
            max_commands: 32,
        }
    }
}
#[derive(Debug, Clone, Serialize)]
#[serde(transparent)]
pub struct InlineShellOptions(InlineShellOptionsData);
impl InlineShellOptions {
    pub fn try_new(mut data: InlineShellOptionsData) -> Result<Self> {
        if !cfg!(unix) {
            return Err(Error::Invalid(
                "inline shell requires Unix process groups".into(),
            ));
        }
        if data.trusted_roots.is_empty()
            || data.trusted_roots.len() > 64
            || !(1..=120_000).contains(&data.timeout_ms)
            || !(1..=16_000).contains(&data.max_output_chars)
            || !(1..=128).contains(&data.max_commands)
        {
            return Err(Error::Invalid(
                "inline shell limits or trusted roots".into(),
            ));
        }
        for root in &mut data.trusted_roots {
            *root = root.canonicalize()?;
            if !root.is_dir() {
                return Err(Error::Invalid(
                    "inline shell root must be a directory".into(),
                ));
            }
        }
        data.trusted_roots.sort();
        data.trusted_roots.dedup();
        Ok(Self(data))
    }
    pub fn to_data(&self) -> InlineShellOptionsData {
        self.0.clone()
    }
    pub(crate) fn limits(&self) -> &InlineShellOptionsData {
        &self.0
    }
    pub(crate) fn trusts(&self, directory: &Path) -> bool {
        self.0
            .trusted_roots
            .iter()
            .any(|root| directory.starts_with(root))
    }
}
impl<'de> Deserialize<'de> for InlineShellOptions {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        Self::try_new(InlineShellOptionsData::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
