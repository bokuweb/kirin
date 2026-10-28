use super::*;
use kirin_skill_github::{GitHubSkill, GitHubSkillRef, GitHubSource};
use kirin_skill_store::{PackageSource, SkillPackage};
use std::{collections::BTreeMap, time::Duration};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct IndexIdentifier(String);
impl IndexIdentifier {
    pub fn try_new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.trim().is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
            return Err(invalid());
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for IndexIdentifier {
    type Error = Error;
    fn try_from(value: String) -> Result<Self> {
        Self::try_new(value)
    }
}
impl From<IndexIdentifier> for String {
    fn from(value: IndexIdentifier) -> Self {
        value.0
    }
}
pub(super) fn unprefixed(value: &str) -> &str {
    [
        "skills-sh/",
        "skills.sh/",
        "official/",
        "github/",
        "clawhub/",
    ]
    .iter()
    .find_map(|prefix| value.strip_prefix(prefix))
    .unwrap_or(value)
}

/// Candidate paths are discovery hints, never mutable revision selectors or trust grants.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "LocationData")]
pub struct IndexLocation {
    repository: Option<GitHubSkillRef>,
    resolved: Option<GitHubSkillRef>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocationData {
    repository: Option<GitHubSkillRef>,
    resolved: Option<GitHubSkillRef>,
}
impl TryFrom<LocationData> for IndexLocation {
    type Error = Error;
    fn try_from(d: LocationData) -> Result<Self> {
        Self::try_new(d.repository, d.resolved)
    }
}
impl IndexLocation {
    pub fn try_new(
        repository: Option<GitHubSkillRef>,
        resolved: Option<GitHubSkillRef>,
    ) -> Result<Self> {
        if repository.is_none() && resolved.is_none() {
            return Err(invalid());
        }
        for target in repository.iter().chain(resolved.iter()) {
            if target.reference().is_some() {
                return Err(invalid());
            }
            PackageSource::try_new(
                "github",
                if target.path().is_empty() {
                    target.repository().into()
                } else {
                    format!("{}/{}", target.repository(), target.path())
                },
            )?;
        }
        Ok(Self {
            repository,
            resolved,
        })
    }
    pub fn repository(&self) -> Option<&GitHubSkillRef> {
        self.repository.as_ref()
    }
    pub fn resolved(&self) -> Option<&GitHubSkillRef> {
        self.resolved.as_ref()
    }
    pub(super) fn from_remote(
        repo: Option<String>,
        path: Option<String>,
        resolved: Option<String>,
    ) -> Result<Option<Self>> {
        let repository = repo
            .filter(|s| !s.is_empty())
            .map(|repo| {
                GitHubSkillRef::try_new(repo, path.unwrap_or_default().trim_end_matches('/'), None)
            })
            .transpose()?;
        let resolved = resolved
            .filter(|s| !s.is_empty())
            .map(|id| {
                let mut parts = id.splitn(3, '/');
                let owner = parts.next().unwrap_or("");
                let repo = parts.next().ok_or_else(invalid)?;
                GitHubSkillRef::try_new(
                    format!("{owner}/{repo}"),
                    parts.next().unwrap_or("").trim_end_matches('/'),
                    None,
                )
            })
            .transpose()?;
        if repository.is_none() && resolved.is_none() {
            Ok(None)
        } else {
            Self::try_new(repository, resolved).map(Some)
        }
    }
}

/// All reads are explicit; a successful search or metadata inspection never calls this boundary.
#[async_trait]
pub trait IndexGitHub: Send + Sync {
    async fn resolve(&self, repository: &str, cancel: CancellationToken) -> Result<GitHubSkill>;
    async fn fetch(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>>;
    async fn locate(
        &self,
        root: &GitHubSkill,
        slug: &str,
        cancel: CancellationToken,
    ) -> Result<Option<GitHubSkill>>;
}
#[async_trait]
impl IndexGitHub for GitHubSource {
    async fn resolve(&self, repository: &str, cancel: CancellationToken) -> Result<GitHubSkill> {
        GitHubSource::resolve(
            self,
            &GitHubSkillRef::try_new(repository, "", None)?,
            cancel,
        )
        .await
    }
    async fn fetch(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        self.fetch_if_present(address, cancel).await
    }
    async fn locate(
        &self,
        root: &GitHubSkill,
        slug: &str,
        cancel: CancellationToken,
    ) -> Result<Option<GitHubSkill>> {
        self.locate_skill(root, slug, cancel).await
    }
}

/// Index metadata and immutable GitHub provenance remain separately inspectable.
#[derive(Debug, Serialize)]
pub struct AcquiredIndexSkill {
    entry: IndexEntry,
    package: SkillPackage,
}
impl AcquiredIndexSkill {
    pub fn entry(&self) -> &IndexEntry {
        &self.entry
    }
    pub fn package(&self) -> &SkillPackage {
        &self.package
    }
    pub fn into_package(self) -> SkillPackage {
        self.package
    }
}
pub struct IndexAcquirer {
    github: Arc<dyn IndexGitHub>,
    deadline: Duration,
}
impl IndexAcquirer {
    pub fn try_new(github: Arc<dyn IndexGitHub>, deadline: Duration) -> Result<Self> {
        if deadline.is_zero() || deadline > Duration::from_secs(300) {
            return Err(invalid());
        }
        Ok(Self { github, deadline })
    }
    pub async fn fetch(
        &self,
        catalog: &IndexCatalog,
        identifier: &IndexIdentifier,
        cancel: CancellationToken,
    ) -> Result<Option<AcquiredIndexSkill>> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline,self.acquire(catalog,identifier,cancel.clone())) =>
                result.map_err(|_| Error::Adapter("central index acquisition deadline".into()))?,
        }
    }
    async fn pinned(
        &self,
        target: &GitHubSkillRef,
        roots: &mut BTreeMap<String, GitHubSkill>,
        cancel: CancellationToken,
    ) -> Result<GitHubSkill> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !roots.contains_key(target.repository()) {
            let root = self
                .github
                .resolve(target.repository(), cancel.clone())
                .await?;
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if root.repository() != target.repository() || !root.path().is_empty() {
                return Err(Error::Integrity);
            }
            roots.insert(target.repository().into(), root);
        }
        let root = roots.get(target.repository()).ok_or(Error::Integrity)?;
        GitHubSkill::try_new(root.repository(), target.path(), root.commit())
    }
    async fn fetch_at(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let package = self.github.fetch(address, cancel.clone()).await?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let source = address.source()?;
        if package
            .as_ref()
            .is_some_and(|p| p.source() != &source || p.revision() != Some(address.commit()))
        {
            return Err(Error::Integrity);
        }
        Ok(package)
    }
    async fn acquire(
        &self,
        catalog: &IndexCatalog,
        identifier: &IndexIdentifier,
        cancel: CancellationToken,
    ) -> Result<Option<AcquiredIndexSkill>> {
        let Some(entry) = catalog.lookup(identifier) else {
            return Ok(None);
        };
        let Some(location) = entry.location() else {
            return Ok(None);
        };
        let mut roots = BTreeMap::new();
        for target in location
            .resolved
            .iter()
            .chain(location.repository.iter().filter(|r| !r.path().is_empty()))
        {
            let address = self
                .pinned(target, &mut roots, cancel.child_token())
                .await?;
            if let Some(package) = self.fetch_at(&address, cancel.child_token()).await? {
                return Ok(Some(AcquiredIndexSkill {
                    entry: entry.clone(),
                    package,
                }));
            }
        }
        if entry.metadata.source() == "skills-sh"
            && let Some(target) = location
                .repository
                .as_ref()
                .filter(|r| !r.path().is_empty())
        {
            let root = self
                .pinned(
                    &GitHubSkillRef::try_new(target.repository(), "", None)?,
                    &mut roots,
                    cancel.child_token(),
                )
                .await?;
            let slug = target.path().rsplit('/').next().ok_or(Error::Integrity)?;
            let lookup_cancel = cancel.child_token();
            let located = self
                .github
                .locate(&root, slug, lookup_cancel.clone())
                .await?;
            if lookup_cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(address) = located {
                if address.repository() != root.repository() || address.commit() != root.commit() {
                    return Err(Error::Integrity);
                }
                if let Some(package) = self.fetch_at(&address, cancel.child_token()).await? {
                    return Ok(Some(AcquiredIndexSkill {
                        entry: entry.clone(),
                        package,
                    }));
                }
            }
        }
        Ok(None)
    }
}
