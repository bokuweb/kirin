//! Registry composition, with no model/runtime/installation dependencies.
use super::*;
use async_trait::async_trait;
use kirin_core::Error;
use kirin_skill_hub::{
    DiscoveryTrust, SearchReport, SearchRequest, SearchSource, SkillHub, SkillMeta,
    SourceDescriptor,
};
use kirin_skill_index::{IndexLoadObservation, IndexLoader, IndexSource};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    hermes_index: Option<IndexConfig>,
    #[serde(default)]
    github: Option<GitHubConfig>,
    #[serde(default)]
    well_known: Option<WellKnownIndex>,
    #[serde(default)]
    lobehub: bool,
    #[serde(default)]
    browse_sh: bool,
    #[serde(default)]
    skills_sh: bool,
    #[serde(default)]
    clawhub: bool,
    #[serde(default)]
    clawhub_catalog_cache: Option<ClawHubCachePath>,
}

#[derive(Deserialize)]
#[serde(try_from = "PathBuf")]
struct ClawHubCachePath(PathBuf);
impl TryFrom<PathBuf> for ClawHubCachePath {
    type Error = Error;
    fn try_from(path: PathBuf) -> Result<Self> {
        Self::try_new(path)
    }
}
impl ClawHubCachePath {
    fn try_new(path: PathBuf) -> Result<Self> {
        if path.file_name().is_none()
            || path.as_os_str().len() > 4096
            || path.to_string_lossy().chars().any(char::is_control)
        {
            return Err(Error::Invalid("ClawHub cache path".into()));
        }
        Ok(Self(path))
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitHubConfig {
    #[serde(default)]
    default_taps: bool,
    #[serde(default)]
    taps: Vec<GitHubTap>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IndexConfig {
    #[serde(default)]
    cache_path: Option<PathBuf>,
    #[serde(default = "default_index_ttl")]
    ttl_seconds: u64,
}
fn default_index_ttl() -> u64 {
    21_600
}
impl IndexConfig {
    fn validate(&self) -> Result<()> {
        if !(1..=86_400).contains(&self.ttl_seconds)
            || self.cache_path.as_ref().is_some_and(|p| {
                p.file_name().is_none()
                    || p.as_os_str().len() > 4096
                    || p.to_string_lossy().chars().any(char::is_control)
            })
        {
            return Err(Error::Invalid("central index settings".into()));
        }
        Ok(())
    }
    async fn load(
        self,
        deadline: Duration,
        cancel: CancellationToken,
    ) -> Result<kirin_skill_index::LoadedIndex> {
        let cache = if let Some(path) = self.cache_path {
            Some(Arc::new(
                tokio::task::spawn_blocking(move || {
                    kirin_skill_cache::SqliteIndexCache::try_new(path)
                })
                .await
                .map_err(|_| Error::Adapter("central index cache setup".into()))??,
            ) as Arc<dyn kirin_skill_index::IndexCache>)
        } else {
            None
        };
        let loader = IndexLoader::try_new(
            Arc::new(kirin_skill_http::HermesIndexHttp::try_new(deadline)?),
            cache,
            Duration::from_secs(self.ttl_seconds),
        )?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Invalid("central index clock".into()))?
            .as_secs();
        loader.load_at(now, cancel).await
    }
}
struct Prepared {
    sources: Vec<Arc<dyn SearchSource>>,
    index: Option<IndexConfig>,
    clawhub: Option<(ClawHubSource, Option<ClawHubCachePath>)>,
}
#[derive(serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum IndexObservation {
    Loaded {
        #[serde(flatten)]
        observation: IndexLoadObservation,
    },
    Unavailable,
    Skipped,
}
#[derive(serde::Serialize)]
pub(super) struct HubReport {
    #[serde(flatten)]
    search: SearchReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    central_index: Option<IndexObservation>,
}
impl Prepared {
    async fn into_hub(
        mut self,
        timeout: Duration,
        request: &SearchRequest,
        cancel: CancellationToken,
    ) -> Result<(SkillHub, Option<IndexObservation>)> {
        let started = tokio::time::Instant::now();
        let mut observation = None;
        if let Some((source, cache)) = self.clawhub {
            let selected =
                request.source().is_none_or(|s| s == "clawhub") && request.provider().is_none();
            let source = if selected {
                clawhub_with_catalog_cache(source, cache.map(|p| p.0)).await?
            } else {
                source
            };
            self.sources.push(Arc::new(Registry::try_new(
                "clawhub",
                Kind::ClawHub(source),
            )?));
        }
        if let Some(index) = self.index {
            if request.source().is_some_and(|s| s != "hermes-index") {
                observation = Some(IndexObservation::Skipped);
            } else {
                // Leave time for direct registries when the index cannot be loaded.
                let preparation_budget = timeout / 2;
                let network_deadline = Duration::from_secs(15).min(preparation_budget);
                match tokio::time::timeout(
                    preparation_budget,
                    index.load(network_deadline, cancel.child_token()),
                )
                .await
                {
                    Ok(Ok(loaded)) => {
                        self.sources
                            .push(Arc::new(IndexSource::try_new(loaded.catalog().clone())?));
                        observation = Some(IndexObservation::Loaded {
                            observation: loaded.observation().clone(),
                        });
                    }
                    Ok(Err(Error::Cancelled)) => return Err(Error::Cancelled),
                    _ => {
                        self.sources.push(Arc::new(Registry::try_new(
                            "hermes-index",
                            Kind::UnavailableIndex,
                        )?));
                        observation = Some(IndexObservation::Unavailable);
                    }
                }
            }
        }
        if self.sources.is_empty() {
            self.sources.push(Arc::new(Registry::try_new(
                "hermes-index",
                Kind::UnavailableIndex,
            )?));
        }
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| Error::Adapter("skill hub deadline".into()))?;
        Ok((SkillHub::try_new(self.sources, remaining)?, observation))
    }
}

struct Registry {
    descriptor: SourceDescriptor,
    kind: Kind,
}
enum Kind {
    UnavailableIndex,
    GitHub {
        config: GitHubConfig,
        source: GitHubSource,
    },
    WellKnown {
        index: WellKnownIndex,
        source: WellKnownSource,
    },
    LobeHub(LobeHubSource),
    BrowseSh(BrowseShSource),
    SkillsSh(SkillsShSource),
    ClawHub(ClawHubSource),
}
impl Registry {
    fn try_new(id: &str, kind: Kind) -> Result<Self> {
        Ok(Self {
            descriptor: SourceDescriptor::try_new(id, false)?,
            kind,
        })
    }
}
impl Config {
    fn validate_clawhub(&self) -> Result<()> {
        if self.clawhub_catalog_cache.is_some() && !self.clawhub {
            return Err(Error::Invalid(
                "ClawHub cache requires enabled source".into(),
            ));
        }
        Ok(())
    }
    fn prepare(self, timeout: Duration) -> Result<Prepared> {
        if timeout.is_zero() || timeout > Duration::from_secs(300) {
            return Err(Error::Invalid("skill hub deadline".into()));
        }
        if let Some(index) = &self.hermes_index {
            index.validate()?;
        }
        self.validate_clawhub()?;
        let adapter_timeout = timeout.min(Duration::from_secs(120));
        let mut sources: Vec<Arc<dyn SearchSource>> = vec![];
        if let Some(config) = self.github {
            // Check the combined tap bound before credentials or network access.
            config.request(&SearchRequest::try_new(
                String::new(),
                10,
                50,
                kirin_skill_hub::SearchFilter::all(),
            )?)?;
            sources.push(Arc::new(Registry::try_new(
                "github",
                Kind::GitHub {
                    config,
                    source: github_source()?,
                },
            )?));
        }
        if let Some(index) = self.well_known {
            sources.push(Arc::new(Registry::try_new(
                "well-known",
                Kind::WellKnown {
                    index,
                    source: WellKnownSource::try_new(adapter_timeout)?,
                },
            )?));
        }
        if self.lobehub {
            sources.push(Arc::new(Registry::try_new(
                "lobehub",
                Kind::LobeHub(LobeHubSource::try_new(adapter_timeout)?),
            )?));
        }
        if self.browse_sh {
            sources.push(Arc::new(Registry::try_new(
                "browse-sh",
                Kind::BrowseSh(BrowseShSource::try_new(adapter_timeout)?),
            )?));
        }
        if self.skills_sh {
            sources.push(Arc::new(Registry::try_new(
                "skills-sh",
                Kind::SkillsSh(SkillsShSource::try_new(adapter_timeout)?),
            )?));
        }
        let clawhub = if self.clawhub {
            Some((
                ClawHubSource::try_new(adapter_timeout)?,
                self.clawhub_catalog_cache,
            ))
        } else {
            None
        };
        if sources.is_empty() && self.hermes_index.is_none() && clawhub.is_none() {
            return Err(Error::Invalid("skill hub sources".into()));
        }
        Ok(Prepared {
            sources,
            index: self.hermes_index,
            clawhub,
        })
    }
}
impl GitHubConfig {
    fn request(&self, request: &SearchRequest) -> Result<GitHubSearch> {
        let query = SkillQuery::try_new(request.query(), request.per_source_limit())?;
        let provider = request.provider().map(str::to_owned);
        if self.default_taps {
            GitHubSearch::try_with_defaults(self.taps.clone(), query, provider)
        } else {
            GitHubSearch::try_new(self.taps.clone(), query, provider)
        }
    }
}
fn metadata(
    name: &str,
    description: &str,
    source: &str,
    identifier: String,
    provider: Option<&str>,
) -> Result<SkillMeta> {
    SkillMeta::try_new(
        name.into(),
        description.into(),
        source.into(),
        identifier,
        DiscoveryTrust::Community,
        provider.map(str::to_owned),
    )
}
#[async_trait]
impl SearchSource for Registry {
    fn descriptor(&self) -> &SourceDescriptor {
        &self.descriptor
    }
    async fn search(
        &self,
        request: &SearchRequest,
        cancel: CancellationToken,
    ) -> Result<Vec<SkillMeta>> {
        // These public HTTP catalogs advertise no checked provider label.
        if request.provider().is_some()
            && !matches!(self.kind, Kind::GitHub { .. } | Kind::UnavailableIndex)
        {
            return Ok(vec![]);
        }
        let limit = request.per_source_limit();
        match &self.kind {
            Kind::UnavailableIndex => Err(Error::Adapter("central skill index unavailable".into())),
            Kind::GitHub { config, source } => {
                let report = source
                    .search_taps(&config.request(request)?, cancel)
                    .await?;
                if report
                    .observations()
                    .iter()
                    .any(|o| matches!(o.outcome(), kirin_skill_github::TapOutcome::Failed))
                {
                    return Err(Error::Adapter("skill hub GitHub tap failed".into()));
                }
                report
                    .entries()
                    .iter()
                    .take(limit)
                    .map(|e| {
                        metadata(
                            e.name(),
                            e.description(),
                            "github",
                            e.address().source()?.identifier().into(),
                            e.provider(),
                        )
                    })
                    .collect()
            }
            Kind::WellKnown { index, source } => source
                .search(index, request.query(), limit, cancel)
                .await?
                .iter()
                .map(|e| {
                    metadata(
                        e.address().name(),
                        e.description(),
                        "well-known",
                        e.address().source()?.identifier().into(),
                        None,
                    )
                })
                .collect(),
            Kind::LobeHub(source) => source
                .search(request.query(), limit, cancel)
                .await?
                .iter()
                .map(|e| {
                    metadata(
                        if e.title().trim().is_empty() {
                            e.address().name()
                        } else {
                            e.title()
                        },
                        e.description(),
                        "lobehub",
                        e.address().identifier(),
                        None,
                    )
                })
                .collect(),
            Kind::ClawHub(source) => source
                .search(request.query(), limit, cancel)
                .await?
                .iter()
                .map(|e| {
                    metadata(
                        e.name(),
                        e.description(),
                        "clawhub",
                        e.address().identifier(),
                        None,
                    )
                })
                .collect(),
            Kind::SkillsSh(source) => source
                .search(request.query(), limit, cancel)
                .await?
                .iter()
                .map(|e| {
                    metadata(
                        e.name(),
                        e.description(),
                        "skills-sh",
                        e.address().identifier(),
                        None,
                    )
                })
                .collect(),
            Kind::BrowseSh(source) => source
                .search(request.query(), limit, cancel)
                .await?
                .iter()
                .map(|e| {
                    metadata(
                        e.name(),
                        e.description(),
                        "browse-sh",
                        e.address().identifier(),
                        None,
                    )
                })
                .collect(),
        }
    }
}
pub(super) async fn search(
    path: PathBuf,
    request: SearchRequest,
    timeout_ms: u64,
) -> Result<HubReport> {
    if !(1..=300_000).contains(&timeout_ms) {
        return Err(Error::Invalid("skill hub deadline".into()));
    }
    let timeout = Duration::from_millis(timeout_ms);
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    tokio::time::timeout(timeout, async {
        let mut bytes = vec![];
        tokio::fs::File::open(path)
            .await?
            .take(128_001)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > 128_000 {
            return Err(Error::Invalid("skill hub configuration size".into()));
        }
        let prepared = serde_json::from_slice::<Config>(&bytes)?.prepare(timeout)?;
        let (hub, central_index) = prepared
            .into_hub(timeout, &request, cancel.child_token())
            .await?;
        let search = hub.search(&request, cancel.child_token()).await?;
        Ok(HubReport {
            search,
            central_index,
        })
    })
    .await
    .map_err(|_| Error::Adapter("skill hub deadline".into()))?
}

pub(super) enum IndexAction {
    Inspect,
    Fetch,
}

pub(super) async fn index(
    path: PathBuf,
    identifier: kirin_skill_index::IndexIdentifier,
    timeout_ms: u64,
    action: IndexAction,
) -> Result<serde_json::Value> {
    if !(1..=300_000).contains(&timeout_ms) {
        return Err(Error::Invalid("central index deadline".into()));
    }
    let timeout = Duration::from_millis(timeout_ms);
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    tokio::time::timeout(timeout, async {
        let mut bytes = vec![];
        tokio::fs::File::open(path).await?.take(128_001).read_to_end(&mut bytes).await?;
        if bytes.len() > 128_000 {
            return Err(Error::Invalid("skill hub configuration size".into()));
        }
        let config: Config = serde_json::from_slice(&bytes)?;
        config.validate_clawhub()?;
        if let Some(github) = &config.github {
            github.request(&SearchRequest::try_new(String::new(),10,50,kirin_skill_hub::SearchFilter::all())?)?;
        }
        let index = config.hermes_index.ok_or_else(|| Error::Invalid("central index configuration".into()))?;
        index.validate()?;
        let loaded = index.load(timeout.min(Duration::from_secs(15)),cancel.child_token()).await?;
        match action {
            IndexAction::Inspect => Ok(json!({
                "central_index": IndexObservation::Loaded { observation: loaded.observation().clone() },
                "entry": loaded.catalog().lookup(&identifier),
            })),
            IndexAction::Fetch => {
                if loaded.catalog().lookup(&identifier).and_then(|e| e.location()).is_none() {
                    return Err(Error::Invalid("central index acquisition target".into()));
                }
                let acquirer = kirin_skill_index::IndexAcquirer::try_new(Arc::new(github_source()?),timeout)?;
                let acquired = acquirer.fetch(loaded.catalog(),&identifier,cancel.child_token()).await?
                    .ok_or_else(|| Error::Invalid("central index skill unavailable".into()))?;
                serde_json::to_value(acquired.into_package()).map_err(Error::from)
            }
        }
    }).await.map_err(|_| Error::Adapter("central index deadline".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clawhub_cache_settings_are_checked_before_io() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("not-created/catalog.sqlite");
        for value in [
            json!({"lobehub":true,"clawhub_catalog_cache":path}),
            json!({"clawhub":false,"clawhub_catalog_cache":path}),
            json!({"clawhub":true,"clawhub_catalog_cache":"/"}),
            json!({"clawhub":true,"clawhub_catalog_cache":""}),
            json!({"clawhub":true,"clawhub_catalog_cache":"a\nb"}),
            json!({"clawhub":true,"clawhub_catalog_cache":"a".repeat(4097)}),
        ] {
            assert!(
                serde_json::from_value::<Config>(value)
                    .map_err(Error::from)
                    .and_then(|c| c.prepare(Duration::from_secs(1)))
                    .is_err()
            );
        }
        serde_json::from_value::<Config>(json!({"clawhub":true,"clawhub_catalog_cache":path}))
            .unwrap()
            .prepare(Duration::from_secs(1))
            .unwrap();
        assert!(!path.parent().unwrap().exists());
    }

    #[tokio::test]
    async fn hub_reuses_the_shared_clawhub_catalog() {
        use kirin_skill_http::{
            CachedClawHubCatalog, ClawHubCatalog, ClawHubCatalogCache, ClawHubCatalogStop,
            ClawHubEntry, ClawHubSkill,
        };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("catalog.sqlite");
        let source = ClawHubSource::try_new(Duration::from_secs(1)).unwrap();
        let cache = kirin_skill_cache::SqliteClawHubCache::try_new(&path).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        cache
            .store(
                &source.catalog_cache_key().unwrap(),
                &CachedClawHubCatalog::try_new(
                    now,
                    ClawHubCatalog::try_new(
                        vec![
                            ClawHubEntry::try_new(
                                ClawHubSkill::try_new("saved").unwrap(),
                                "Saved".into(),
                                String::new(),
                                vec![],
                            )
                            .unwrap(),
                        ],
                        ClawHubCatalogStop::Exhausted,
                    )
                    .unwrap(),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        drop(cache);
        let config = root.path().join("sources.json");
        tokio::fs::write(
            &config,
            serde_json::to_vec(&json!({"clawhub":true,"clawhub_catalog_cache":path})).unwrap(),
        )
        .await
        .unwrap();
        let request =
            SearchRequest::try_new(String::new(), 10, 10, kirin_skill_hub::SearchFilter::all())
                .unwrap();
        let report = search(config, request, 5000).await.unwrap();
        assert_eq!(report.search.entries().len(), 1);
        assert_eq!(report.search.entries()[0].name(), "Saved");
    }

    #[tokio::test]
    async fn filtered_clawhub_does_not_open_its_cache() {
        let root = tempfile::tempdir().unwrap();
        for filter in [
            kirin_skill_hub::SearchFilter::try_new_source("lobehub").unwrap(),
            kirin_skill_hub::SearchFilter::try_new_provider("openai").unwrap(),
        ] {
            let prepared = serde_json::from_value::<Config>(
                json!({"clawhub":true,"lobehub":true,"clawhub_catalog_cache":root.path()}),
            )
            .unwrap()
            .prepare(Duration::from_secs(1))
            .unwrap();
            let request = SearchRequest::try_new(String::new(), 10, 10, filter).unwrap();
            prepared
                .into_hub(Duration::from_secs(1), &request, CancellationToken::new())
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn selected_clawhub_reports_cache_setup_failure() {
        let root = tempfile::tempdir().unwrap();
        let prepared = serde_json::from_value::<Config>(
            json!({"clawhub":true,"clawhub_catalog_cache":root.path()}),
        )
        .unwrap()
        .prepare(Duration::from_secs(1))
        .unwrap();
        let request =
            SearchRequest::try_new(String::new(), 10, 10, kirin_skill_hub::SearchFilter::all())
                .unwrap();
        assert!(
            prepared
                .into_hub(Duration::from_secs(1), &request, CancellationToken::new())
                .await
                .is_err()
        );
    }

    #[test]
    fn configuration_checks_all_selectors_before_searching() {
        for value in [
            json!({}),
            json!({"github":{}}),
            json!({"well_known":"http://127.0.0.1"}),
            json!({"browse_sh":true,"unknown":true}),
            json!({"github":{"default_taps":true,"taps":vec![json!({});33]}}),
        ] {
            let result = serde_json::from_value::<Config>(value)
                .map_err(Error::from)
                .and_then(|c| c.prepare(Duration::from_secs(30)));
            assert!(result.is_err());
        }
        for value in [
            json!({"browse_sh":true}),
            json!({"skills_sh":true}),
            json!({"clawhub":true}),
            json!({"lobehub":true,"browse_sh":true}),
            json!({"well_known":"https://example.org"}),
        ] {
            serde_json::from_value::<Config>(value)
                .unwrap()
                .prepare(Duration::from_secs(30))
                .unwrap();
        }
    }
    #[tokio::test]
    async fn provider_filter_avoids_unlabelled_registry_network_calls() {
        let prepared = serde_json::from_value::<Config>(
            json!({"lobehub":true,"browse_sh":true,"skills_sh":true,"clawhub":true,"well_known":"https://invalid.example.org"}),
        )
        .unwrap()
        .prepare(Duration::from_secs(1))
        .unwrap();
        let request = SearchRequest::try_new(
            String::new(),
            10,
            50,
            kirin_skill_hub::SearchFilter::try_new_provider("OpenAI").unwrap(),
        )
        .unwrap();
        let (hub, _) = prepared
            .into_hub(Duration::from_secs(1), &request, CancellationToken::new())
            .await
            .unwrap();
        let report = hub
            .search(&request, CancellationToken::new())
            .await
            .unwrap();
        assert!(report.entries().is_empty());
        assert_eq!(report.observations().len(), 5);
        assert!(report.observations().iter().all(|o| matches!(
            o.outcome(),
            kirin_skill_hub::SearchOutcome::Completed { count: 0 }
        )));
    }

    #[tokio::test]
    async fn explicit_registry_selection_skips_central_index_before_cache_or_network_io() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("not-created.sqlite");
        let prepared = serde_json::from_value::<Config>(
            json!({"hermes_index":{"cache_path":cache},"lobehub":true}),
        )
        .unwrap()
        .prepare(Duration::from_secs(1))
        .unwrap();
        let request = SearchRequest::try_new(
            "x".into(),
            10,
            10,
            kirin_skill_hub::SearchFilter::try_new_source("lobehub").unwrap(),
        )
        .unwrap();
        let (_, observation) = prepared
            .into_hub(Duration::from_secs(1), &request, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(observation).unwrap()["status"],
            "skipped"
        );
        assert!(!cache.exists());
    }

    #[tokio::test]
    async fn unavailable_index_preserves_other_registries_and_reports_failure() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sources.json");
        // Opening a directory as a SQLite database fails without any remote call.
        tokio::fs::write(
            &path,
            serde_json::to_vec(&json!({"hermes_index":{"cache_path":temp.path()},"lobehub":true}))
                .unwrap(),
        )
        .await
        .unwrap();
        let request = SearchRequest::try_new(
            "x".into(),
            10,
            10,
            kirin_skill_hub::SearchFilter::try_new_provider("openai").unwrap(),
        )
        .unwrap();
        let report = search(path, request, 1000).await.unwrap();
        let value = serde_json::to_value(report).unwrap();
        assert_eq!(value["central_index"]["status"], "unavailable");
        assert!(
            value["observations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["source"] == "hermes-index" && o["outcome"]["status"] == "failed")
        );
    }

    #[test]
    fn all_index_settings_are_checked_before_io() {
        for v in [
            json!({"hermes_index":{"ttl_seconds":0}}),
            json!({"hermes_index":{"cache_path":"/"}}),
            json!({"hermes_index":{"ttl_seconds":86401}}),
            json!({"hermes_index":{"unknown":true}}),
        ] {
            assert!(
                serde_json::from_value::<Config>(v)
                    .map_err(Error::from)
                    .and_then(|c| c.prepare(Duration::from_secs(1)))
                    .is_err()
            );
        }
    }
}
