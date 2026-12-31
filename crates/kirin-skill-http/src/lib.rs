//! Bounded acquisition from well-known skill indexes; installation requires review.

mod address;
mod browse_sh;
mod central_index;
mod clawhub;
pub use central_index::HermesIndexHttp;
pub use clawhub::{
    CachedClawHubCatalog, CachedClawHubSearch, ClawHubCatalog, ClawHubCatalogCache,
    ClawHubCatalogStop, ClawHubEntry, ClawHubOwnerOptions, ClawHubOwnerReport, ClawHubOwnerStop,
    ClawHubSearchKind, ClawHubSkill, ClawHubSource,
};
mod lobehub;
mod skills_sh;
pub use skills_sh::{SkillsShEntry, SkillsShSkill, SkillsShSource};
mod transport;
mod url;
pub use address::{WellKnownIndex, WellKnownSkill};
pub use browse_sh::{BrowseShDetails, BrowseShEntry, BrowseShSkill, BrowseShSource};
use kirin_core::{Error, Result};
use kirin_skill_store::{PackageSource, SkillPackage};
pub use lobehub::{LobeHubEntry, LobeHubSkill, LobeHubSource};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use transport::Transfer;
pub use url::{UrlDraft, UrlEntry, UrlFetch, UrlSkill, UrlSource};

/// Advertised metadata, checked independently of the instruction body.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "EntryData")]
pub struct WellKnownEntry {
    address: WellKnownSkill,
    description: String,
    files: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryData {
    address: WellKnownSkill,
    description: String,
    files: Vec<String>,
}
impl TryFrom<EntryData> for WellKnownEntry {
    type Error = Error;
    fn try_from(data: EntryData) -> Result<Self> {
        Self::try_new(data.address, data.description, data.files)
    }
}
impl WellKnownEntry {
    pub fn try_new(
        address: WellKnownSkill,
        description: String,
        files: Vec<String>,
    ) -> Result<Self> {
        if description.len() > 4096
            || description.chars().any(char::is_control)
            || files.is_empty()
            || files.len() > 128
        {
            return Err(Error::Invalid(
                "well-known skill metadata or file count".into(),
            ));
        }
        let mut placeholders = BTreeMap::new();
        for path in &files {
            SkillPackage::check_path(path)?;
            if placeholders.insert(path.clone(), Vec::new()).is_some() {
                return Err(Error::Invalid("duplicate well-known file".into()));
            }
        }
        if !placeholders.contains_key("SKILL.md") {
            return Err(Error::Invalid("well-known SKILL.md missing".into()));
        }
        // Reuse portable collision, reference count/depth and directory checks
        // before any file I/O. Placeholder bytes are never returned to callers.
        placeholders.insert(
            "SKILL.md".into(),
            format!(
                "---\nname: {}\ndescription: Manifest validation\n---\nManifest validation.",
                address.name()
            )
            .into_bytes(),
        );
        SkillPackage::try_new(address.source()?, placeholders)?;
        Ok(Self {
            address,
            description,
            files,
        })
    }
    pub fn address(&self) -> &WellKnownSkill {
        &self.address
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn files(&self) -> &[String] {
        &self.files
    }
}

#[derive(Deserialize)]
struct IndexData {
    skills: Vec<AdvertisedEntry>,
}
#[derive(Deserialize)]
struct AdvertisedEntry {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    files: Option<Vec<String>>,
}

/// Read-only HTTP acquisition. No ambient proxy, credentials, execution or install.
pub struct WellKnownSource {
    deadline: Duration,
    #[cfg(test)]
    test_addresses: Option<BTreeMap<String, Vec<std::net::SocketAddr>>>,
    #[cfg(test)]
    test_throttled: tokio::sync::Notify,
}
impl WellKnownSource {
    pub fn try_new(deadline: Duration) -> Result<Self> {
        if deadline.is_zero() || deadline > Duration::from_secs(120) {
            return Err(Error::Invalid("well-known acquisition deadline".into()));
        }
        Ok(Self {
            deadline,
            #[cfg(test)]
            test_addresses: None,
            #[cfg(test)]
            test_throttled: tokio::sync::Notify::new(),
        })
    }
    pub async fn catalog(
        &self,
        index: &WellKnownIndex,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<Vec<WellKnownEntry>> {
        if !(1..=100).contains(&limit) {
            return Err(Error::Invalid("well-known catalog limit".into()));
        }
        self.run(cancel, async {
            let mut transfer = Transfer::new(self);
            let mut entries = self.index(index, &mut transfer).await?;
            entries.truncate(limit);
            Ok(entries)
        })
        .await
    }
    /// Validate the whole catalog, then filter metadata before applying top-N.
    pub async fn search(
        &self,
        index: &WellKnownIndex,
        query: &str,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<Vec<WellKnownEntry>> {
        if query.len() > 1024 || query.chars().any(char::is_control) || !(1..=100).contains(&limit)
        {
            return Err(Error::Invalid("well-known search bounds".into()));
        }
        self.run(cancel, async {
            let entries = self.index(index, &mut Transfer::new(self)).await?;
            let query = query.to_lowercase();
            Ok(entries
                .into_iter()
                .filter(|entry| {
                    format!("{} {}", entry.address().name(), entry.description())
                        .to_lowercase()
                        .contains(&query)
                })
                .take(limit)
                .collect())
        })
        .await
    }
    pub async fn fetch(
        &self,
        address: &WellKnownSkill,
        cancel: CancellationToken,
    ) -> Result<SkillPackage> {
        self.run(cancel, async {
            let mut transfer = Transfer::new(self);
            // Always read a fresh index; discovery metadata is not download authority.
            let entry = self
                .index(address.index(), &mut transfer)
                .await?
                .into_iter()
                .find(|entry| entry.address.name() == address.name())
                .ok_or_else(|| Error::Invalid("well-known skill absent from index".into()))?;
            let mut files = BTreeMap::new();
            let mut total = 0;
            for path in &entry.files {
                let limit = if path == "SKILL.md" {
                    24_000
                } else if path.starts_with("references/") {
                    32_000
                } else {
                    1_000_000
                };
                let bytes = transfer
                    .get(address.file_url(path)?, limit.min(2_000_000 - total))
                    .await?;
                total += bytes.len();
                files.insert(path.clone(), bytes);
            }
            let package = SkillPackage::try_new(address.source()?, files)?;
            if package.name() != address.name() {
                return Err(Error::Invalid("well-known skill name mismatch".into()));
            }
            Ok(package)
        })
        .await
    }
    async fn index(
        &self,
        index: &WellKnownIndex,
        transfer: &mut Transfer<'_>,
    ) -> Result<Vec<WellKnownEntry>> {
        let bytes = transfer
            .get(
                Url::parse(index.index_url()).map_err(|_| Error::Integrity)?,
                1_000_000,
            )
            .await?;
        let data: IndexData = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Invalid("well-known index JSON".into()))?;
        if data.skills.len() > 1000 {
            return Err(Error::Invalid("well-known catalog count".into()));
        }
        let mut names = BTreeSet::new();
        data.skills
            .into_iter()
            .map(|raw| {
                if !names.insert(raw.name.clone()) {
                    return Err(Error::Invalid("duplicate well-known skill".into()));
                }
                let files = raw
                    .files
                    .filter(|files| !files.is_empty())
                    .unwrap_or_else(|| vec!["SKILL.md".into()]);
                WellKnownEntry::try_new(
                    WellKnownSkill::try_new(index.clone(), raw.name)?,
                    raw.description,
                    files,
                )
            })
            .collect()
    }
    async fn run<T>(
        &self,
        cancel: CancellationToken,
        operation: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, operation) => result.map_err(|_| Error::Adapter("well-known acquisition deadline".into()))?,
        }
    }
}

fn invalid_url() -> Error {
    Error::Invalid("well-known public HTTP URL".into())
}

#[cfg(test)]
mod tests;
