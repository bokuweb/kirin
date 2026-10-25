//! Bounded, explicit multi-repository discovery; provider labels are not trust grants.
use super::*;

/// One validated directory, revision selector and optional fallback category.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "TapData", into = "TapData")]
pub struct GitHubTap {
    revision: Revision,
    bucket: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "address",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Revision {
    Commit(GitHubSkill),
    Reference(GitHubSkillRef),
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TapData {
    revision: Revision,
    bucket: Option<String>,
}
impl GitHubTap {
    pub fn try_new(address: GitHubSkill, bucket: Option<String>) -> Result<Self> {
        Self::checked(Revision::Commit(address), bucket)
    }
    pub fn try_new_ref(address: GitHubSkillRef, bucket: Option<String>) -> Result<Self> {
        Self::checked(Revision::Reference(address), bucket)
    }
    fn checked(revision: Revision, bucket: Option<String>) -> Result<Self> {
        if bucket.as_deref().is_some_and(|s| !valid_label(s)) {
            return Err(Error::Invalid("GitHub tap category".into()));
        }
        Ok(Self { revision, bucket })
    }
    pub fn repository(&self) -> &str {
        match &self.revision {
            Revision::Commit(address) => address.repository(),
            Revision::Reference(address) => address.repository(),
        }
    }
    pub fn bucket(&self) -> Option<&str> {
        self.bucket.as_deref()
    }
    pub(super) fn accepts_catalog(&self, catalog: &GitHubCatalog) -> bool {
        let address = catalog.address();
        match &self.revision {
            Revision::Commit(selected) => {
                selected.repository() == address.repository()
                    && selected.path() == address.path()
                    && selected.commit() == address.commit()
            }
            Revision::Reference(selected) => {
                selected.repository() == address.repository() && selected.path() == address.path()
            }
        }
    }
}
impl TryFrom<TapData> for GitHubTap {
    type Error = Error;
    fn try_from(data: TapData) -> Result<Self> {
        Self::checked(data.revision, data.bucket)
    }
}
impl From<GitHubTap> for TapData {
    fn from(tap: GitHubTap) -> Self {
        Self {
            revision: tap.revision,
            bucket: tap.bucket,
        }
    }
}
pub(super) fn valid_label(label: &str) -> bool {
    !label.trim().is_empty() && label.len() <= 128 && !label.chars().any(char::is_control)
}
pub(super) fn provider_for(repository: &str) -> Option<&'static str> {
    match repository {
        "openai/skills" => Some("OpenAI"),
        "anthropics/skills" => Some("Anthropic"),
        "huggingface/skills" => Some("HuggingFace"),
        "nvidia/skills" => Some("NVIDIA"),
        "voltagent/awesome-agent-skills" => Some("VoltAgent"),
        "garrytan/gstack" => Some("gstack"),
        "minimax-ai/cli" => Some("MiniMax"),
        _ => None,
    }
}

/// A checked search across 1–32 explicitly configured taps, in configuration order.
#[derive(Debug, Clone)]
pub struct GitHubSearch {
    taps: Vec<GitHubTap>,
    query: SkillQuery,
    provider: Option<String>,
}
impl GitHubSearch {
    pub fn try_new(
        taps: Vec<GitHubTap>,
        query: SkillQuery,
        provider: Option<String>,
    ) -> Result<Self> {
        if !(1..=32).contains(&taps.len())
            || provider
                .as_deref()
                .is_some_and(|s| s.len() > 128 || s.chars().any(char::is_control))
        {
            return Err(Error::Invalid("GitHub tap search configuration".into()));
        }
        let provider = provider
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        Ok(Self {
            taps,
            query,
            provider,
        })
    }
}

/// Successful entries plus one explicit outcome for every configured tap.
/// Cancellation and the whole-search deadline return an error instead of this report.
#[derive(Debug, Clone, Serialize)]
pub struct GitHubSearchReport {
    entries: Vec<GitHubCatalogEntry>,
    observations: Vec<GitHubTapObservation>,
}
impl GitHubSearchReport {
    pub fn entries(&self) -> &[GitHubCatalogEntry] {
        &self.entries
    }
    pub fn observations(&self) -> &[GitHubTapObservation] {
        &self.observations
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct GitHubTapObservation {
    tap: GitHubTap,
    outcome: TapOutcome,
}
impl GitHubTapObservation {
    pub fn tap(&self) -> &GitHubTap {
        &self.tap
    }
    pub fn outcome(&self) -> &TapOutcome {
        &self.outcome
    }
}
/// Deliberately contains no server error bodies, URLs, credentials or adapter messages.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TapOutcome {
    Observed { address: GitHubSkill, total: usize },
    Failed,
    SkippedProvider,
}
impl GitHubSource {
    pub async fn search_taps(
        &self,
        request: &GitHubSearch,
        cancel: CancellationToken,
    ) -> Result<GitHubSearchReport> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, self.search_taps_inner(request)) =>
                result.map_err(|_| Error::Adapter("GitHub tap search deadline exceeded".into()))?,
        }
    }
    async fn search_taps_inner(&self, request: &GitHubSearch) -> Result<GitHubSearchReport> {
        let mut revisions: BTreeMap<(String, Option<String>), String> = BTreeMap::new();
        let mut trees = BTreeMap::new();
        let mut catalogs = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut entries = Vec::new();
        let mut observations = Vec::new();
        for tap in &request.taps {
            if request.provider.as_deref().is_some_and(|wanted| {
                provider_for(tap.repository()).is_none_or(|actual| actual.to_lowercase() != wanted)
            }) {
                observations.push(GitHubTapObservation {
                    tap: tap.clone(),
                    outcome: TapOutcome::SkippedProvider,
                });
                continue;
            }
            let read = async {
                let mut cached = self.cached_catalog(tap).await;
                let address = match &tap.revision {
                    Revision::Commit(address) => address.clone(),
                    Revision::Reference(reference) => {
                        let key = (
                            reference.repository().to_owned(),
                            reference.reference().map(str::to_owned),
                        );
                        let commit = if let Some(commit) = revisions.get(&key) {
                            if cached
                                .as_ref()
                                .is_some_and(|c| c.address().commit() != commit)
                            {
                                cached = None;
                            }
                            commit.clone()
                        } else {
                            let commit = if let Some(catalog) = &cached {
                                catalog.address().commit().to_owned()
                            } else {
                                self.resolve_inner(reference).await?.commit().to_owned()
                            };
                            revisions.insert(key, commit.clone());
                            commit
                        };
                        GitHubSkill::try_new(reference.repository(), reference.path(), commit)?
                    }
                };
                let key = (
                    address.repository().to_owned(),
                    address.path().to_owned(),
                    address.commit().to_owned(),
                );
                if let std::collections::btree_map::Entry::Vacant(slot) =
                    catalogs.entry(key.clone())
                {
                    if let Some(catalog) = cached {
                        slot.insert(catalog);
                    } else {
                        let tree_key =
                            (address.repository().to_owned(), address.commit().to_owned());
                        if let std::collections::btree_map::Entry::Vacant(slot) =
                            trees.entry(tree_key.clone())
                        {
                            slot.insert(self.catalog_tree(&address).await?);
                        }
                        // Share only validated tree headers. Each directory still checks its
                        // own scope, ancestor modes, metadata budgets and blob integrity.
                        let catalog = self.catalog_from_tree(&address, &trees[&tree_key]).await?;
                        self.cache_catalog(tap, &catalog).await;
                        slot.insert(catalog);
                    }
                }
                Ok::<_, Error>((address, key))
            }
            .await;
            match read {
                Ok((address, key)) => {
                    let catalog = &catalogs[&key];
                    for entry in catalog.entries() {
                        if request.query.matches(entry)
                            && seen.insert((
                                entry.address().repository().to_owned(),
                                entry.address().path().to_owned(),
                            ))
                        {
                            entries.push(entry.clone().with_bucket(tap.bucket()));
                        }
                    }
                    observations.push(GitHubTapObservation {
                        tap: tap.clone(),
                        outcome: TapOutcome::Observed {
                            address,
                            total: catalog.entries().len(),
                        },
                    });
                }
                Err(_) => observations.push(GitHubTapObservation {
                    tap: tap.clone(),
                    outcome: TapOutcome::Failed,
                }),
            }
        }
        entries.truncate(request.query.limit());
        Ok(GitHubSearchReport {
            entries,
            observations,
        })
    }
}
