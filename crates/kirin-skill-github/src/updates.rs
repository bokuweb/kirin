//! Read-only, provenance-bound checks against the repository's default branch.
use super::{GitHubSkill, GitHubSource, checked_location, sha};
use kirin_core::{Error, Result, valid_skill_name};
use kirin_skill_store::{PackageSource, SkillPackage, SkillStore};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

const MAX_CANDIDATE_BYTES: usize = 8_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatus {
    UpToDate,
    UpdateAvailable,
    Unavailable,
}

/// An observation of one installed package, never installation authority.
#[derive(Debug, Clone, Serialize)]
pub struct SkillUpdate {
    name: String,
    source: PackageSource,
    current_digest: String,
    status: UpdateStatus,
    latest_digest: Option<String>,
    latest_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bundle: Option<SkillPackage>,
}
impl SkillUpdate {
    fn try_new(current: &SkillPackage, latest: Option<SkillPackage>) -> Result<Self> {
        if latest
            .as_ref()
            .is_some_and(|p| p.name() != current.name() || p.source() != current.source())
        {
            return Err(Error::Integrity);
        }
        let status = match &latest {
            None => UpdateStatus::Unavailable,
            Some(latest) if latest.files() == current.files() => UpdateStatus::UpToDate,
            Some(_) => UpdateStatus::UpdateAvailable,
        };
        Ok(Self {
            name: current.name().into(),
            source: current.source().clone(),
            current_digest: current.digest(),
            status,
            latest_digest: latest.as_ref().map(SkillPackage::digest),
            latest_revision: latest
                .as_ref()
                .and_then(|p| p.revision().map(str::to_owned)),
            bundle: latest.filter(|_| status == UpdateStatus::UpdateAvailable),
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn source(&self) -> &PackageSource {
        &self.source
    }
    pub fn current_digest(&self) -> &str {
        &self.current_digest
    }
    pub fn status(&self) -> UpdateStatus {
        self.status
    }
    pub fn latest_digest(&self) -> Option<&str> {
        self.latest_digest.as_deref()
    }
    pub fn latest_revision(&self) -> Option<&str> {
        self.latest_revision.as_deref()
    }
    pub fn bundle(&self) -> Option<&SkillPackage> {
        self.bundle.as_ref()
    }
    fn candidate_bytes(&self) -> usize {
        self.bundle()
            .map_or(0, |p| p.files().values().map(Vec::len).sum())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateReport {
    store_revision: u64,
    updates: Vec<SkillUpdate>,
}
impl UpdateReport {
    fn try_new(store_revision: u64, updates: Vec<SkillUpdate>) -> Result<Self> {
        let names: BTreeSet<_> = updates.iter().map(|p| p.name()).collect();
        // Bound the raw candidate bytes, before JSON's byte-array expansion.
        let bytes: usize = updates.iter().map(SkillUpdate::candidate_bytes).sum();
        if updates.len() > 64 || names.len() != updates.len() || bytes > MAX_CANDIDATE_BYTES {
            return Err(Error::Invalid("skill update report limit".into()));
        }
        Ok(Self {
            store_revision,
            updates,
        })
    }
    /// Revision to use for later explicit installation; concurrent writes can
    /// invalidate it and must be handled through the store's normal CAS.
    pub fn store_revision(&self) -> u64 {
        self.store_revision
    }
    pub fn updates(&self) -> &[SkillUpdate] {
        &self.updates
    }
}

struct Location {
    repository: String,
    path: String,
}
impl Location {
    fn try_new(source: &PackageSource) -> Result<Self> {
        if source.provider() != "github" {
            return Err(Error::Invalid("GitHub update source".into()));
        }
        let mut parts = source.identifier().splitn(3, '/');
        let owner = parts.next().ok_or(Error::Integrity)?;
        let repo = parts.next().ok_or(Error::Integrity)?;
        let path = parts.next().unwrap_or("").to_owned();
        let repository = checked_location(format!("{owner}/{repo}"), &path)?;
        let canonical = if path.is_empty() {
            repository.clone()
        } else {
            format!("{repository}/{path}")
        };
        if canonical != source.identifier() {
            return Err(Error::Invalid("noncanonical GitHub update source".into()));
        }
        Ok(Self { repository, path })
    }
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
}
impl GitHubSource {
    /// Capture verified installed bytes, then check only their recorded GitHub
    /// origins. Nothing is executed, scanned, installed, or changed on disk.
    /// Per-origin failures become unavailable rows; cancellation and the total
    /// deadline return no partial report. Repository probes are cached per call.
    pub async fn check_updates(
        &self,
        store: &SkillStore,
        name: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<UpdateReport> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if name.is_some_and(|name| !valid_skill_name(name)) {
            return Err(Error::Invalid("skill package name".into()));
        }
        let (revision, packages) = store.packages()?;
        let check = async {
            let mut heads: BTreeMap<String, Option<String>> = BTreeMap::new();
            let mut updates = Vec::new();
            let mut candidate_bytes = 0;
            for current in packages
                .iter()
                .filter(|p| name.is_none_or(|n| p.name() == n))
            {
                let latest = self.check_one(current, &mut heads).await;
                // A different name or declared origin can never reassign provenance.
                let row = SkillUpdate::try_new(current, latest)
                    .or_else(|_| SkillUpdate::try_new(current, None))?;
                candidate_bytes += row.candidate_bytes();
                if candidate_bytes > MAX_CANDIDATE_BYTES {
                    return Err(Error::Invalid("skill update report limit".into()));
                }
                updates.push(row);
            }
            UpdateReport::try_new(revision, updates)
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, check) =>
                result.map_err(|_| Error::Adapter("GitHub update check deadline exceeded".into()))?,
        }
    }
    async fn check_one(
        &self,
        current: &SkillPackage,
        heads: &mut BTreeMap<String, Option<String>>,
    ) -> Option<SkillPackage> {
        let location = Location::try_new(current.source()).ok()?;
        let commit = if let Some(head) = heads.get(&location.repository) {
            head.clone()
        } else {
            let head = self.head_commit(&location.repository).await.ok();
            heads.insert(location.repository.clone(), head.clone());
            head
        }?;
        if current.revision() == Some(&commit) {
            return Some(current.clone());
        }
        let address = GitHubSkill::try_new(location.repository, location.path, commit).ok()?;
        self.acquire(&address).await.ok()
    }
    async fn head_commit(&self, repository: &str) -> Result<String> {
        // With no sha selector, GitHub lists from the default branch. Resolve it
        // once; all later tree/blob reads are pinned to this immutable commit.
        let commits: Vec<Commit> = serde_json::from_slice(
            &self
                .get(
                    repository,
                    &["commits"],
                    &[("per_page", "1")],
                    "application/vnd.github+json",
                    65_536,
                )
                .await?,
        )
        .map_err(|_| Error::Integrity)?;
        if commits.len() != 1 || !sha(&commits[0].sha) {
            return Err(Error::Integrity);
        }
        Ok(commits.into_iter().next().ok_or(Error::Integrity)?.sha)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn package(name: &str, large: bool) -> SkillPackage {
        let header = format!("---\nname: {name}\ndescription: Example\n---\nExample").into_bytes();
        let mut files = BTreeMap::from([("SKILL.md".into(), header)]);
        if large {
            files.insert("assets/first.bin".into(), vec![0; 1_000_000]);
            files.insert(
                "assets/data.bin".into(),
                vec![0; 1_000_000 - files["SKILL.md"].len()],
            );
        }
        SkillPackage::try_new(PackageSource::try_new("local", "example").unwrap(), files).unwrap()
    }
    #[test]
    fn report_construction_enforces_exact_aggregate_bytes_unique_names_and_count() {
        let mut rows = Vec::new();
        for index in 0..4 {
            let name = format!("skill-{index}");
            rows.push(
                SkillUpdate::try_new(&package(&name, false), Some(package(&name, true))).unwrap(),
            );
        }
        assert!(UpdateReport::try_new(0, rows.clone()).is_ok()); // exactly 8 MB
        rows.push(
            SkillUpdate::try_new(&package("extra", false), Some(package("extra", true))).unwrap(),
        );
        assert!(UpdateReport::try_new(0, rows).is_err());
        let row = SkillUpdate::try_new(&package("example", false), None).unwrap();
        assert!(UpdateReport::try_new(0, vec![row.clone(), row]).is_err());
        let rows = (0..65)
            .map(|i| SkillUpdate::try_new(&package(&format!("skill-{i}"), false), None).unwrap())
            .collect::<Vec<_>>();
        assert!(UpdateReport::try_new(0, rows[..64].to_vec()).is_ok());
        assert!(UpdateReport::try_new(0, rows).is_err());
    }
}
