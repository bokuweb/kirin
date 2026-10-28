//! Checked central-index discovery and explicit, commit-pinned acquisition. No installation.
mod acquisition;
mod loading;
pub use acquisition::*;
use async_trait::async_trait;
use kirin_core::{Error, Result};
use kirin_skill_hub::{DiscoveryTrust, SearchRequest, SearchSource, SkillMeta, SourceDescriptor};
pub use loading::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const MAX_INDEX_BYTES: usize = 64_000_000;
pub const MAX_INDEX_ENTRIES: usize = 200_000;

fn invalid() -> Error {
    Error::Invalid("central skill index".into())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "EntryData")]
pub struct IndexEntry {
    metadata: SkillMeta,
    tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<IndexLocation>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryData {
    metadata: SkillMeta,
    tags: Vec<String>,
    #[serde(default)]
    location: Option<IndexLocation>,
}
impl TryFrom<EntryData> for IndexEntry {
    type Error = Error;
    fn try_from(d: EntryData) -> Result<Self> {
        Self::try_new_with_location(d.metadata, d.tags, d.location)
    }
}
impl IndexEntry {
    pub fn try_new(metadata: SkillMeta, tags: Vec<String>) -> Result<Self> {
        Self::try_new_with_location(metadata, tags, None)
    }
    pub fn try_new_with_location(
        metadata: SkillMeta,
        tags: Vec<String>,
        location: Option<IndexLocation>,
    ) -> Result<Self> {
        if metadata.trust_level() != DiscoveryTrust::Community
            || tags.len() > 256
            || tags
                .iter()
                .any(|s| s.len() > 1024 || s.chars().any(char::is_control))
        {
            return Err(invalid());
        }
        Ok(Self {
            metadata,
            tags,
            location,
        })
    }
    pub fn metadata(&self) -> &SkillMeta {
        &self.metadata
    }
    pub fn tags(&self) -> &[String] {
        &self.tags
    }
    pub fn location(&self) -> Option<&IndexLocation> {
        self.location.as_ref()
    }
}

/// Remote authority labels are deliberately discarded. Only checked metadata is retained.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "CatalogData")]
pub struct IndexCatalog {
    entries: Vec<IndexEntry>,
    rejected_entries: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogData {
    entries: Vec<IndexEntry>,
    rejected_entries: usize,
}
impl TryFrom<CatalogData> for IndexCatalog {
    type Error = Error;
    fn try_from(d: CatalogData) -> Result<Self> {
        Self::try_new(d.entries, d.rejected_entries)
    }
}
#[derive(Deserialize)]
struct RemoteDocument {
    skills: Vec<serde_json::Value>,
}
#[derive(Deserialize)]
struct RemoteEntry {
    name: String,
    identifier: String,
    #[serde(default)]
    description: String,
    #[serde(default = "default_source")]
    source: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    extra: Option<RemoteExtra>,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    resolved_github_id: Option<String>,
}
#[derive(Deserialize)]
struct RemoteExtra {
    #[serde(default)]
    provider: Option<String>,
}
fn default_source() -> String {
    "hermes-index".into()
}
impl IndexCatalog {
    pub fn try_new(entries: Vec<IndexEntry>, rejected_entries: usize) -> Result<Self> {
        if entries.len() > MAX_INDEX_ENTRIES
            || rejected_entries > MAX_INDEX_ENTRIES.saturating_sub(entries.len())
        {
            return Err(invalid());
        }
        // Canonical cache data obeys the same byte budget as network data.
        // A writer cannot smuggle a huge catalog through individually valid rows.
        let catalog = Self {
            entries,
            rejected_entries,
        };
        let mut counter = ByteBudget(0);
        serde_json::to_writer(&mut counter, &catalog).map_err(|_| invalid())?;
        Ok(catalog)
    }
    pub fn try_from_remote(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_INDEX_BYTES {
            return Err(invalid());
        }
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let document: RemoteDocument = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        if document.skills.len() > MAX_INDEX_ENTRIES {
            return Err(invalid());
        }
        let mut entries = Vec::with_capacity(document.skills.len());
        let mut rejected = 0;
        for raw in document.skills {
            let entry = serde_json::from_value::<RemoteEntry>(raw)
                .map_err(|_| invalid())
                .and_then(|raw| {
                    let location =
                        IndexLocation::from_remote(raw.repo, raw.path, raw.resolved_github_id)?;
                    let source = if raw.source == "skills.sh" {
                        "skills-sh".into()
                    } else {
                        raw.source
                    };
                    let provider = raw.extra.and_then(|e| e.provider).filter(|s| !s.is_empty());
                    let meta = SkillMeta::try_new(
                        raw.name,
                        raw.description,
                        source,
                        raw.identifier,
                        DiscoveryTrust::Community,
                        provider,
                    )?;
                    IndexEntry::try_new_with_location(meta, raw.tags, location)
                });
            match entry {
                Ok(entry) => entries.push(entry),
                Err(_) => rejected += 1,
            }
        }
        Self::try_new(entries, rejected)
    }
    pub fn entries(&self) -> &[IndexEntry] {
        &self.entries
    }
    pub fn rejected_entries(&self) -> usize {
        self.rejected_entries
    }
    /// Exact identifiers take precedence over earlier aliases. Strip at most one
    /// known source prefix, preserving case and index order.
    pub fn lookup(&self, identifier: &IndexIdentifier) -> Option<&IndexEntry> {
        self.entries
            .iter()
            .find(|e| e.metadata.identifier() == identifier.as_str())
            .or_else(|| {
                self.entries.iter().find(|e| {
                    acquisition::unprefixed(e.metadata.identifier())
                        == acquisition::unprefixed(identifier.as_str())
                })
            })
    }
    /// Provider filtering precedes ranking and the top-N cut. Stable ties preserve index order.
    pub fn search(&self, request: &SearchRequest) -> Vec<SkillMeta> {
        let query = request.query().to_lowercase();
        finish_matches(
            self.entries
                .iter()
                .filter_map(|e| rank(e, request, &query))
                .collect(),
            request,
        )
    }
}

fn rank<'a>(
    entry: &'a IndexEntry,
    request: &SearchRequest,
    query: &str,
) -> Option<(usize, &'a SkillMeta)> {
    let meta = &entry.metadata;
    if !request.accepts_provider(meta) {
        return None;
    }
    if query.trim().is_empty() {
        return Some((0, meta));
    }
    let name = meta.name().to_lowercase();
    let provider = meta.provider().unwrap_or("").to_lowercase();
    let haystack = format!(
        "{} {} {} {} {}",
        name,
        meta.description().to_lowercase(),
        entry.tags.join(" ").to_lowercase(),
        meta.identifier().to_lowercase(),
        provider
    );
    if !haystack.contains(query) {
        return None;
    }
    let ranks = [
        name == query,
        name.starts_with(query),
        provider == query,
        name.split_whitespace()
            .chain(provider.split_whitespace())
            .any(|w| w == query),
        name.contains(query),
        true,
    ];
    Some((ranks.iter().position(|&b| b).unwrap_or(5), meta))
}
fn finish_matches(
    mut matches: Vec<(usize, &SkillMeta)>,
    request: &SearchRequest,
) -> Vec<SkillMeta> {
    matches.sort_by_key(|(rank, _)| *rank);
    matches
        .into_iter()
        .take(request.per_source_limit())
        .map(|(_, m)| m.clone())
        .collect()
}

struct ByteBudget(usize);
impl std::io::Write for ByteBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_INDEX_BYTES.saturating_sub(self.0) {
            return Err(std::io::Error::other("central index size"));
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// An immutable availability snapshot, registered only after acquisition and validation.
pub struct IndexSource {
    descriptor: SourceDescriptor,
    catalog: Arc<IndexCatalog>,
}
impl IndexSource {
    pub fn try_new(catalog: Arc<IndexCatalog>) -> Result<Self> {
        Ok(Self {
            descriptor: SourceDescriptor::try_new("hermes-index", !catalog.entries.is_empty())?,
            catalog,
        })
    }
}
#[async_trait]
impl SearchSource for IndexSource {
    fn descriptor(&self) -> &SourceDescriptor {
        &self.descriptor
    }
    async fn search(
        &self,
        request: &SearchRequest,
        cancel: CancellationToken,
    ) -> Result<Vec<SkillMeta>> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let query = request.query().to_lowercase();
        let mut matches = Vec::new();
        // Large catalogs must not starve the run deadline or cancellation task.
        for chunk in self.catalog.entries.chunks(256) {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            matches.extend(chunk.iter().filter_map(|e| rank(e, request, &query)));
            tokio::task::yield_now().await;
        }
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(finish_matches(matches, request))
    }
}
