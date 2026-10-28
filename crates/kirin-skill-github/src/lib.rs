//! Bounded GitHub acquisition. No installation, code execution or trust verdict.
mod cache;
mod catalog;
pub use cache::{CatalogCache, CatalogCacheKey};
mod default_taps;
mod groupings;
mod locate;
mod refs;
mod taps;
pub use catalog::{GitHubCatalog, GitHubCatalogEntry, SkillQuery};
pub use taps::{GitHubSearch, GitHubSearchReport, GitHubTap, GitHubTapObservation, TapOutcome};
mod retry;
pub use refs::GitHubSkillRef;
mod updates;
use kirin_core::{Error, Result};
use kirin_skill_store::{PackageSource, SkillPackage};
use reqwest::{Client, Url, header};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
pub use updates::{SkillUpdate, UpdateReport, UpdateStatus};

/// Exact public/private repository directory at an immutable commit, not a branch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "AddressData", into = "AddressData")]
pub struct GitHubSkill {
    repository: String,
    path: String,
    commit: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AddressData {
    repository: String,
    path: String,
    commit: String,
}
impl GitHubSkill {
    pub fn try_new(
        repository: impl Into<String>,
        path: impl Into<String>,
        commit: impl Into<String>,
    ) -> Result<Self> {
        let repository = repository.into();
        let path = path.into();
        let commit = commit.into();
        let repository = checked_location(repository, &path)?;
        if !sha(&commit) {
            return Err(Error::Invalid("GitHub immutable commit".into()));
        }
        Ok(Self {
            repository,
            path,
            commit,
        })
    }
    pub fn repository(&self) -> &str {
        &self.repository
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn commit(&self) -> &str {
        &self.commit
    }
    pub fn source(&self) -> Result<PackageSource> {
        PackageSource::try_new(
            "github",
            if self.path.is_empty() {
                self.repository.clone()
            } else {
                format!("{}/{}", self.repository, self.path)
            },
        )
    }
}
fn checked_location(repository: String, path: &str) -> Result<String> {
    let parts: Vec<_> = repository.split('/').collect();
    if parts.len() != 2
        || parts.iter().any(|part| {
            part.is_empty()
                || part.len() > 100
                || matches!(*part, "." | "..")
                || part.ends_with('.')
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        || parts[0].len() > 39
        || parts[0].starts_with('-')
        || parts[0].ends_with('-')
        || !parts[0]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(Error::Invalid(
            "GitHub repository or immutable commit".into(),
        ));
    }
    if !path.is_empty() {
        SkillPackage::check_path(path)?;
    }
    Ok(repository.to_ascii_lowercase())
}
impl TryFrom<AddressData> for GitHubSkill {
    type Error = Error;
    fn try_from(value: AddressData) -> Result<Self> {
        Self::try_new(value.repository, value.path, value.commit)
    }
}
impl From<GitHubSkill> for AddressData {
    fn from(value: GitHubSkill) -> Self {
        Self {
            repository: value.repository,
            path: value.path,
            commit: value.commit,
        }
    }
}
fn sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Owns a fixed-origin HTTPS client. Response URLs and download URLs are never used.
/// An optional token is sent only to api.github.com; redirects are rejected.
pub struct GitHubSource {
    client: Client,
    endpoint: Url,
    deadline: Duration,
    retry: retry::RetryPolicy,
    rate_limit: std::sync::Mutex<retry::RateLimit>,
    catalog_cache: Option<std::sync::Arc<dyn CatalogCache>>,
    credential_scope: String,
}
impl GitHubSource {
    pub fn try_new(token: Option<&str>) -> Result<Self> {
        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            header::HeaderValue::from_static("kirin-skill-github/0.1"),
        );
        headers.insert(
            "X-GitHub-Api-Version",
            header::HeaderValue::from_static("2022-11-28"),
        );
        if let Some(token) = token {
            if token.is_empty()
                || token.len() > 4096
                || !token.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err(Error::Invalid("GitHub token".into()));
            }
            let mut authorization = header::HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| Error::Invalid("GitHub token".into()))?;
            authorization.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, authorization);
        }
        let client = Client::builder()
            .default_headers(headers)
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| Error::Adapter("GitHub client".into()))?;
        Ok(Self {
            client,
            catalog_cache: None,
            credential_scope: kirin_core::digest(&serde_json::to_vec(&token)?),
            endpoint: Url::parse("https://api.github.com/").map_err(|_| Error::Integrity)?,
            deadline: Duration::from_secs(120),
            retry: retry::RetryPolicy::try_new(Duration::from_secs(1))?,
            rate_limit: std::sync::Mutex::new(retry::RateLimit::Ready),
        })
    }
    /// All or nothing: cancellation, missing blobs and truncated trees return no package.
    /// The caller separately reviews the digest before installing it in a store.
    pub async fn fetch(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> Result<SkillPackage> {
        self.fetch_if_present(address, cancel)
            .await?
            .ok_or(Error::Integrity)
    }
    /// Missing SKILL.md is a discovery miss. Transport, tree and byte-integrity
    /// failures remain errors and must never trigger substitution with another skill.
    pub async fn fetch_if_present(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, self.acquire_if_present(address)) =>
                result.map_err(|_| Error::Adapter("GitHub acquisition deadline exceeded".into()))?,
        }
    }
    async fn acquire(&self, address: &GitHubSkill) -> Result<SkillPackage> {
        self.acquire_if_present(address)
            .await?
            .ok_or(Error::Integrity)
    }
    async fn acquire_if_present(&self, address: &GitHubSkill) -> Result<Option<SkillPackage>> {
        let tree: Tree = serde_json::from_slice(
            &self
                .get(
                    &address.repository,
                    &["git", "trees", &address.commit],
                    &[("recursive", "1")],
                    "application/vnd.github+json",
                    8_000_000,
                )
                .await?,
        )
        .map_err(|_| Error::Integrity)?;
        if tree.truncated || !sha(&tree.sha) || tree.tree.len() > 20_000 {
            return Err(Error::Integrity);
        }
        let prefix = if address.path.is_empty() {
            String::new()
        } else {
            format!("{}/", address.path)
        };
        let mut members = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut total = 0u64;
        for entry in tree.tree {
            // Reject link/submodule ancestors as well as entries inside the selected directory.
            let ancestor = !address.path.is_empty()
                && (entry.path == address.path
                    || address.path.starts_with(&format!("{}/", entry.path)));
            if ancestor && (entry.kind != "tree" || entry.mode != "040000") {
                return Err(Error::Integrity);
            }
            let Some(relative) = entry.path.strip_prefix(&prefix) else {
                continue;
            };
            if relative.is_empty() {
                continue;
            }
            SkillPackage::check_path(relative)?;
            if !seen.insert(relative.to_owned()) || !sha(&entry.sha) {
                return Err(Error::Integrity);
            }
            match (entry.kind.as_str(), entry.mode.as_str()) {
                ("tree", "040000") => (),
                ("blob", "100644" | "100755") => {
                    let size = entry.size.ok_or(Error::Integrity)?;
                    total = total.checked_add(size).ok_or(Error::Integrity)?;
                    if size > 1_000_000 || total > 2_000_000 || members.len() >= 128 {
                        return Err(Error::Integrity);
                    }
                    members.insert(relative.to_owned(), (entry.sha, size));
                }
                _ => return Err(Error::Integrity),
            }
        }
        if !members.contains_key("SKILL.md") {
            return Ok(None);
        }
        let mut files = BTreeMap::new();
        for (path, (hash, size)) in members {
            let bytes = self
                .get(
                    &address.repository,
                    &["git", "blobs", &hash],
                    &[],
                    "application/vnd.github.raw+json",
                    size as usize,
                )
                .await?;
            let mut hasher = Sha1::new();
            hasher.update(format!("blob {}\0", bytes.len()));
            hasher.update(&bytes);
            if bytes.len() as u64 != size || format!("{:x}", hasher.finalize()) != hash {
                return Err(Error::Integrity);
            }
            files.insert(path, bytes);
        }
        SkillPackage::try_new_at_revision(address.source()?, files, &address.commit).map(Some)
    }
    async fn get(
        &self,
        repository: &str,
        route: &[&str],
        query: &[(&str, &str)],
        accept: &str,
        limit: usize,
    ) -> Result<Vec<u8>> {
        let mut url = self.endpoint.clone();
        url.path_segments_mut()
            .map_err(|_| Error::Integrity)?
            .extend(["repos"])
            .extend(repository.split('/'))
            .extend(route);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        for attempt in 0..3 {
            loop {
                let wait = self
                    .rate_limit
                    .lock()
                    .map_err(|_| Error::Integrity)?
                    .wait()?;
                if let Some(wait) = wait {
                    tokio::time::sleep(wait).await;
                } else {
                    break;
                }
            }
            let response = self
                .client
                .get(url.clone())
                .header(header::ACCEPT, accept)
                .send()
                .await;
            let mut response = match response {
                Ok(response) => response,
                Err(error) => {
                    if !error.is_builder()
                        && !error.is_redirect()
                        && let Some(wait) = self.retry.transport_wait(attempt)
                    {
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                    return Err(Error::Adapter("GitHub request failed".into()));
                }
            };
            let status = response.status();
            if retry::RetryPolicy::limited(status, response.headers()) || status.is_server_error() {
                let now = std::time::SystemTime::now();
                if retry::RetryPolicy::limited(status, response.headers()) {
                    self.rate_limit
                        .lock()
                        .map_err(|_| Error::Integrity)?
                        .observe(self.retry.response_delay(
                            status,
                            response.headers(),
                            attempt,
                            now,
                        ));
                }
                let wait = self
                    .retry
                    .response_wait(status, response.headers(), attempt, now);
                drop(response);
                if let Some(wait) = wait {
                    tokio::time::sleep(wait).await;
                    continue;
                }
                return Err(Error::Transient);
            }
            if status.as_u16() != 200 {
                return Err(Error::Adapter(format!("GitHub HTTP {}", status.as_u16())));
            }
            if response
                .content_length()
                .is_some_and(|size| size > limit as u64)
            {
                return Err(Error::Integrity);
            }
            let mut bytes = Vec::new();
            loop {
                let chunk = match response.chunk().await {
                    Ok(Some(chunk)) => chunk,
                    Ok(None) => return Ok(bytes),
                    Err(_) => break,
                };
                if chunk.len() > limit.saturating_sub(bytes.len()) {
                    return Err(Error::Integrity);
                }
                bytes.extend_from_slice(&chunk);
            }
            // The failed body and its bytes are discarded before another attempt.
            drop(response);
            if let Some(wait) = self.retry.transport_wait(attempt) {
                tokio::time::sleep(wait).await;
                continue;
            }
            return Err(Error::Adapter("GitHub body failed".into()));
        }
        Err(Error::Transient)
    }
}
// External protocol DTOs are untrusted and are validated before becoming a package.
#[derive(Deserialize)]
struct Tree {
    sha: String,
    truncated: bool,
    tree: Vec<Entry>,
}
#[derive(Deserialize)]
struct Entry {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    sha: String,
    size: Option<u64>,
}

#[cfg(test)]
mod tests;
