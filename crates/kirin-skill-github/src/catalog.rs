//! Commit-pinned, read-only discovery. Remote text is metadata, never instructions to execute.
use super::*;
use kirin_skills::ParsedSkill;

/// A bounded case-insensitive substring query; an empty query lists all entries.
#[derive(Debug, Clone)]
pub struct SkillQuery {
    text: String,
    limit: usize,
}
impl SkillQuery {
    pub fn try_new(text: impl Into<String>, limit: usize) -> Result<Self> {
        let text = text.into();
        if text.len() > 1024 || text.chars().any(char::is_control) || !(1..=100).contains(&limit) {
            return Err(Error::Invalid("skill catalog query or limit".into()));
        }
        Ok(Self {
            text: text.to_lowercase(),
            limit,
        })
    }
    pub(super) fn limit(&self) -> usize {
        self.limit
    }
    pub(super) fn matches(&self, entry: &GitHubCatalogEntry) -> bool {
        format!(
            "{} {} {}",
            entry.name,
            entry.description,
            entry.tags.join(" ")
        )
        .to_lowercase()
        .contains(&self.text)
    }
}

/// Checked SKILL.md metadata and the exact address to pass to `GitHubSource::fetch`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "CatalogEntryData")]
pub struct GitHubCatalogEntry {
    address: GitHubSkill,
    name: String,
    description: String,
    tags: Vec<String>,
    provider: Option<String>,
    category: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogEntryData {
    address: GitHubSkill,
    name: String,
    description: String,
    tags: Vec<String>,
    provider: Option<String>,
    category: Option<String>,
}
impl TryFrom<CatalogEntryData> for GitHubCatalogEntry {
    type Error = Error;
    fn try_from(data: CatalogEntryData) -> Result<Self> {
        // Reuse the admission grammar without treating cached metadata as instructions.
        let header = serde_yaml::to_string(&serde_json::json!({
            "name": data.name, "description": data.description, "tags": data.tags,
        }))
        .map_err(|_| Error::Integrity)?;
        let mut entry = Self::try_new(
            data.address,
            &format!("---\n{header}---\nDiscovery metadata."),
        )?;
        if data.provider.as_deref() != entry.provider.as_deref()
            || data
                .category
                .as_deref()
                .is_some_and(|s| !super::taps::valid_label(s))
        {
            return Err(Error::Invalid("cached skill metadata".into()));
        }
        entry.category = data.category;
        Ok(entry)
    }
}
impl GitHubCatalogEntry {
    pub fn try_new(address: GitHubSkill, source: &str) -> Result<Self> {
        let skill = ParsedSkill::try_new(source)?;
        let normalized = source.replace("\r\n", "\n");
        let header = normalized
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .ok_or(Error::Integrity)?
            .0;
        let metadata: serde_yaml::Value = serde_yaml::from_str(header)
            .map_err(|_| Error::Invalid("skill catalog YAML".into()))?;
        let nested = &metadata["metadata"]["hermes"]["tags"];
        let selected = if nested.is_null() || nested.as_sequence().is_some_and(Vec::is_empty) {
            &metadata["tags"]
        } else {
            nested
        };
        let tags: Vec<String> = if selected.is_null() {
            Vec::new()
        } else {
            selected
                .as_sequence()
                .ok_or_else(|| Error::Invalid("skill catalog tags".into()))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| Error::Invalid("skill catalog tags".into()))
                })
                .collect::<Result<_>>()?
        };
        if tags.len() > 64
            || tags.iter().any(|tag| {
                tag.trim().is_empty() || tag.len() > 128 || tag.chars().any(char::is_control)
            })
        {
            return Err(Error::Invalid("skill catalog tags".into()));
        }
        Ok(Self {
            provider: super::taps::provider_for(address.repository()).map(str::to_owned),
            category: None,
            address,
            name: skill.name().into(),
            description: skill.description().into(),
            tags,
        })
    }
    pub fn address(&self) -> &GitHubSkill {
        &self.address
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn tags(&self) -> &[String] {
        &self.tags
    }
    pub fn provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }
    pub(super) fn with_bucket(mut self, bucket: Option<&str>) -> Self {
        if self.category.is_none() {
            self.category = bucket.map(str::to_owned);
        }
        self
    }
}

/// A complete observation of immediate child skills, in remote tree order.
/// Construction checks that all entries belong to the same directory and commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "CatalogData")]
pub struct GitHubCatalog {
    address: GitHubSkill,
    entries: Vec<GitHubCatalogEntry>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogData {
    address: GitHubSkill,
    entries: Vec<GitHubCatalogEntry>,
}
impl TryFrom<CatalogData> for GitHubCatalog {
    type Error = Error;
    fn try_from(data: CatalogData) -> Result<Self> {
        Self::try_new(data.address, data.entries)
    }
}
impl GitHubCatalog {
    pub fn try_new(address: GitHubSkill, entries: Vec<GitHubCatalogEntry>) -> Result<Self> {
        let mut seen = BTreeSet::new();
        let prefix = if address.path().is_empty() {
            String::new()
        } else {
            format!("{}/", address.path())
        };
        if entries.len() > 256
            || entries.iter().any(|entry| {
                let path = entry.address.path();
                let child = path.strip_prefix(&prefix);
                entry.address.repository() != address.repository()
                    || entry.address.commit() != address.commit()
                    || child.is_none_or(|child| {
                        child.is_empty() || child.contains('/') || child.starts_with(['.', '_'])
                    })
                    || !seen.insert(path)
            })
        {
            return Err(Error::Invalid("skill catalog membership".into()));
        }
        Ok(Self { address, entries })
    }
    pub fn address(&self) -> &GitHubSkill {
        &self.address
    }
    pub fn entries(&self) -> &[GitHubCatalogEntry] {
        &self.entries
    }
    pub fn search(&self, query: &SkillQuery) -> Vec<&GitHubCatalogEntry> {
        self.entries
            .iter()
            .filter(|entry| query.matches(entry))
            .take(query.limit)
            .collect()
    }
}

impl GitHubSource {
    /// Read at most 256 SKILL.md files (24 KB each, 2 MB total). Any failure rejects the whole catalog.
    pub async fn catalog(
        &self,
        address: &GitHubSkill,
        cancel: CancellationToken,
    ) -> Result<GitHubCatalog> {
        let tap = GitHubTap::try_new(address.clone(), None)?;
        let read = async {
            if let Some(catalog) = self.cached_catalog(&tap).await {
                return Ok(catalog);
            }
            let catalog = self.catalog_inner(address).await?;
            self.cache_catalog(&tap, &catalog).await;
            Ok(catalog)
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, read) =>
                result.map_err(|_| Error::Adapter("GitHub catalog deadline exceeded".into()))?,
        }
    }
    /// Resolve the branch/tag once, sharing one deadline with all metadata reads.
    pub async fn catalog_ref(
        &self,
        request: &GitHubSkillRef,
        cancel: CancellationToken,
    ) -> Result<GitHubCatalog> {
        let tap = GitHubTap::try_new_ref(request.clone(), None)?;
        let read = async {
            if let Some(catalog) = self.cached_catalog(&tap).await {
                return Ok(catalog);
            }
            let address = self.resolve_inner(request).await?;
            let catalog = self.catalog_inner(&address).await?;
            self.cache_catalog(&tap, &catalog).await;
            Ok(catalog)
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, read) =>
                result.map_err(|_| Error::Adapter("GitHub catalog deadline exceeded".into()))?,
        }
    }
    pub(super) async fn catalog_inner(&self, address: &GitHubSkill) -> Result<GitHubCatalog> {
        let tree = self.catalog_tree(address).await?;
        self.catalog_from_tree(address, &tree).await
    }
    pub(super) async fn catalog_tree(&self, address: &GitHubSkill) -> Result<Tree> {
        let tree: Tree = serde_json::from_slice(
            &self
                .get(
                    address.repository(),
                    &["git", "trees", address.commit()],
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
        Ok(tree)
    }
    pub(super) async fn catalog_from_tree(
        &self,
        address: &GitHubSkill,
        tree: &Tree,
    ) -> Result<GitHubCatalog> {
        let prefix = if address.path().is_empty() {
            String::new()
        } else {
            format!("{}/", address.path())
        };
        let mut seen = BTreeSet::new();
        let mut candidates = Vec::new();
        let mut total = 0u64;
        let mut sidecar = None;
        for entry in &tree.tree {
            if entry.path == "skills.sh.json" {
                let size = entry.size.ok_or(Error::Integrity)?;
                if sidecar.is_some()
                    || !sha(&entry.sha)
                    || size > 128_000
                    || entry.kind != "blob"
                    || !matches!(entry.mode.as_str(), "100644" | "100755")
                {
                    return Err(Error::Integrity);
                }
                sidecar = Some((&entry.sha, size));
                total = total.checked_add(size).ok_or(Error::Integrity)?;
                if total > 2_000_000 {
                    return Err(Error::Integrity);
                }
            }
            // Reject symlink/submodule ancestors; unrelated leaf files are not skill metadata.
            if (entry.path == address.path()
                || address.path().starts_with(&format!("{}/", entry.path)))
                && (entry.kind != "tree" || entry.mode != "040000")
            {
                return Err(Error::Integrity);
            }
            let Some(relative) = entry.path.strip_prefix(&prefix) else {
                continue;
            };
            if relative.is_empty() {
                continue;
            }
            SkillPackage::check_path(relative).map_err(|_| Error::Integrity)?;
            if !sha(&entry.sha) || !seen.insert(relative) {
                return Err(Error::Integrity);
            }
            let Some((child, file)) = relative.split_once('/') else {
                continue;
            };
            if file != "SKILL.md" || child.starts_with(['.', '_']) {
                continue;
            }
            let directory = format!("{prefix}{child}");
            if entry.kind != "blob"
                || !matches!(entry.mode.as_str(), "100644" | "100755")
                || tree.tree.iter().any(|ancestor| {
                    ancestor.path == directory
                        && (ancestor.kind != "tree" || ancestor.mode != "040000")
                })
            {
                return Err(Error::Integrity);
            }
            let size = entry.size.ok_or(Error::Integrity)?;
            total = total.checked_add(size).ok_or(Error::Integrity)?;
            if size > 24_000 || total > 2_000_000 || candidates.len() >= 256 {
                return Err(Error::Integrity);
            }
            candidates.push((directory, &entry.sha, size));
        }
        let groups = if let Some((hash, size)) = sidecar {
            let bytes = self.catalog_blob(address.repository(), hash, size).await?;
            super::groupings::parse(&bytes)?
        } else {
            BTreeMap::new()
        };
        let mut entries = Vec::new();
        for (path, hash, size) in candidates {
            let bytes = self.catalog_blob(address.repository(), hash, size).await?;
            let source = std::str::from_utf8(&bytes).map_err(|_| Error::Integrity)?;
            let mut entry = GitHubCatalogEntry::try_new(
                GitHubSkill::try_new(address.repository(), path, address.commit())?,
                source,
            )
            .map_err(|_| Error::Integrity)?;
            entry.category = groups
                .get(entry.name())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    groups
                        .get(entry.address().path().rsplit('/').next().unwrap_or(""))
                        .filter(|s| !s.is_empty())
                })
                .cloned();
            entries.push(entry);
        }
        GitHubCatalog::try_new(address.clone(), entries).map_err(|_| Error::Integrity)
    }
    async fn catalog_blob(&self, repository: &str, hash: &str, size: u64) -> Result<Vec<u8>> {
        let bytes = self
            .get(
                repository,
                &["git", "blobs", hash],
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
        Ok(bytes)
    }
}
