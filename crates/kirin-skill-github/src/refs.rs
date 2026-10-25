//! Mutable references are resolved once before all immutable tree/blob reads.
use super::{GitHubSkill, GitHubSource, checked_location, sha};
use kirin_core::{Error, Result};
use kirin_skill_store::SkillPackage;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

/// A checked branch/tag reference, or the repository default when absent.
/// Resolution is an observation; only the returned full commit pins package bytes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "RefData", into = "RefData")]
pub struct GitHubSkillRef {
    repository: String,
    path: String,
    reference: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefData {
    repository: String,
    path: String,
    reference: Option<String>,
}
impl GitHubSkillRef {
    pub fn try_new(
        repository: impl Into<String>,
        path: impl Into<String>,
        reference: Option<String>,
    ) -> Result<Self> {
        let path = path.into();
        let repository = checked_location(repository.into(), &path)?;
        if reference.as_deref().is_some_and(|reference| {
            reference.is_empty()
                || reference.len() > 1024
                || reference == "@"
                || reference.starts_with('-')
                || reference.ends_with('.')
                || reference.contains("..")
                || reference.contains("@{")
                || reference
                    .bytes()
                    .any(|b| b <= b' ' || b == 127 || b"~^:?*[\\".contains(&b))
                || reference
                    .split('/')
                    .any(|part| part.is_empty() || part.starts_with('.') || part.ends_with(".lock"))
        }) {
            return Err(Error::Invalid("GitHub branch or tag reference".into()));
        }
        Ok(Self {
            repository,
            path,
            reference,
        })
    }
    pub fn repository(&self) -> &str {
        &self.repository
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn reference(&self) -> Option<&str> {
        self.reference.as_deref()
    }
}
impl TryFrom<RefData> for GitHubSkillRef {
    type Error = Error;
    fn try_from(data: RefData) -> Result<Self> {
        Self::try_new(data.repository, data.path, data.reference)
    }
}
impl From<GitHubSkillRef> for RefData {
    fn from(value: GitHubSkillRef) -> Self {
        Self {
            repository: value.repository,
            path: value.path,
            reference: value.reference,
        }
    }
}
#[derive(Deserialize)]
struct Commit {
    sha: String,
}
impl GitHubSource {
    /// Resolve only; callers may inspect/store the checked immutable address.
    pub async fn resolve(
        &self,
        request: &GitHubSkillRef,
        cancel: CancellationToken,
    ) -> Result<GitHubSkill> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, self.resolve_inner(request)) =>
                result.map_err(|_| Error::Adapter("GitHub resolution deadline exceeded".into()))?,
        }
    }
    /// One whole-operation deadline includes reference resolution and acquisition.
    /// No partial package or implicit installation is returned on failure.
    pub async fn fetch_ref(
        &self,
        request: &GitHubSkillRef,
        cancel: CancellationToken,
    ) -> Result<SkillPackage> {
        let acquire = async {
            let address = self.resolve_inner(request).await?;
            self.acquire(&address).await
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, acquire) =>
                result.map_err(|_| Error::Adapter("GitHub acquisition deadline exceeded".into()))?,
        }
    }
    pub(super) async fn resolve_inner(&self, request: &GitHubSkillRef) -> Result<GitHubSkill> {
        let commit = if let Some(reference) = request.reference() {
            let commit: Commit = serde_json::from_slice(
                &self
                    .get(
                        request.repository(),
                        &["commits", reference],
                        &[("per_page", "1")],
                        "application/vnd.github+json",
                        8_000_000,
                    )
                    .await?,
            )
            .map_err(|_| Error::Integrity)?;
            commit.sha
        } else {
            self.head_commit(request.repository()).await?
        };
        GitHubSkill::try_new(&request.repository, &request.path, commit)
            .map_err(|_| Error::Integrity)
    }
    pub(super) async fn head_commit(&self, repository: &str) -> Result<String> {
        // With no selector, GitHub lists the repository default branch. All later
        // tree/blob reads use the single immutable commit observed here.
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
