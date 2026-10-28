//! Registry composition, with no model/runtime/installation dependencies.
use super::*;
use async_trait::async_trait;
use kirin_core::Error;
use kirin_skill_hub::{
    DiscoveryTrust, SearchReport, SearchRequest, SearchSource, SkillHub, SkillMeta,
    SourceDescriptor,
};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    github: Option<GitHubConfig>,
    #[serde(default)]
    well_known: Option<WellKnownIndex>,
    #[serde(default)]
    lobehub: bool,
    #[serde(default)]
    browse_sh: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitHubConfig {
    #[serde(default)]
    default_taps: bool,
    #[serde(default)]
    taps: Vec<GitHubTap>,
}

struct Registry {
    descriptor: SourceDescriptor,
    kind: Kind,
}
enum Kind {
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
    fn into_hub(self, timeout: Duration) -> Result<SkillHub> {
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
        SkillHub::try_new(sources, timeout)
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
        if request.provider().is_some() && !matches!(self.kind, Kind::GitHub { .. }) {
            return Ok(vec![]);
        }
        let limit = request.per_source_limit();
        match &self.kind {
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
) -> Result<SearchReport> {
    if !(1..=300_000).contains(&timeout_ms) {
        return Err(Error::Invalid("skill hub deadline".into()));
    }
    let mut bytes = vec![];
    tokio::fs::File::open(path)
        .await?
        .take(128_001)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > 128_000 {
        return Err(Error::Invalid("skill hub configuration size".into()));
    }
    let hub =
        serde_json::from_slice::<Config>(&bytes)?.into_hub(Duration::from_millis(timeout_ms))?;
    hub.search(&request, CancellationToken::new()).await
}

#[cfg(test)]
mod tests {
    use super::*;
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
                .and_then(|c| c.into_hub(Duration::from_secs(30)));
            assert!(result.is_err());
        }
        for value in [
            json!({"browse_sh":true}),
            json!({"lobehub":true,"browse_sh":true}),
            json!({"well_known":"https://example.org"}),
        ] {
            serde_json::from_value::<Config>(value)
                .unwrap()
                .into_hub(Duration::from_secs(30))
                .unwrap();
        }
    }
    #[tokio::test]
    async fn provider_filter_avoids_unlabelled_registry_network_calls() {
        let hub = serde_json::from_value::<Config>(
            json!({"lobehub":true,"browse_sh":true,"well_known":"https://invalid.example.org"}),
        )
        .unwrap()
        .into_hub(Duration::from_secs(1))
        .unwrap();
        let request = SearchRequest::try_new(
            String::new(),
            10,
            50,
            kirin_skill_hub::SearchFilter::try_new_provider("OpenAI").unwrap(),
        )
        .unwrap();
        let report = hub
            .search(&request, CancellationToken::new())
            .await
            .unwrap();
        assert!(report.entries().is_empty());
        assert!(report.observations().iter().all(|o| matches!(
            o.outcome(),
            kirin_skill_hub::SearchOutcome::Completed { count: 0 }
        )));
    }
}
