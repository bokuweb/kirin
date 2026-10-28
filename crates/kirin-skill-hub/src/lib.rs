//! Checked, bounded discovery across host-registered skill registry adapters.
use async_trait::async_trait;
use futures::{StreamExt, stream};
use kirin_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Assigned by the host adapter, never inferred from a remote provider label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryTrust {
    Community,
    Trusted,
    Builtin,
}

/// Discovery text is inert metadata; it cannot activate a skill or authorize a fetch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "MetaData")]
pub struct SkillMeta {
    name: String,
    description: String,
    source: String,
    identifier: String,
    trust_level: DiscoveryTrust,
    provider: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MetaData {
    name: String,
    description: String,
    source: String,
    identifier: String,
    trust_level: DiscoveryTrust,
    #[serde(default)]
    provider: Option<String>,
}
impl TryFrom<MetaData> for SkillMeta {
    type Error = Error;
    fn try_from(d: MetaData) -> Result<Self> {
        Self::try_new(
            d.name,
            d.description,
            d.source,
            d.identifier,
            d.trust_level,
            d.provider,
        )
    }
}
impl SkillMeta {
    pub fn try_new(
        name: String,
        description: String,
        source: String,
        identifier: String,
        trust_level: DiscoveryTrust,
        provider: Option<String>,
    ) -> Result<Self> {
        if !text(&name, 4096)
            || description.len() > 32_000
            || !text(&identifier, 4096)
            || !source_id(&source)
            || provider.as_ref().is_some_and(|s| !text(s, 128))
        {
            return Err(invalid("metadata"));
        }
        Ok(Self {
            name,
            description,
            source,
            identifier,
            trust_level,
            provider,
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn identifier(&self) -> &str {
        &self.identifier
    }
    pub fn trust_level(&self) -> DiscoveryTrust {
        self.trust_level
    }
    pub fn provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }
}
fn invalid(what: &str) -> Error {
    Error::Invalid(format!("skill hub {what}"))
}
fn text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn source_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Immutable source identity and an already-observed central-index availability.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "DescriptorData")]
pub struct SourceDescriptor {
    id: String,
    index_available: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescriptorData {
    id: String,
    index_available: bool,
}
impl TryFrom<DescriptorData> for SourceDescriptor {
    type Error = Error;
    fn try_from(d: DescriptorData) -> Result<Self> {
        Self::try_new(d.id, d.index_available)
    }
}
impl SourceDescriptor {
    pub fn try_new(id: impl Into<String>, index_available: bool) -> Result<Self> {
        let id = id.into();
        if !source_id(&id)
            || matches!(id.as_str(), "all")
            || (index_available && id != "hermes-index")
        {
            return Err(invalid("source descriptor"));
        }
        Ok(Self {
            id,
            index_available,
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "FilterData", into = "FilterData")]
pub struct SearchFilter(FilterData);
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum FilterData {
    All,
    Source(String),
    Provider(String),
}
impl TryFrom<FilterData> for SearchFilter {
    type Error = Error;
    fn try_from(d: FilterData) -> Result<Self> {
        Self::checked(d)
    }
}
impl From<SearchFilter> for FilterData {
    fn from(d: SearchFilter) -> Self {
        d.0
    }
}
impl SearchFilter {
    pub fn all() -> Self {
        Self(FilterData::All)
    }
    pub fn try_new_source(id: impl Into<String>) -> Result<Self> {
        Self::checked(FilterData::Source(id.into()))
    }
    pub fn try_new_provider(name: impl Into<String>) -> Result<Self> {
        Self::checked(FilterData::Provider(name.into()))
    }
    fn checked(filter: FilterData) -> Result<Self> {
        match filter {
            FilterData::Source(ref s) if !source_id(s) || s == "all" => {
                Err(invalid("source filter"))
            }
            FilterData::Provider(ref s) if !text(s, 128) => Err(invalid("provider filter")),
            FilterData::Provider(s) => {
                let normalized = s.trim().to_lowercase();
                if !text(&normalized, 128) {
                    return Err(invalid("provider filter"));
                }
                Ok(Self(FilterData::Provider(normalized)))
            }
            other => Ok(Self(other)),
        }
    }
}
/// Query and provider filtering must happen in adapters before their top-N cut.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "RequestData")]
pub struct SearchRequest {
    query: String,
    limit: usize,
    per_source_limit: usize,
    filter: SearchFilter,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestData {
    query: String,
    limit: usize,
    per_source_limit: usize,
    filter: SearchFilter,
}
impl TryFrom<RequestData> for SearchRequest {
    type Error = Error;
    fn try_from(d: RequestData) -> Result<Self> {
        Self::try_new(d.query, d.limit, d.per_source_limit, d.filter)
    }
}
impl SearchRequest {
    pub fn try_new(
        query: String,
        limit: usize,
        per_source_limit: usize,
        filter: SearchFilter,
    ) -> Result<Self> {
        if query.len() > 1024
            || query.chars().any(char::is_control)
            || !(1..=100).contains(&limit)
            || !(1..=100).contains(&per_source_limit)
        {
            return Err(invalid("search bounds"));
        }
        Ok(Self {
            query,
            limit,
            per_source_limit,
            filter,
        })
    }
    pub fn query(&self) -> &str {
        &self.query
    }
    pub fn per_source_limit(&self) -> usize {
        self.per_source_limit
    }
    pub fn source(&self) -> Option<&str> {
        if let FilterData::Source(s) = &self.filter.0 {
            Some(s)
        } else {
            None
        }
    }
    pub fn provider(&self) -> Option<&str> {
        if let FilterData::Provider(p) = &self.filter.0 {
            Some(p)
        } else {
            None
        }
    }
    pub fn accepts_provider(&self, entry: &SkillMeta) -> bool {
        self.provider().is_none_or(|p| {
            entry
                .provider()
                .is_some_and(|actual| actual.to_lowercase() == p)
        })
    }
}

/// Host-owned adapters must stop I/O when their future is dropped or cancellation is signaled.
#[async_trait]
pub trait SearchSource: Send + Sync {
    fn descriptor(&self) -> &SourceDescriptor;
    async fn search(
        &self,
        request: &SearchRequest,
        cancel: CancellationToken,
    ) -> Result<Vec<SkillMeta>>;
}
struct Registered {
    descriptor: SourceDescriptor,
    source: Arc<dyn SearchSource>,
}
pub struct SkillHub {
    sources: Vec<Registered>,
    timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchPhase {
    Primary,
    Fallback,
}
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SearchOutcome {
    Completed { count: usize },
    Failed,
    TimedOut,
    Skipped,
}
#[derive(Debug, Clone, Serialize)]
pub struct SourceObservation {
    source: String,
    phase: Option<SearchPhase>,
    outcome: SearchOutcome,
}
impl SourceObservation {
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn phase(&self) -> Option<SearchPhase> {
        self.phase
    }
    pub fn outcome(&self) -> &SearchOutcome {
        &self.outcome
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct SearchReport {
    entries: Vec<SkillMeta>,
    observations: Vec<SourceObservation>,
}
impl SearchReport {
    pub fn entries(&self) -> &[SkillMeta] {
        &self.entries
    }
    pub fn observations(&self) -> &[SourceObservation] {
        &self.observations
    }
}
const INDEX_COVERS: &[&str] = &["github", "skills-sh", "clawhub", "lobehub", "well-known"];

impl SkillHub {
    pub fn try_new(sources: Vec<Arc<dyn SearchSource>>, timeout: Duration) -> Result<Self> {
        let mut seen = BTreeSet::new();
        if !(1..=32).contains(&sources.len())
            || timeout.is_zero()
            || timeout > Duration::from_secs(300)
        {
            return Err(invalid("sources or deadline"));
        }
        let sources = sources
            .into_iter()
            .map(|source| {
                let descriptor = source.descriptor().clone();
                if !seen.insert(descriptor.id.clone()) {
                    return Err(invalid("duplicate source"));
                }
                Ok(Registered { descriptor, source })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self { sources, timeout })
    }
    pub async fn search(
        &self,
        request: &SearchRequest,
        cancel: CancellationToken,
    ) -> Result<SearchReport> {
        let token = cancel.child_token();
        let _guard = token.clone().drop_guard();
        if token.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let deadline = Instant::now() + self.timeout;
        let index_available = !matches!(request.filter.0, FilterData::Source(_))
            && self.sources.iter().any(|s| s.descriptor.index_available);
        let active: Vec<_> = self
            .sources
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let id = s.descriptor.id();
                let selected = match &request.filter.0 {
                    FilterData::Source(want) => id == want || id == "official",
                    _ => true,
                };
                (selected && !(index_available && INDEX_COVERS.contains(&id))).then_some(i)
            })
            .collect();
        let mut report = SearchReport {
            entries: vec![],
            observations: self
                .sources
                .iter()
                .map(|s| SourceObservation {
                    source: s.descriptor.id.clone(),
                    phase: None,
                    outcome: SearchOutcome::Skipped,
                })
                .collect(),
        };
        self.fan_out(
            &active,
            SearchPhase::Primary,
            request,
            deadline,
            &token,
            &mut report,
        )
        .await?;
        // A completed empty index (including an adapter failure, as upstream's
        // exception-to-empty boundary does) retries registries within 8 seconds.
        let index_empty = active.iter().any(|&i| {
            self.sources[i].descriptor.id() == "hermes-index"
                && matches!(
                    report.observations[i].outcome,
                    SearchOutcome::Completed { count: 0 } | SearchOutcome::Failed
                )
        });
        if index_empty && !request.query.trim().is_empty() && request.provider().is_none() {
            let fallback: Vec<_> = self
                .sources
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    let id = s.descriptor.id();
                    (id != "github" && INDEX_COVERS.contains(&id) && !active.contains(&i))
                        .then_some(i)
                })
                .collect();
            self.fan_out(
                &fallback,
                SearchPhase::Fallback,
                request,
                deadline.min(Instant::now() + Duration::from_secs(8)),
                &token,
                &mut report,
            )
            .await?;
        }
        // Replacement keeps the first identifier's slot. Stable trust sorting
        // consequently retains completion order for equal-trust entries.
        let mut positions = BTreeMap::<String, usize>::new();
        let mut merged: Vec<SkillMeta> = Vec::new();
        for entry in report.entries {
            if let Some(&i) = positions.get(&entry.identifier) {
                if entry.trust_level > merged[i].trust_level {
                    merged[i] = entry;
                }
            } else {
                positions.insert(entry.identifier.clone(), merged.len());
                merged.push(entry);
            }
        }
        merged.sort_by_key(|e| std::cmp::Reverse(e.trust_level));
        merged.truncate(request.limit);
        report.entries = merged;
        if token.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(report)
    }
    async fn fan_out(
        &self,
        active: &[usize],
        phase: SearchPhase,
        request: &SearchRequest,
        deadline: Instant,
        cancel: &CancellationToken,
        report: &mut SearchReport,
    ) -> Result<()> {
        for &i in active {
            report.observations[i].phase = Some(phase);
            report.observations[i].outcome = SearchOutcome::TimedOut;
        }
        if active.is_empty() {
            return Ok(());
        }
        // Own the indices so the iterator does not borrow `active` across awaits;
        // this keeps the search future Send for hosts that spawn it.
        let indices = active.to_vec();
        let futures = indices.into_iter().map(|i| async move {
            (
                i,
                self.sources[i]
                    .source
                    .search(request, cancel.child_token())
                    .await,
            )
        });
        let mut pending = stream::iter(futures).buffer_unordered(8);
        loop {
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                _ = tokio::time::sleep_until(deadline) => break,
                next = pending.next() => next,
            };
            let Some((i, result)) = next else {
                break;
            };
            match result {
                Ok(entries) if entries.len() <= request.per_source_limit => {
                    let entries: Vec<_> = entries
                        .into_iter()
                        .filter(|e| request.accepts_provider(e))
                        .collect();
                    report.observations[i].outcome = SearchOutcome::Completed {
                        count: entries.len(),
                    };
                    report.entries.extend(entries);
                }
                _ => report.observations[i].outcome = SearchOutcome::Failed,
            }
        }
        Ok(())
    }
}
