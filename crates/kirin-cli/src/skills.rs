//! Managed package acquisition/review, independent of runtime/provider config.
use clap::Subcommand;
use kirin_core::{Result, digest};
use kirin_skill_github::{
    GitHubSearch, GitHubSkill, GitHubSkillRef, GitHubSource, GitHubTap, SkillQuery,
};
use kirin_skill_guard::{SkillGuard, TrustLevel};
use kirin_skill_http::{
    BrowseShSkill, BrowseShSource, ClawHubOwnerOptions, ClawHubSkill, ClawHubSource, LobeHubSkill,
    LobeHubSource, SkillsShSkill, SkillsShSource, UrlDraft, UrlSkill, UrlSource, WellKnownIndex,
    WellKnownSkill, WellKnownSource,
};
use kirin_skill_store::{PackageSource, SkillPackage, SkillStore};
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;
mod hub;

#[derive(Subcommand)]
pub(super) enum SkillsCommand {
    /// Search community ClawHub metadata without installing instructions.
    SearchClawhub {
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Optional SQLite file for complete catalog metadata (six-hour TTL).
        #[arg(long)]
        catalog_cache: Option<PathBuf>,
    },
    /// Walk ClawHub catalog pages, reporting whether the snapshot is complete.
    CatalogClawhub {
        /// Stop after a whole page reaches this count; zero requests a full walk.
        #[arg(long, default_value_t = 200)]
        max_items: usize,
        /// Optional SQLite file shared with search-clawhub; partial walks are not saved.
        #[arg(long)]
        catalog_cache: Option<PathBuf>,
        /// Fill missing owners within a separate budget, returning an enrichment report.
        #[arg(long)]
        enrich_owners: bool,
        /// Concurrent owner requests (1 through 30; default 30).
        #[arg(long, requires = "enrich_owners")]
        owner_workers: Option<usize>,
        /// Enrichment budget in milliseconds (default 10000).
        #[arg(long, requires = "enrich_owners", value_parser = clap::value_parser!(u64).range(1..=119_000))]
        owner_budget_ms: Option<u64>,
    },
    /// Inspect community ClawHub metadata without installing instructions.
    InspectClawhub {
        #[arg(long)]
        identifier: String,
    },
    /// Acquire a versioned ClawHub bundle for review.
    FetchClawhub {
        #[arg(long)]
        identifier: String,
    },
    /// Search configured skill registries concurrently, retaining partial results.
    SearchHub {
        /// Explicit registry configuration (128 KB max); independent of model config.
        #[arg(long)]
        sources: PathBuf,
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long, default_value_t = 50)]
        per_source_limit: usize,
        #[arg(long, conflicts_with = "provider")]
        source: Option<String>,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long, default_value_t = 30_000)]
        timeout_ms: u64,
    },
    /// Inspect checked metadata for an identifier in the configured central index.
    InspectIndex {
        #[arg(long)]
        sources: PathBuf,
        #[arg(long)]
        identifier: String,
        #[arg(long, default_value_t = 30_000)]
        timeout_ms: u64,
    },
    /// Fetch a central-index result as a commit-pinned bundle for review.
    FetchIndex {
        #[arg(long)]
        sources: PathBuf,
        #[arg(long)]
        identifier: String,
        #[arg(long, default_value_t = 30_000)]
        timeout_ms: u64,
    },
    /// Query skills.sh without model configuration or installing instructions.
    SearchSkillsSh {
        #[arg(long)]
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Acquire a skills.sh result from GitHub at one immutable commit for review.
    FetchSkillsSh {
        #[arg(long)]
        identifier: String,
    },
    /// Search the official community browse.sh catalog without installing instructions.
    SearchBrowseSh {
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Inspect advertised browse.sh metadata.
    InspectBrowseSh {
        #[arg(long)]
        identifier: String,
    },
    /// Fetch a checked browse.sh package for review.
    FetchBrowseSh {
        #[arg(long)]
        identifier: String,
    },
    /// Search the official community LobeHub catalog without installing instructions.
    SearchLobehub {
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Inspect complete advertised metadata from the official LobeHub catalog.
    InspectLobehub {
        #[arg(long)]
        identifier: String,
    },
    /// Convert an official LobeHub agent into a checked package for review.
    FetchLobehub {
        #[arg(long)]
        identifier: String,
    },
    /// Inspect a Markdown URL and its explicit support-file paths without downloading assets.
    InspectUrl {
        #[arg(long)]
        url: String,
    },
    /// Download a Markdown URL and referenced files as a checked bundle for review.
    FetchUrl {
        #[arg(long)]
        url: String,
        /// Preserve raw instructions as a checked draft for offline naming.
        #[arg(long)]
        draft: bool,
    },
    /// Finalize a saved URL draft offline; review the resulting package before installation.
    NameUrlDraft {
        #[arg(long)]
        draft: PathBuf,
        /// Override metadata/URL name; required when neither provides a useful slug.
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// List advertised metadata from a well-known HTTP skill index.
    SearchHttp {
        /// Public HTTP(S) site/prefix or explicit index.json URL.
        #[arg(long)]
        url: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Download a well-known skill as a checked bundle for review.
    FetchHttp {
        #[arg(long)]
        url: String,
        #[arg(long)]
        name: String,
    },
    /// Search 1–32 configured GitHub taps; include an outcome for each tap.
    SearchTaps {
        /// JSON array of validated revision selectors and optional bucket labels (128 KB max).
        #[arg(long, required_unless_present = "default_taps")]
        taps: Option<PathBuf>,
        /// Include the 24 bundled directories before any configured taps (32 total max).
        #[arg(long)]
        default_taps: bool,
        /// Restrict repositories by their known provider label before network I/O.
        #[arg(long)]
        provider: Option<String>,
        #[arg(long, default_value = "")]
        query: String,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Optional SQLite discovery cache; entries expire after one hour.
        #[arg(long)]
        cache: Option<PathBuf>,
    },
    /// List/search immediate skill directories without installing or executing them.
    Search {
        #[arg(long)]
        repository: String,
        #[arg(long, default_value = "")]
        path: String,
        #[arg(long, required_unless_present_any = ["reference", "default_branch"], conflicts_with_all = ["reference", "default_branch"])]
        commit: Option<String>,
        #[arg(long = "ref", conflicts_with = "default_branch")]
        reference: Option<String>,
        #[arg(long)]
        default_branch: bool,
        /// Case-insensitive substring in name, description and space-joined tags.
        #[arg(long, default_value = "")]
        query: String,
        /// Maximum matching entries (1–100); the entire bounded catalog is validated.
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Optional SQLite discovery cache; entries expire after one hour.
        #[arg(long)]
        cache: Option<PathBuf>,
    },
    /// Fetch a GitHub revision without installing or executing its contents.
    /// Optional API credential: KIRIN_GITHUB_TOKEN environment variable.
    Fetch {
        #[arg(long)]
        repository: String,
        #[arg(long, default_value = "")]
        path: String,
        /// Full lowercase 40-character commit SHA.
        #[arg(long, required_unless_present_any = ["reference", "default_branch"], conflicts_with_all = ["reference", "default_branch"])]
        commit: Option<String>,
        /// Resolve a branch or tag once, then fetch only the resulting commit.
        #[arg(long = "ref", conflicts_with = "default_branch")]
        reference: Option<String>,
        /// Resolve the repository default branch once before fetching.
        #[arg(long)]
        default_branch: bool,
    },
    /// Write a validated byte-preserving directory bundle as JSON to stdout.
    Pack {
        #[arg(long)]
        directory: PathBuf,
        #[arg(long)]
        provider: String,
        #[arg(long)]
        identifier: String,
    },
    /// Validate a bundle; print its full origin/content digest and instruction text.
    Inspect {
        #[arg(long)]
        bundle: PathBuf,
    },
    /// Statically scan every bundled file without installing or executing it.
    Scan {
        #[arg(long)]
        bundle: PathBuf,
    },
    /// Scan and install/update exact digest-approved bytes.
    Install {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        bundle: PathBuf,
        /// Exact digest from inspect, after reviewing the complete bundle.
        #[arg(long)]
        approve_digest: String,
        /// Current store revision from list; use 0 for a new store.
        #[arg(long)]
        expected_revision: u64,
        /// Permit a caution verdict after review; dangerous content remains blocked.
        #[arg(long)]
        force: bool,
    },
    /// Validate all active package bytes and print the installed provenance.
    List {
        #[arg(long)]
        store: PathBuf,
    },
    /// Check recorded GitHub origins without installing or executing updates.
    CheckUpdates {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        name: Option<String>,
    },
    /// Unpublish a managed package; retain immutable versions on disk.
    Remove {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        expected_revision: u64,
    },
}
#[derive(Clone, Copy)]
enum OutputFormat {
    Compact,
    Pretty,
}
impl OutputFormat {
    fn encode(self, value: &serde_json::Value) -> Result<Vec<u8>> {
        let mut bytes = match self {
            Self::Compact => serde_json::to_vec(value)?,
            Self::Pretty => serde_json::to_vec_pretty(value)?,
        };
        bytes.push(b'\n');
        Ok(bytes)
    }
}

impl SkillsCommand {
    fn output_format(&self) -> OutputFormat {
        // A new command must choose its output format explicitly. Distributable
        // byte arrays must stay compact to fit the bounded bundle reader.
        match self {
            Self::Pack { .. }
            | Self::SearchClawhub { .. }
            | Self::CatalogClawhub { .. }
            | Self::InspectClawhub { .. }
            | Self::FetchClawhub { .. }
            | Self::SearchHub { .. }
            | Self::InspectIndex { .. }
            | Self::FetchIndex { .. }
            | Self::FetchSkillsSh { .. }
            | Self::SearchBrowseSh { .. }
            | Self::InspectBrowseSh { .. }
            | Self::FetchBrowseSh { .. }
            | Self::SearchLobehub { .. }
            | Self::InspectLobehub { .. }
            | Self::FetchLobehub { .. }
            | Self::InspectUrl { .. }
            | Self::FetchUrl { .. }
            | Self::NameUrlDraft { .. }
            | Self::SearchHttp { .. }
            | Self::FetchHttp { .. }
            | Self::Fetch { .. }
            | Self::Search { .. }
            | Self::SearchTaps { .. }
            | Self::CheckUpdates { .. } => OutputFormat::Compact,
            Self::SearchSkillsSh { .. }
            | Self::Inspect { .. }
            | Self::Scan { .. }
            | Self::Install { .. }
            | Self::List { .. }
            | Self::Remove { .. } => OutputFormat::Pretty,
        }
    }

    pub(super) async fn execute(self) -> Result<()> {
        let format = self.output_format();
        let value = match self {
            Self::SearchHub {
                sources,
                query,
                limit,
                per_source_limit,
                source,
                provider,
                timeout_ms,
            } => {
                let filter = match (source, provider) {
                    (Some(id), None) => kirin_skill_hub::SearchFilter::try_new_source(id)?,
                    (None, Some(name)) => kirin_skill_hub::SearchFilter::try_new_provider(name)?,
                    (None, None) => kirin_skill_hub::SearchFilter::all(),
                    _ => return Err(kirin_core::Error::Invalid("skill hub filters".into())),
                };
                let request = kirin_skill_hub::SearchRequest::try_new(
                    query,
                    limit,
                    per_source_limit,
                    filter,
                )?;
                let search = hub::search(sources, request, timeout_ms);
                let report = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = search => result?,
                };
                serde_json::to_value(report)?
            }
            Self::InspectIndex {
                sources,
                identifier,
                timeout_ms,
            } => index_command(sources, identifier, timeout_ms, hub::IndexAction::Inspect).await?,
            Self::FetchIndex {
                sources,
                identifier,
                timeout_ms,
            } => index_command(sources, identifier, timeout_ms, hub::IndexAction::Fetch).await?,
            Self::SearchClawhub {
                query,
                limit,
                catalog_cache,
            } => {
                let source = clawhub_discovery_source(catalog_cache).await?;
                let entries = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.search(&query, limit, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entries)?
            }
            Self::CatalogClawhub {
                max_items,
                catalog_cache,
                enrich_owners,
                owner_workers,
                owner_budget_ms,
            } => {
                let options = enrich_owners
                    .then(|| {
                        ClawHubOwnerOptions::try_new(
                            owner_workers.unwrap_or(30),
                            std::time::Duration::from_millis(owner_budget_ms.unwrap_or(10_000)),
                        )
                    })
                    .transpose()?;
                let source = clawhub_discovery_source(catalog_cache).await?;
                let operation = async {
                    let catalog = source.catalog(max_items, CancellationToken::new()).await?;
                    if let Some(options) = options {
                        let source = ClawHubSource::try_new(std::time::Duration::from_secs(120))?;
                        let report = source
                            .enrich_owners(&catalog, &options, CancellationToken::new())
                            .await?;
                        Ok::<_, kirin_core::Error>(serde_json::to_value(report)?)
                    } else {
                        Ok(serde_json::to_value(catalog)?)
                    }
                };
                tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = operation => result?,
                }
            }
            Self::InspectClawhub { identifier } => {
                let address = ClawHubSkill::try_new(identifier)?;
                let source = ClawHubSource::try_new(std::time::Duration::from_secs(30))?;
                let entry = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.inspect(&address, CancellationToken::new()) => result?,
                }.ok_or_else(|| kirin_core::Error::Invalid("ClawHub skill unavailable".into()))?;
                serde_json::to_value(entry)?
            }
            Self::FetchClawhub { identifier } => {
                let address = ClawHubSkill::try_new(identifier)?;
                let source = ClawHubSource::try_new(std::time::Duration::from_secs(30))?;
                let package = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.fetch(&address, CancellationToken::new()) => result?,
                }.ok_or_else(|| kirin_core::Error::Invalid("ClawHub skill unavailable".into()))?;
                serde_json::to_value(package)?
            }
            Self::SearchSkillsSh { query, limit } => {
                let source = SkillsShSource::try_new(std::time::Duration::from_secs(30))?;
                let entries = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.search(&query, limit, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entries)?
            }
            Self::FetchSkillsSh { identifier } => {
                let address = SkillsShSkill::try_new(identifier)?;
                let source = SkillsShSource::try_new(std::time::Duration::from_secs(30))?;
                let github = github_source()?;
                let package = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.fetch(&address, &github, CancellationToken::new()) => result?,
                }.ok_or_else(|| kirin_core::Error::Invalid("skills.sh skill unavailable".into()))?;
                serde_json::to_value(package)?
            }
            Self::SearchBrowseSh { query, limit } => {
                let source = BrowseShSource::try_new(std::time::Duration::from_secs(30))?;
                let entries = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.search(&query, limit, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entries)?
            }
            Self::InspectBrowseSh { identifier } => {
                let address = BrowseShSkill::try_new(identifier)?;
                let source = BrowseShSource::try_new(std::time::Duration::from_secs(30))?;
                let entry = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.inspect(&address, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entry)?
            }
            Self::FetchBrowseSh { identifier } => {
                let address = BrowseShSkill::try_new(identifier)?;
                let source = BrowseShSource::try_new(std::time::Duration::from_secs(30))?;
                let package = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.fetch(&address, CancellationToken::new()) => result?,
                };
                serde_json::to_value(package)?
            }
            Self::SearchLobehub { query, limit } => {
                let source = LobeHubSource::try_new(std::time::Duration::from_secs(30))?;
                let entries = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.search(&query, limit, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entries)?
            }
            Self::InspectLobehub { identifier } => {
                let address = LobeHubSkill::try_new(identifier)?;
                let source = LobeHubSource::try_new(std::time::Duration::from_secs(30))?;
                let entry = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.inspect(&address, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entry)?
            }
            Self::FetchLobehub { identifier } => {
                let address = LobeHubSkill::try_new(identifier)?;
                let source = LobeHubSource::try_new(std::time::Duration::from_secs(30))?;
                let package = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.fetch(&address, CancellationToken::new()) => result?,
                };
                serde_json::to_value(package)?
            }
            Self::InspectUrl { url } => {
                let address = UrlSkill::try_new(url)?;
                let source = UrlSource::try_new(std::time::Duration::from_secs(30))?;
                let entry = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.inspect(&address, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entry)?
            }
            Self::FetchUrl { url, draft: true } => {
                let address = UrlSkill::try_new(url)?;
                let source = UrlSource::try_new(std::time::Duration::from_secs(30))?;
                let draft = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.fetch_draft(&address, CancellationToken::new()) => result?,
                };
                for path in draft.missing() {
                    eprintln!("Referenced support file unavailable (404/410): {path}");
                }
                serde_json::to_value(draft)?
            }
            Self::NameUrlDraft {
                draft,
                name,
                description,
            } => {
                let draft = UrlDraft::read_json(draft)?;
                let fetched = draft.finalize(name.as_deref(), description.as_deref())?;
                for path in fetched.missing() {
                    eprintln!("Referenced support file unavailable (404/410): {path}");
                }
                serde_json::to_value(fetched.into_package())?
            }
            Self::FetchUrl { url, draft: false } => {
                let address = UrlSkill::try_new(url)?;
                let source = UrlSource::try_new(std::time::Duration::from_secs(30))?;
                let fetched = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.fetch(&address, CancellationToken::new()) => result?,
                };
                for path in fetched.missing() {
                    eprintln!("Referenced support file unavailable (404/410): {path}");
                }
                serde_json::to_value(fetched.into_package())?
            }
            Self::SearchHttp { url, limit } => {
                let index = WellKnownIndex::try_new(url)?;
                let source = WellKnownSource::try_new(std::time::Duration::from_secs(30))?;
                let entries = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.catalog(&index, limit, CancellationToken::new()) => result?,
                };
                serde_json::to_value(entries)?
            }
            Self::FetchHttp { url, name } => {
                let address = WellKnownSkill::try_new(WellKnownIndex::try_new(url)?, name)?;
                let source = WellKnownSource::try_new(std::time::Duration::from_secs(30))?;
                let package = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.fetch(&address, CancellationToken::new()) => result?,
                };
                serde_json::to_value(package)?
            }
            Self::SearchTaps {
                taps,
                default_taps,
                provider,
                query,
                limit,
                cache,
            } => {
                let query = SkillQuery::try_new(query, limit)?;
                let taps: Vec<GitHubTap> = if let Some(path) = taps {
                    let mut bytes = Vec::new();
                    tokio::fs::File::open(path)
                        .await?
                        .take(128_001)
                        .read_to_end(&mut bytes)
                        .await?;
                    if bytes.len() > 128_000 {
                        return Err(kirin_core::Error::Invalid(
                            "GitHub tap configuration size".into(),
                        ));
                    }
                    serde_json::from_slice(&bytes)?
                } else {
                    Vec::new()
                };
                let request = if default_taps {
                    GitHubSearch::try_with_defaults(taps, query, provider)?
                } else {
                    GitHubSearch::try_new(taps, query, provider)?
                };
                let source = github_search_source(cache)?;
                let report = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.search_taps(&request, CancellationToken::new()) => result?,
                };
                serde_json::to_value(report)?
            }
            Self::Search {
                repository,
                path,
                commit,
                reference,
                default_branch: _,
                query,
                limit,
                cache,
            } => {
                let query = SkillQuery::try_new(query, limit)?;
                let address = commit
                    .map(|commit| GitHubSkill::try_new(&repository, &path, commit))
                    .transpose()?;
                let request = if address.is_none() {
                    Some(GitHubSkillRef::try_new(repository, path, reference)?)
                } else {
                    None
                };
                let source = github_search_source(cache)?;
                let read = async {
                    if let Some(address) = address {
                        source.catalog(&address, CancellationToken::new()).await
                    } else {
                        source
                            .catalog_ref(
                                request.as_ref().ok_or(kirin_core::Error::Integrity)?,
                                CancellationToken::new(),
                            )
                            .await
                    }
                };
                let catalog = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = read => result?,
                };
                json!({"address":catalog.address(), "entries":catalog.search(&query)})
            }
            Self::Fetch {
                repository,
                path,
                commit,
                reference,
                default_branch: _,
            } => {
                let address = commit
                    .map(|commit| GitHubSkill::try_new(&repository, &path, commit))
                    .transpose()?;
                let request = if address.is_none() {
                    Some(GitHubSkillRef::try_new(repository, path, reference)?)
                } else {
                    None
                };
                let source = github_source()?;
                let fetch = async {
                    if let Some(address) = address {
                        source.fetch(&address, CancellationToken::new()).await
                    } else {
                        source
                            .fetch_ref(
                                request.as_ref().ok_or(kirin_core::Error::Integrity)?,
                                CancellationToken::new(),
                            )
                            .await
                    }
                };
                let package = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = fetch => result?,
                };
                serde_json::to_value(package)?
            }
            Self::Pack {
                directory,
                provider,
                identifier,
            } => serde_json::to_value(SkillPackage::read_directory(
                PackageSource::try_new(provider, identifier)?,
                directory,
            )?)?,
            Self::Inspect { bundle } => {
                let package = SkillPackage::read_json(bundle)?;
                let files: BTreeMap<_, _> = package
                    .files()
                    .iter()
                    .map(|(path, bytes)| {
                        (path, json!({"bytes":bytes.len(), "sha256":digest(bytes)}))
                    })
                    .collect();
                json!({"name":package.name(), "source":package.source(), "revision":package.revision(), "digest":package.digest(),
                    "skill": std::str::from_utf8(&package.files()["SKILL.md"]).map_err(|_|kirin_core::Error::Integrity)?, "files":files})
            }
            Self::Scan { bundle } => {
                let package = SkillPackage::read_json(bundle)?;
                serde_json::to_value(SkillGuard::try_new(TrustLevel::Community)?.scan(&package)?)?
            }
            Self::Install {
                store,
                bundle,
                approve_digest,
                expected_revision,
                force,
            } => {
                // Invalid approval must not initialize or mutate storage.
                let package = SkillGuard::try_new(TrustLevel::Community)?.review(
                    SkillPackage::read_json(bundle)?,
                    &approve_digest,
                    force,
                )?;
                let revision = SkillStore::try_new(store)?.install(&package, expected_revision)?;
                json!({"revision":revision})
            }
            Self::List { store } => serde_json::to_value(SkillStore::try_open(store)?.snapshot()?)?,
            Self::CheckUpdates { store, name } => {
                let store = SkillStore::try_open(store)?;
                let source = github_source()?;
                let report = tokio::select! {
                    biased;
                    signal = tokio::signal::ctrl_c() => { signal?; return Err(kirin_core::Error::Cancelled); },
                    result = source.check_updates(&store, name.as_deref(), CancellationToken::new()) => result?,
                };
                serde_json::to_value(report)?
            }
            Self::Remove {
                store,
                name,
                expected_revision,
            } => {
                let revision = SkillStore::try_open(store)?.uninstall(&name, expected_revision)?;
                json!({"revision":revision})
            }
        };
        let bytes = format.encode(&value)?;
        let mut stdout = tokio::io::stdout();
        stdout.write_all(&bytes).await?;
        stdout.flush().await?;
        Ok(())
    }
}

async fn index_command(
    path: PathBuf,
    identifier: String,
    timeout_ms: u64,
    action: hub::IndexAction,
) -> Result<serde_json::Value> {
    let identifier = kirin_skill_index::IndexIdentifier::try_new(identifier)?;
    tokio::select! {
        biased;
        signal = tokio::signal::ctrl_c() => { signal?; Err(kirin_core::Error::Cancelled) },
        result = hub::index(path, identifier, timeout_ms, action) => result,
    }
}

fn github_source() -> Result<GitHubSource> {
    let token = match std::env::var("KIRIN_GITHUB_TOKEN") {
        Ok(token) => Some(token),
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => return Err(kirin_core::Error::Invalid("GitHub token encoding".into())),
    };
    GitHubSource::try_new(token.as_deref())
}

async fn clawhub_discovery_source(cache: Option<PathBuf>) -> Result<ClawHubSource> {
    let source = ClawHubSource::try_new(std::time::Duration::from_secs(30))?;
    clawhub_with_catalog_cache(source, cache).await
}

async fn clawhub_with_catalog_cache(
    source: ClawHubSource,
    cache: Option<PathBuf>,
) -> Result<ClawHubSource> {
    if let Some(path) = cache {
        let cache = tokio::task::spawn_blocking(move || {
            kirin_skill_cache::SqliteClawHubCache::try_new(path)
        })
        .await
        .map_err(|_| kirin_core::Error::Adapter("ClawHub cache setup".into()))??;
        source.try_with_catalog_cache(std::sync::Arc::new(cache))
    } else {
        Ok(source)
    }
}

fn github_search_source(cache: Option<PathBuf>) -> Result<GitHubSource> {
    let source = github_source()?;
    if let Some(path) = cache {
        let cache = kirin_skill_cache::SqliteCatalogCache::try_new(
            path,
            std::time::Duration::from_secs(3600),
        )?;
        source.try_with_catalog_cache(std::sync::Arc::new(cache))
    } else {
        Ok(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct FetchArgs {
        #[command(subcommand)]
        command: SkillsCommand,
    }

    #[test]
    fn skills_sh_fetch_encoding_round_trips_a_boundary_binary_bundle() {
        let skill = b"---\nname: research\ndescription: Research\n---\nInstructions";
        let asset = vec![255; 1_000_000];
        let package = SkillPackage::try_new_at_revision(
            PackageSource::try_new("github", "owner/repo/skills/research").unwrap(),
            BTreeMap::from([
                ("SKILL.md".into(), skill.to_vec()),
                ("asset.bin".into(), asset.clone()),
            ]),
            "a".repeat(40),
        )
        .unwrap();
        let command = SkillsCommand::FetchSkillsSh {
            identifier: "skills-sh/owner/repo/research".into(),
        };
        let bytes = command
            .output_format()
            .encode(&serde_json::to_value(&package).unwrap())
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("package.json");
        std::fs::write(&bundle, bytes).unwrap();
        let restored = SkillPackage::read_json(bundle)
            .expect("skills.sh fetch output must fit the bounded bundle reader");
        assert_eq!(restored.digest(), package.digest());
        assert_eq!(restored.files()["asset.bin"], asset);
        assert_eq!(restored.revision(), package.revision());
    }

    #[test]
    fn hub_search_requires_sources_and_exclusive_filters() {
        assert!(FetchArgs::try_parse_from(["skills", "search-hub"]).is_err());
        assert!(
            FetchArgs::try_parse_from([
                "skills",
                "search-hub",
                "--sources",
                "hub.json",
                "--source",
                "github",
                "--provider",
                "OpenAI"
            ])
            .is_err()
        );
        let SkillsCommand::SearchHub {
            limit,
            per_source_limit,
            timeout_ms,
            ..
        } = FetchArgs::try_parse_from(["skills", "search-hub", "--sources", "hub.json"])
            .unwrap()
            .command
        else {
            panic!("wrong command")
        };
        assert_eq!((limit, per_source_limit, timeout_ms), (10, 50, 30_000));
    }

    #[test]
    fn tap_search_requires_configured_or_bundled_taps_and_allows_both() {
        assert!(FetchArgs::try_parse_from(["skills", "search-taps"]).is_err());
        for (selectors, expected_defaults, expected_file) in [
            (vec!["--taps", "taps.json"], false, true),
            (vec!["--default-taps"], true, false),
            (vec!["--default-taps", "--taps", "taps.json"], true, true),
        ] {
            let mut args = vec!["skills", "search-taps"];
            args.extend(selectors);
            let SkillsCommand::SearchTaps {
                taps, default_taps, ..
            } = FetchArgs::try_parse_from(args).unwrap().command
            else {
                panic!("wrong command");
            };
            assert_eq!(default_taps, expected_defaults);
            assert_eq!(taps.is_some(), expected_file);
        }
    }

    #[test]
    fn search_requires_exactly_one_revision_selector() {
        for selectors in [
            vec!["--commit", "0000000000000000000000000000000000000000"],
            vec!["--ref", "heads/feature/research"],
            vec!["--default-branch"],
        ] {
            let mut args = vec!["skills", "search", "--repository", "owner/repo"];
            args.extend(selectors);
            let SkillsCommand::Search { query, limit, .. } =
                FetchArgs::try_parse_from(args).unwrap().command
            else {
                panic!("wrong command")
            };
            assert!(query.is_empty());
            assert_eq!(limit, 10);
        }
        for selectors in [
            vec![],
            vec!["--ref", "main", "--default-branch"],
            vec![
                "--commit",
                "0000000000000000000000000000000000000000",
                "--ref",
                "main",
            ],
            vec![
                "--commit",
                "0000000000000000000000000000000000000000",
                "--default-branch",
            ],
        ] {
            let mut args = vec!["skills", "search", "--repository", "owner/repo"];
            args.extend(selectors);
            assert!(FetchArgs::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn fetch_accepts_each_explicit_revision_selector() {
        for selectors in [
            vec!["--commit", "0000000000000000000000000000000000000000"],
            vec!["--ref", "heads/feature/research"],
            vec!["--default-branch"],
        ] {
            let mut args = vec!["skills", "fetch", "--repository", "owner/repo"];
            args.extend(selectors);
            let SkillsCommand::Fetch {
                repository,
                path,
                commit,
                reference,
                default_branch,
            } = FetchArgs::try_parse_from(args).unwrap().command
            else {
                panic!("wrong command")
            };
            assert_eq!(repository, "owner/repo");
            assert!(path.is_empty());
            assert_eq!(
                usize::from(commit.is_some())
                    + usize::from(reference.is_some())
                    + usize::from(default_branch),
                1
            );
        }
    }
}
