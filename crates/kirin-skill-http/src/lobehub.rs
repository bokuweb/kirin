//! Checked conversion of community LobeHub agents into reviewable skill packages.
use super::*;
use serde_json::Value;

const INDEX_BYTES: usize = 16_000_000;
const AGENT_BYTES: usize = 1_000_000;
const MAX_AGENTS: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LobeHubSkill(String);
impl LobeHubSkill {
    pub fn try_new(input: impl AsRef<str>) -> Result<Self> {
        let raw = input.as_ref();
        let name = raw.strip_prefix("lobehub/").unwrap_or(raw);
        if !kirin_core::valid_skill_name(name) {
            return Err(invalid("identifier"));
        }
        Ok(Self(name.into()))
    }
    pub fn name(&self) -> &str {
        &self.0
    }
    pub fn identifier(&self) -> String {
        format!("lobehub/{}", self.0)
    }
    fn source(&self) -> Result<PackageSource> {
        PackageSource::try_new("lobehub", self.identifier())
    }
}
impl TryFrom<String> for LobeHubSkill {
    type Error = Error;
    fn try_from(input: String) -> Result<Self> {
        Self::try_new(input)
    }
}
impl From<LobeHubSkill> for String {
    fn from(value: LobeHubSkill) -> String {
        value.identifier()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "EntryData")]
pub struct LobeHubEntry {
    address: LobeHubSkill,
    title: String,
    description: String,
    tags: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryData {
    address: LobeHubSkill,
    title: String,
    description: String,
    tags: Vec<String>,
}
impl TryFrom<EntryData> for LobeHubEntry {
    type Error = Error;
    fn try_from(value: EntryData) -> Result<Self> {
        Self::try_new(value.address, value.title, value.description, value.tags)
    }
}
impl LobeHubEntry {
    pub fn try_new(
        address: LobeHubSkill,
        title: String,
        description: String,
        tags: Vec<String>,
    ) -> Result<Self> {
        if title.len() > 4096
            || description.len() > 32_000
            || tags.len() > 64
            || tags
                .iter()
                .any(|tag| tag.len() > 256 || tag.chars().any(char::is_control))
        {
            return Err(invalid("metadata bounds"));
        }
        Ok(Self {
            address,
            title,
            description,
            tags,
        })
    }
    pub fn address(&self) -> &LobeHubSkill {
        &self.address
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    fn from_agent(agent: &Value) -> Result<Self> {
        let object = agent.as_object().ok_or_else(|| invalid("agent object"))?;
        let meta = match object.get("meta") {
            Some(value) => value
                .as_object()
                .ok_or_else(|| invalid("metadata object"))?,
            None => object,
        };
        let raw_id = optional_text(object.get("identifier"))?;
        let title = optional_text(meta.get("title"))?.unwrap_or(raw_id.unwrap_or(""));
        let description = optional_text(meta.get("description"))?.unwrap_or("");
        let identifier = raw_id
            .map(str::to_owned)
            .unwrap_or_else(|| title.to_lowercase().replace(' ', "-"));
        let tags = match meta.get("tags").and_then(Value::as_array) {
            Some(tags) => tags
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("tag type"))
                })
                .collect::<Result<Vec<_>>>()?,
            None => vec![],
        };
        Self::try_new(
            LobeHubSkill::try_new(identifier)?,
            title.into(),
            description.into(),
            tags,
        )
    }
}

/// Fresh, bounded HTTP acquisition from the fixed official community registry.
/// Returned instructions must be reviewed before they are installed or executed.
pub struct LobeHubSource {
    pub(super) http: WellKnownSource,
    pub(super) base: Url,
}
impl LobeHubSource {
    pub fn try_new(deadline: Duration) -> Result<Self> {
        Ok(Self {
            http: WellKnownSource::try_new(deadline)?,
            base: Url::parse("https://chat-agents.lobehub.com/").map_err(|_| Error::Integrity)?,
        })
    }
    pub async fn search(
        &self,
        query: &str,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<Vec<LobeHubEntry>> {
        if query.len() > 4096 || !(1..=100).contains(&limit) {
            return Err(invalid("search bounds"));
        }
        self.http
            .run(cancel, async {
                let entries = self.catalog().await?;
                let query = query.to_lowercase();
                Ok(entries
                    .into_iter()
                    .filter(|entry| {
                        format!(
                            "{} {} {}",
                            entry.title,
                            entry.description,
                            entry.tags.join(" ")
                        )
                        .to_lowercase()
                        .contains(&query)
                    })
                    .take(limit)
                    .map(|mut entry| {
                        entry.description = entry.description.chars().take(200).collect();
                        entry
                    })
                    .collect())
            })
            .await
    }
    pub async fn inspect(
        &self,
        address: &LobeHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<LobeHubEntry>> {
        self.http
            .run(cancel, async {
                Ok(self
                    .catalog()
                    .await?
                    .into_iter()
                    .find(|entry| entry.address == *address))
            })
            .await
    }
    pub async fn fetch(
        &self,
        address: &LobeHubSkill,
        cancel: CancellationToken,
    ) -> Result<SkillPackage> {
        self.http
            .run(cancel, async {
                let url = self
                    .base
                    .join(&format!("{}.json", address.name()))
                    .map_err(|_| Error::Integrity)?;
                let bytes = Transfer::new(&self.http).get(url, AGENT_BYTES).await?;
                let agent: Value =
                    serde_json::from_slice(&bytes).map_err(|_| invalid("agent JSON"))?;
                // Match the raw identifier, not a fallback title or a normalized value.
                if agent.get("identifier").and_then(Value::as_str) != Some(address.name()) {
                    return Err(invalid("response identity"));
                }
                let entry = LobeHubEntry::from_agent(&agent)?;
                let role = match agent.get("config") {
                    None => "",
                    Some(config) => {
                        let config = config.as_object().ok_or_else(|| invalid("config object"))?;
                        optional_text(config.get("systemRole"))?.unwrap_or("")
                    }
                };
                let role = if role.is_empty() {
                    "(No system role defined)"
                } else {
                    role
                };
                let front = serde_json::json!({
                    "name": address.name(),
                    "description": entry.description.chars().take(500).collect::<String>(),
                    "metadata": { "hermes": {"tags": entry.tags}, "lobehub": {"source": "lobehub"} }
                });
                let yaml = serde_yaml::to_string(&front).map_err(|_| invalid("frontmatter"))?;
                let root = format!(
                    "---\n{yaml}---\n\n# {}\n\n{}\n\n## Instructions\n\n{role}\n",
                    entry.title, entry.description
                );
                SkillPackage::try_new(
                    address.source()?,
                    BTreeMap::from([("SKILL.md".into(), root.into_bytes())]),
                )
            })
            .await
    }
    async fn catalog(&self) -> Result<Vec<LobeHubEntry>> {
        let url = self.base.join("index.json").map_err(|_| Error::Integrity)?;
        let bytes = Transfer::new(&self.http).get(url, INDEX_BYTES).await?;
        let index: Value = serde_json::from_slice(&bytes).map_err(|_| invalid("index JSON"))?;
        let agents = index
            .get("agents")
            .unwrap_or(&index)
            .as_array()
            .ok_or_else(|| invalid("index shape"))?;
        if agents.len() > MAX_AGENTS {
            return Err(invalid("agent count"));
        }
        let mut names = BTreeSet::new();
        agents
            .iter()
            .map(|agent| {
                let entry = LobeHubEntry::from_agent(agent)?;
                if !names.insert(entry.address.name().to_owned()) {
                    return Err(invalid("duplicate identifier"));
                }
                Ok(entry)
            })
            .collect()
    }
}
fn optional_text(value: Option<&Value>) -> Result<Option<&str>> {
    value
        .map(|value| value.as_str().ok_or_else(|| invalid("text type")))
        .transpose()
}
fn invalid(field: &str) -> Error {
    Error::Invalid(format!("LobeHub {field}"))
}
