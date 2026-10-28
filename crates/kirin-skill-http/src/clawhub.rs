//! Owner-aware community registry acquisition. Nothing is installed or executed.
use super::*;
use serde_json::Value;
use std::io::{Cursor, Read};

mod cache;
mod discovery;
pub use cache::{
    CachedClawHubCatalog, CachedClawHubSearch, ClawHubCatalogCache, ClawHubSearchKind,
};
mod owners;
mod retry;
pub use discovery::{ClawHubCatalog, ClawHubCatalogStop};
pub use owners::{ClawHubOwnerOptions, ClawHubOwnerReport, ClawHubOwnerStop};

const JSON_BYTES: usize = 4_000_000;
const ZIP_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ClawHubSkill {
    slug: String,
    owner: Option<String>,
}
impl ClawHubSkill {
    pub fn try_new(input: impl AsRef<str>) -> Result<Self> {
        let raw = input.as_ref();
        if raw.len() > 1024 {
            return Err(invalid());
        }
        let raw = raw.trim();
        let mut had_at = raw.starts_with('@');
        let stripped = raw.strip_prefix('@').unwrap_or(raw);
        let stripped = stripped.strip_prefix("clawhub/").unwrap_or(stripped);
        let stripped = if let Some(rest) = stripped.strip_prefix('@') {
            had_at = true;
            rest
        } else {
            stripped
        };
        let parts: Vec<_> = stripped.split('/').filter(|p| !p.is_empty()).collect();
        match parts.as_slice() {
            [slug] => Self::checked(slug, None),
            [owner, slug] if had_at => Self::checked(slug, Some(owner)),
            [owner, middle, slug] if middle.eq_ignore_ascii_case("skills") => {
                Self::checked(slug, Some(owner))
            }
            _ => Err(invalid()),
        }
    }
    fn checked(slug: &str, owner: Option<&str>) -> Result<Self> {
        if !component(slug) || owner.is_some_and(|owner| !component(owner)) {
            return Err(invalid());
        }
        Ok(Self {
            slug: slug.into(),
            owner: owner.map(str::to_owned),
        })
    }
    pub fn slug(&self) -> &str {
        &self.slug
    }
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }
    pub fn identifier(&self) -> String {
        match self.owner() {
            Some(owner) => format!("@{owner}/{}", self.slug),
            None => self.slug.clone(),
        }
    }
    fn enriched(&self, data: &Value) -> Result<Self> {
        Self::checked(self.slug(), self.owner().or_else(|| owner(data)))
    }
}
impl TryFrom<String> for ClawHubSkill {
    type Error = Error;
    fn try_from(input: String) -> Result<Self> {
        Self::try_new(input)
    }
}
impl From<ClawHubSkill> for String {
    fn from(value: ClawHubSkill) -> Self {
        value.identifier()
    }
}
fn component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "EntryData")]
pub struct ClawHubEntry {
    address: ClawHubSkill,
    name: String,
    description: String,
    tags: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryData {
    address: ClawHubSkill,
    name: String,
    description: String,
    tags: Vec<String>,
}
impl TryFrom<EntryData> for ClawHubEntry {
    type Error = Error;
    fn try_from(data: EntryData) -> Result<Self> {
        Self::try_new(data.address, data.name, data.description, data.tags)
    }
}
impl ClawHubEntry {
    pub fn try_new(
        address: ClawHubSkill,
        name: String,
        description: String,
        tags: Vec<String>,
    ) -> Result<Self> {
        if name.trim().is_empty()
            || name.len() > 4096
            || name.chars().any(char::is_control)
            || description.len() > 32_000
            || tags.len() > 64
            || tags
                .iter()
                .any(|t| t.len() > 256 || t.chars().any(char::is_control))
        {
            return Err(invalid());
        }
        Ok(Self {
            address,
            name,
            description,
            tags,
        })
    }
    pub fn address(&self) -> &ClawHubSkill {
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
    fn from_remote(address: ClawHubSkill, data: &Value) -> Result<Self> {
        let name = first_text(&[&data["displayName"], &data["name"]])
            .unwrap_or(address.slug())
            .into();
        let description = first_text(&[&data["summary"], &data["description"]])
            .unwrap_or("")
            .into();
        let tags = match &data["tags"] {
            Value::Array(items) => items
                .iter()
                .map(|v| v.as_str().map(str::to_owned).ok_or_else(invalid))
                .collect::<Result<_>>()?,
            Value::Object(items) => items
                .keys()
                .filter(|k| k.as_str() != "latest")
                .cloned()
                .collect(),
            _ => vec![],
        };
        Self::try_new(address, name, description, tags)
    }
}

/// Uses the fixed public ClawHub API and the shared DNS/redirect/body guards.
/// A registry version is a declared label, not authenticated immutable content.
pub struct ClawHubSource {
    pub(super) http: WellKnownSource,
    pub(super) base: Url,
    catalog_cache: std::sync::Mutex<Option<(tokio::time::Instant, ClawHubCatalog)>>,
    persistent_catalog_cache: Option<std::sync::Arc<dyn ClawHubCatalogCache>>,
}
impl ClawHubSource {
    pub fn try_new(deadline: Duration) -> Result<Self> {
        Ok(Self {
            http: WellKnownSource::try_new(deadline)?,
            base: Url::parse("https://clawhub.ai/api/v1/").map_err(|_| invalid())?,
            catalog_cache: std::sync::Mutex::new(None),
            persistent_catalog_cache: None,
        })
    }
    pub async fn inspect(
        &self,
        address: &ClawHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<ClawHubEntry>> {
        self.http
            .run(cancel, async {
                let mut transfer = Transfer::new(&self.http);
                let Some(data) = self.detail(address, &mut transfer).await? else {
                    return Ok(None);
                };
                Ok(Some(ClawHubEntry::from_remote(
                    address.enriched(&data)?,
                    &data,
                )?))
            })
            .await
    }
    pub async fn fetch(
        &self,
        address: &ClawHubSkill,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        self.http
            .run(cancel, async {
                let mut transfer = Transfer::new(&self.http);
                let Some(data) = self.detail(address, &mut transfer).await? else {
                    return Ok(None);
                };
                let address = address.enriched(&data)?;
                let Some(version) = self.version(&address, &data, &mut transfer).await? else {
                    return Ok(None);
                };
                let mut url = self.base.join("download").map_err(|_| invalid())?;
                url.query_pairs_mut()
                    .append_pair("slug", address.slug())
                    .append_pair("version", &version);
                add_owner(&mut url, address.owner());
                let mut files = match retry::zip(&mut transfer, url).await? {
                    Some(bytes) => unzip(bytes)?,
                    None => BTreeMap::new(),
                };
                if !files.contains_key("SKILL.md") {
                    let url = self.url(
                        &["skills", address.slug(), "versions", &version],
                        address.owner(),
                    )?;
                    if let Some(data) = get_json(&mut transfer, url).await? {
                        if !data.is_object() {
                            return Err(invalid());
                        }
                        if !owner_matches(address.owner(), &data) {
                            return Err(Error::Integrity);
                        }
                        check_version(&data, &version)?;
                        let top = extract_files(&data, &mut transfer).await?;
                        if !top.is_empty() {
                            files = top;
                        }
                        if !files.contains_key("SKILL.md") && data["version"].is_object() {
                            let nested = &data["version"];
                            if !owner_matches(address.owner(), nested) {
                                return Err(Error::Integrity);
                            }
                            check_version(nested, &version)?;
                            let extra = extract_files(nested, &mut transfer).await?;
                            if !extra.is_empty() {
                                files = extra;
                            }
                        }
                    }
                }
                if !files.contains_key("SKILL.md") {
                    return Ok(None);
                }
                let source = PackageSource::try_new(
                    "clawhub",
                    format!("{}@{version}", address.identifier()),
                )?;
                Ok(Some(SkillPackage::try_new(source, files)?))
            })
            .await
    }
    fn url(&self, parts: &[&str], owner: Option<&str>) -> Result<Url> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| invalid())?
            .pop_if_empty()
            .extend(parts);
        add_owner(&mut url, owner);
        Ok(url)
    }
    async fn detail(
        &self,
        address: &ClawHubSkill,
        transfer: &mut Transfer<'_>,
    ) -> Result<Option<Value>> {
        let url = self.url(&["skills", address.slug()], address.owner())?;
        let Some(data) = get_json(transfer, url).await? else {
            return Ok(None);
        };
        if !data.is_object() {
            return Err(invalid());
        }
        let data = detail_payload(data);
        if !owner_matches(address.owner(), &data) {
            return Ok(None);
        }
        if let Some(slug) = data.get("slug")
            && slug != address.slug()
        {
            return Err(Error::Integrity);
        }
        Ok(Some(data))
    }
    async fn version(
        &self,
        address: &ClawHubSkill,
        data: &Value,
        transfer: &mut Transfer<'_>,
    ) -> Result<Option<String>> {
        let supplied = first_text(&[&data["latestVersion"]["version"], &data["tags"]["latest"]]);
        let version = if let Some(version) = supplied {
            Some(version.to_owned())
        } else {
            let url = self.url(&["skills", address.slug(), "versions"], address.owner())?;
            let data = get_json(transfer, url).await?;
            data.and_then(|data| {
                let items = if data.is_array() {
                    &data
                } else {
                    &data["items"]
                };
                items
                    .get(0)
                    .and_then(|v| v["version"].as_str())
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
            })
        };
        if version.as_ref().is_some_and(|v| {
            v.is_empty()
                || v.len() > 128
                || matches!(v.as_str(), "." | "..")
                || v.chars().any(|c| c.is_control() || c.is_whitespace())
        }) {
            return Err(invalid());
        }
        Ok(version)
    }
}
fn detail_payload(data: Value) -> Value {
    if let Some(nested) = data["skill"].as_object() {
        let mut merged = nested.clone();
        for key in ["latestVersion", "owner"] {
            if !merged.contains_key(key)
                && let Some(value) = data.get(key)
            {
                merged.insert(key.into(), value.clone());
            }
        }
        Value::Object(merged)
    } else {
        data
    }
}
fn owner(data: &Value) -> Option<&str> {
    let field = &data["owner"];
    field
        .as_str()
        .or_else(|| field["handle"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
fn owner_matches(expected: Option<&str>, data: &Value) -> bool {
    expected
        .zip(owner(data))
        .is_none_or(|(a, b)| a.eq_ignore_ascii_case(b))
}
fn first_text<'a>(values: &[&'a Value]) -> Option<&'a str> {
    values
        .iter()
        .find_map(|v| v.as_str().filter(|v| !v.is_empty()))
}
fn add_owner(url: &mut Url, owner: Option<&str>) {
    if let Some(owner) = owner {
        url.query_pairs_mut().append_pair("owner", owner);
    }
}
fn check_version(data: &Value, expected: &str) -> Result<()> {
    if data["version"].as_str().is_some_and(|v| v != expected) {
        return Err(Error::Integrity);
    }
    Ok(())
}
async fn get_json(transfer: &mut Transfer<'_>, url: Url) -> Result<Option<Value>> {
    transfer
        .get_optional(url, JSON_BYTES)
        .await?
        .map(|bytes| decode_json(&bytes))
        .transpose()
}
fn insert(files: &mut BTreeMap<String, Vec<u8>>, path: String, bytes: Vec<u8>) -> Result<()> {
    if files.insert(path, bytes).is_some() {
        return Err(Error::Integrity);
    }
    SkillPackage::check_file_layout(files)
}
fn unzip(bytes: Vec<u8>) -> Result<BTreeMap<String, Vec<u8>>> {
    if !check_zip_directory(&bytes)? {
        return Ok(BTreeMap::new());
    }
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return Ok(BTreeMap::new());
    };
    if archive.len() > 4096 {
        return Err(invalid());
    }
    let mut files = BTreeMap::new();
    let mut decoded_bytes = 0;
    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(|_| Error::Integrity)?;
        if file.is_dir() || file.size() > 500_000 || SkillPackage::check_path(file.name()).is_err()
        {
            continue;
        }
        if file
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(Error::Integrity);
        }
        let path = file.name().to_owned();
        let mut bytes = Vec::new();
        file.take(500_001)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Integrity)?;
        if bytes.len() > 500_000 {
            return Err(invalid());
        }
        // Discarded binary members still consume decoding work.
        decoded_bytes += bytes.len();
        if decoded_bytes > 2_000_000 {
            return Err(invalid());
        }
        if std::str::from_utf8(&bytes).is_ok() {
            insert(&mut files, path, bytes)?;
        }
    }
    Ok(files)
}

/// Inspect the bounded central directory before ZipArchive allocates metadata.
/// Its name-indexed map otherwise hides exact duplicates and their entry count.
/// ZIP64/multidisk envelopes are outside this small registry bundle format.
fn check_zip_directory(bytes: &[u8]) -> Result<bool> {
    if bytes.len() > ZIP_BYTES {
        return Err(invalid());
    }
    if bytes.len() < 22 {
        return Ok(false);
    }
    let word = |data: &[u8], at: usize| u16::from_le_bytes([data[at], data[at + 1]]) as usize;
    let dword = |data: &[u8], at: usize| {
        u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize
    };
    let Some(end) = (bytes.len().saturating_sub(22 + 65_535)..=bytes.len() - 22)
        .rev()
        .find(|&at| {
            bytes[at..at + 4] == *b"PK\x05\x06" && at + 22 + word(bytes, at + 20) == bytes.len()
        })
    else {
        return Ok(false);
    };
    let count = word(bytes, end + 10);
    if word(bytes, end + 4) != 0 || word(bytes, end + 6) != 0 || word(bytes, end + 8) != count {
        return Err(Error::Integrity);
    }
    if count > 4096 {
        return Err(invalid());
    }
    let mut at = end
        .checked_sub(dword(bytes, end + 12))
        .ok_or(Error::Integrity)?;
    // A prepended archive prefix is allowed; offsets cannot point past the
    // directory actually ending immediately before this EOCD.
    if dword(bytes, end + 16) > at {
        return Err(Error::Integrity);
    }
    let mut names = BTreeSet::new();
    for _ in 0..count {
        let header = bytes.get(at..at + 46).ok_or(Error::Integrity)?;
        if header[..4] != *b"PK\x01\x02" {
            return Err(Error::Integrity);
        }
        let name_end = at + 46 + word(header, 28);
        let next = name_end + word(header, 30) + word(header, 32);
        if next > end || !names.insert(&bytes[at + 46..name_end]) {
            return Err(Error::Integrity);
        }
        at = next;
    }
    if at != end {
        return Err(Error::Integrity);
    }
    Ok(true)
}
async fn extract_files(
    data: &Value,
    transfer: &mut Transfer<'_>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    match &data["files"] {
        Value::Object(rows) => {
            if rows.len() > 128 {
                return Err(invalid());
            }
            for (path, value) in rows {
                if let Some(text) = value.as_str() {
                    SkillPackage::check_path(path)?;
                    insert(&mut files, path.clone(), text.as_bytes().to_vec())?;
                }
            }
        }
        Value::Array(rows) => {
            if rows.len() > 128 {
                return Err(invalid());
            }
            for row in rows {
                let Some(path) = first_text(&[&row["path"], &row["name"]]) else {
                    continue;
                };
                SkillPackage::check_path(path)?;
                let bytes = if let Some(text) = row["content"].as_str() {
                    Some(text.as_bytes().to_vec())
                } else if let Some(url) =
                    first_text(&[&row["rawUrl"], &row["downloadUrl"], &row["url"]])
                {
                    let url = super::address::checked_url(url)?;
                    let bytes = transfer.get_optional(url, 1_000_000).await?;
                    if bytes
                        .as_ref()
                        .is_some_and(|b| std::str::from_utf8(b).is_err())
                    {
                        return Err(invalid());
                    }
                    bytes
                } else {
                    None
                };
                if let Some(bytes) = bytes {
                    insert(&mut files, path.into(), bytes)?;
                }
            }
        }
        _ => (),
    }
    Ok(files)
}
fn invalid() -> Error {
    Error::Invalid("ClawHub identifier, metadata or package bounds".into())
}

fn decode_json(bytes: &[u8]) -> Result<Value> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if !value.is_object() && !value.is_array() {
        return Err(invalid());
    }
    Ok(value)
}
