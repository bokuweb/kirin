use super::*;

/// Canonical index location; serde goes through the same checked constructor.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct WellKnownIndex {
    index: String,
    base: String,
}
impl WellKnownIndex {
    /// Accept a site/prefix, a well-known skill URL or an explicit index.json URL.
    pub fn try_new(input: impl AsRef<str>) -> Result<Self> {
        let input = input.as_ref();
        if input.len() > 1800
            || input.contains(['%', '\\', '?', '#'])
            || input
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(invalid_url());
        }
        // URL parsing normalizes dot segments: reject them before that happens.
        let raw_path = input
            .split_once("://")
            .map(|(_, rest)| rest.split_once('/').map_or("", |(_, path)| path))
            .ok_or_else(invalid_url)?;
        if raw_path.split('/').any(|part| part == "." || part == "..") {
            return Err(invalid_url());
        }
        let mut url = checked_url(input)?;
        let path = url.path().trim_end_matches('/');
        if path.split('/').filter(|part| !part.is_empty()).any(|part| {
            !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        }) {
            return Err(invalid_url());
        }
        let index_path = if path.ends_with("/index.json") {
            path.to_owned()
        } else if let Some((prefix, _)) = path.split_once("/.well-known/skills/") {
            format!("{prefix}/.well-known/skills/index.json")
        } else if path.ends_with("/.well-known/skills") {
            format!("{path}/index.json")
        } else {
            format!("{path}/.well-known/skills/index.json")
        };
        url.set_path(&index_path);
        let index = url.to_string();
        // A checked selector must remain valid after serialization, even when
        // expanding a site/prefix into its canonical well-known index URL.
        if index.len() > 1800 {
            return Err(invalid_url());
        }
        let base = index
            .strip_suffix("/index.json")
            .ok_or_else(invalid_url)?
            .to_owned();
        Ok(Self { index, base })
    }
    pub fn index_url(&self) -> &str {
        &self.index
    }
    pub fn base_url(&self) -> &str {
        &self.base
    }
}
impl TryFrom<String> for WellKnownIndex {
    type Error = Error;
    fn try_from(input: String) -> Result<Self> {
        Self::try_new(input)
    }
}
impl From<WellKnownIndex> for String {
    fn from(index: WellKnownIndex) -> String {
        index.index
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "SkillData")]
pub struct WellKnownSkill {
    index: WellKnownIndex,
    name: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SkillData {
    index: WellKnownIndex,
    name: String,
}
impl TryFrom<SkillData> for WellKnownSkill {
    type Error = Error;
    fn try_from(data: SkillData) -> Result<Self> {
        Self::try_new(data.index, data.name)
    }
}
impl WellKnownSkill {
    pub fn try_new(index: WellKnownIndex, name: impl Into<String>) -> Result<Self> {
        let name = name.into();
        if !kirin_core::valid_skill_name(&name) {
            return Err(Error::Invalid("well-known skill name".into()));
        }
        PackageSource::try_new("well-known", format!("well-known:{}/{}", index.base, name))?;
        Ok(Self { index, name })
    }
    pub fn index(&self) -> &WellKnownIndex {
        &self.index
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn source(&self) -> Result<PackageSource> {
        PackageSource::try_new(
            "well-known",
            format!("well-known:{}/{}", self.index.base, self.name),
        )
    }
    pub(super) fn file_url(&self, path: &str) -> Result<Url> {
        SkillPackage::check_path(path)?;
        Url::parse(&format!("{}/{}/{path}", self.index.base, self.name)).map_err(|_| invalid_url())
    }
}

pub(super) fn checked_url(input: &str) -> Result<Url> {
    if input.len() > 4096
        || input.contains('\\')
        || input
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(invalid_url());
    }
    let url = Url::parse(input).map_err(|_| invalid_url())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port_or_known_default().is_none_or(|p| p == 0)
    {
        return Err(invalid_url());
    }
    let host = url.host_str().ok_or_else(invalid_url)?;
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        if !super::transport::public_ip(ip) {
            return Err(invalid_url());
        }
    } else if !host.contains('.')
        || host.ends_with('.')
        || [".localhost", ".local", ".internal"]
            .iter()
            .any(|suffix| host.ends_with(suffix))
    {
        return Err(invalid_url());
    }
    Ok(url)
}
