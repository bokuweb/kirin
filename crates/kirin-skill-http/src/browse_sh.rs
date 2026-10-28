//! Checked browse.sh catalog discovery and single-file package acquisition.
use super::*;
use serde_json::{Map, Value};

const CATALOG_BYTES: usize = 16_000_000;
const DETAIL_BYTES: usize = 1_000_000;
const BODY_BYTES: usize = 24_000;
const MAX_ENTRIES: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BrowseShSkill(String);
impl BrowseShSkill {
    pub fn try_new(input: impl AsRef<str>) -> Result<Self> {
        let raw = input.as_ref();
        let slug = raw.strip_prefix("browse-sh/").unwrap_or(raw);
        if slug.is_empty()
            || slug.len() > 512
            || slug.split('/').any(|part| {
                part.is_empty()
                    || matches!(part, "." | "..")
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            })
        {
            return Err(invalid("identifier"));
        }
        Ok(Self(slug.into()))
    }
    pub fn slug(&self) -> &str {
        &self.0
    }
    pub fn identifier(&self) -> String {
        format!("browse-sh/{}", self.0)
    }
    fn source(&self) -> Result<PackageSource> {
        PackageSource::try_new("browse-sh", self.identifier())
    }
}
impl TryFrom<String> for BrowseShSkill {
    type Error = Error;
    fn try_from(value: String) -> Result<Self> {
        Self::try_new(value)
    }
}
impl From<BrowseShSkill> for String {
    fn from(value: BrowseShSkill) -> String {
        value.identifier()
    }
}

/// Registry hints are metadata, not publisher authentication or execution policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "DetailsData")]
pub struct BrowseShDetails {
    hostname: String,
    category: String,
    source_url: String,
    recommended_method: String,
    proxies: bool,
    install_count: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetailsData {
    hostname: String,
    category: String,
    source_url: String,
    recommended_method: String,
    proxies: bool,
    install_count: u64,
}
impl TryFrom<DetailsData> for BrowseShDetails {
    type Error = Error;
    fn try_from(value: DetailsData) -> Result<Self> {
        Self::try_new(
            value.hostname,
            value.category,
            value.source_url,
            value.recommended_method,
            value.proxies,
            value.install_count,
        )
    }
}
impl BrowseShDetails {
    pub fn try_new(
        hostname: String,
        category: String,
        source_url: String,
        recommended_method: String,
        proxies: bool,
        install_count: u64,
    ) -> Result<Self> {
        for (value, limit) in [
            (&hostname, 512),
            (&category, 1024),
            (&source_url, 4096),
            (&recommended_method, 256),
        ] {
            if value.len() > limit || value.chars().any(char::is_control) {
                return Err(invalid("metadata bounds"));
            }
        }
        if !source_url.is_empty() {
            address::checked_url(&source_url)?;
        }
        Ok(Self {
            hostname,
            category,
            source_url,
            recommended_method,
            proxies,
            install_count,
        })
    }
    pub fn hostname(&self) -> &str {
        &self.hostname
    }
    pub fn category(&self) -> &str {
        &self.category
    }
    pub fn source_url(&self) -> &str {
        &self.source_url
    }
    pub fn recommended_method(&self) -> &str {
        &self.recommended_method
    }
    pub fn proxies(&self) -> bool {
        self.proxies
    }
    pub fn install_count(&self) -> u64 {
        self.install_count
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "EntryData")]
pub struct BrowseShEntry {
    address: BrowseShSkill,
    name: String,
    title: String,
    description: String,
    tags: Vec<String>,
    details: BrowseShDetails,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryData {
    address: BrowseShSkill,
    name: String,
    title: String,
    description: String,
    tags: Vec<String>,
    details: BrowseShDetails,
}
impl TryFrom<EntryData> for BrowseShEntry {
    type Error = Error;
    fn try_from(value: EntryData) -> Result<Self> {
        Self::try_new(
            value.address,
            value.name,
            value.title,
            value.description,
            value.tags,
            value.details,
        )
    }
}
impl BrowseShEntry {
    pub fn try_new(
        address: BrowseShSkill,
        name: String,
        title: String,
        description: String,
        tags: Vec<String>,
        details: BrowseShDetails,
    ) -> Result<Self> {
        if !kirin_core::valid_skill_name(&name)
            || title.len() > 4096
            || description.len() > 32_000
            || tags.len() > 64
            || tags
                .iter()
                .any(|tag| tag.len() > 256 || tag.chars().any(char::is_control))
        {
            return Err(invalid("entry metadata"));
        }
        Ok(Self {
            address,
            name,
            title,
            description,
            tags,
            details,
        })
    }
    pub fn address(&self) -> &BrowseShSkill {
        &self.address
    }
    pub fn name(&self) -> &str {
        &self.name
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
    pub fn details(&self) -> &BrowseShDetails {
        &self.details
    }
    fn from_item(item: &Value) -> Result<Self> {
        let object = item.as_object().ok_or_else(|| invalid("catalog item"))?;
        let name = text(object, "name")?.unwrap_or("");
        let title = text(object, "title")?;
        let description = text(object, "description")?.unwrap_or_else(|| title.unwrap_or(name));
        let tags = match object.get("tags") {
            None => vec![],
            Some(value) => value
                .as_array()
                .ok_or_else(|| invalid("tags array"))?
                .iter()
                .map(|tag| {
                    tag.as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| invalid("tag type"))
                })
                .collect::<Result<Vec<_>>>()?,
        };
        let proxies = match object.get("proxies") {
            None => false,
            Some(value) => value.as_bool().ok_or_else(|| invalid("proxies type"))?,
        };
        let count = match object.get("installCount") {
            None => 0,
            Some(value) => value.as_u64().ok_or_else(|| invalid("install count"))?,
        };
        Self::try_new(
            BrowseShSkill::try_new(text(object, "slug")?.unwrap_or(""))?,
            name.into(),
            title.unwrap_or("").into(),
            description.into(),
            tags,
            BrowseShDetails::try_new(
                text(object, "hostname")?.unwrap_or("").into(),
                text(object, "category")?.unwrap_or("").into(),
                text(object, "sourceUrl")?.unwrap_or("").into(),
                text(object, "recommendedMethod")?.unwrap_or("").into(),
                proxies,
                count,
            )?,
        )
    }
    fn preview(mut self) -> Self {
        if self.description.chars().count() > 1024 {
            self.description = self
                .description
                .chars()
                .take(1021)
                .chain("...".chars())
                .collect();
        }
        self
    }
}

/// Fresh read-only acquisition from the official community registry.
pub struct BrowseShSource {
    pub(super) http: WellKnownSource,
    pub(super) base: Url,
}
impl BrowseShSource {
    pub fn try_new(deadline: Duration) -> Result<Self> {
        Ok(Self {
            http: WellKnownSource::try_new(deadline)?,
            base: Url::parse("https://browse.sh/").map_err(|_| Error::Integrity)?,
        })
    }
    pub async fn search(
        &self,
        query: &str,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<Vec<BrowseShEntry>> {
        if query.len() > 4096 || !(1..=100).contains(&limit) {
            return Err(invalid("search bounds"));
        }
        self.http
            .run(cancel, async {
                let entries = self.catalog(&mut Transfer::new(&self.http)).await?;
                let query = query.to_lowercase();
                Ok(entries
                    .into_iter()
                    .filter(|(entry, raw_description)| {
                        format!(
                            "{} {} {} {} {} {}",
                            entry.name,
                            entry.title,
                            raw_description,
                            entry.details.hostname,
                            entry.details.category,
                            entry.tags.join(" ")
                        )
                        .to_lowercase()
                        .contains(&query)
                    })
                    .take(limit)
                    .map(|(entry, _)| entry.preview())
                    .collect())
            })
            .await
    }
    pub async fn inspect(
        &self,
        address: &BrowseShSkill,
        cancel: CancellationToken,
    ) -> Result<Option<BrowseShEntry>> {
        self.http
            .run(cancel, async {
                Ok(self
                    .catalog(&mut Transfer::new(&self.http))
                    .await?
                    .into_iter()
                    .find(|(entry, _)| entry.address == *address)
                    .map(|(entry, _)| entry.preview()))
            })
            .await
    }
    pub async fn fetch(
        &self,
        address: &BrowseShSkill,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        self.http
            .run(cancel, async {
                let mut transfer = Transfer::new(&self.http);
                let Some((entry, _)) = self
                    .catalog(&mut transfer)
                    .await?
                    .into_iter()
                    .find(|(entry, _)| entry.address == *address)
                else {
                    return Ok(None);
                };
                let detail_url = self
                    .base
                    .join(&format!("api/skills/{}", address.slug()))
                    .map_err(|_| Error::Integrity)?;
                let bytes = transfer.get(detail_url, DETAIL_BYTES).await?;
                let detail: Value =
                    serde_json::from_slice(&bytes).map_err(|_| invalid("detail JSON"))?;
                let object = detail.as_object().ok_or_else(|| invalid("detail object"))?;
                let url = match object.get("skillMdUrl") {
                    Some(Value::String(value)) => address::checked_url(value)?,
                    None | Some(Value::Null) => {
                        let fallback = address::checked_url(entry.details.source_url())?;
                        if fallback.host_str() != Some("raw.githubusercontent.com") {
                            return Err(invalid("Markdown URL missing"));
                        }
                        fallback
                    }
                    _ => return Err(invalid("Markdown URL type")),
                };
                let root = transfer.get(url, BODY_BYTES).await?;
                let package = SkillPackage::try_new(
                    address.source()?,
                    BTreeMap::from([("SKILL.md".into(), root)]),
                )?;
                if package.name() != entry.name {
                    return Err(invalid("body identity"));
                }
                Ok(Some(package))
            })
            .await
    }
    async fn catalog(&self, transfer: &mut Transfer<'_>) -> Result<Vec<(BrowseShEntry, String)>> {
        let url = self.base.join("api/skills").map_err(|_| Error::Integrity)?;
        let bytes = transfer.get(url, CATALOG_BYTES).await?;
        let data: Value = serde_json::from_slice(&bytes).map_err(|_| invalid("catalog JSON"))?;
        let items = data
            .get("skills")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("catalog shape"))?;
        if items.len() > MAX_ENTRIES {
            return Err(invalid("catalog count"));
        }
        let mut seen = BTreeSet::new();
        items
            .iter()
            .map(|item| {
                let entry = BrowseShEntry::from_item(item)?;
                if !seen.insert(entry.address.clone().identifier()) {
                    return Err(invalid("duplicate identifier"));
                }
                // Display metadata falls back to the title/name; matching uses
                // the original field so adjacent search fields are not duplicated.
                let raw_description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                Ok((entry, raw_description.into()))
            })
            .collect()
    }
}
fn text<'a>(object: &'a Map<String, Value>, field: &str) -> Result<Option<&'a str>> {
    object
        .get(field)
        .map(|value| value.as_str().ok_or_else(|| invalid("text type")))
        .transpose()
}
fn invalid(field: &str) -> Error {
    Error::Invalid(format!("browse.sh {field}"))
}
