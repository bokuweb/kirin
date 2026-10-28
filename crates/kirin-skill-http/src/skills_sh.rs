//! Direct skills.sh search; content retains its immutable GitHub origin.
use super::*;
use kirin_skill_github::{GitHubSkill, GitHubSkillRef};
use kirin_skill_index::IndexGitHub;
use serde_json::Value;

const PREFIXES: [&str; 4] = ["skills-sh/", "skills.sh/", "skils-sh/", "skils.sh/"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SkillsShSkill(String);
impl SkillsShSkill {
    pub fn try_new(input: impl AsRef<str>) -> Result<Self> {
        let raw = input.as_ref();
        let canonical = PREFIXES
            .iter()
            .find_map(|prefix| raw.strip_prefix(prefix))
            .unwrap_or(raw);
        Self::from_canonical(canonical)
    }
    fn from_canonical(canonical: &str) -> Result<Self> {
        let mut parts = canonical.splitn(3, '/');
        let owner = parts.next().ok_or_else(invalid)?;
        let repo = parts.next().ok_or_else(invalid)?;
        let path = parts.next().filter(|p| !p.is_empty()).ok_or_else(invalid)?;
        let address = GitHubSkillRef::try_new(format!("{owner}/{repo}"), path, None)?;
        // Every standard fallback must be representable before any network I/O.
        for prefix in ["skills/", ".agents/skills/", ".claude/skills/"] {
            GitHubSkillRef::try_new(address.repository(), format!("{prefix}{path}"), None)?;
        }
        Ok(Self(format!("{}/{path}", address.repository())))
    }
    pub fn repository(&self) -> &str {
        let second = self
            .0
            .match_indices('/')
            .nth(1)
            .expect("checked repository")
            .0;
        &self.0[..second]
    }
    pub fn path(&self) -> &str {
        &self.0[self.repository().len() + 1..]
    }
    pub fn identifier(&self) -> String {
        format!("skills-sh/{}", self.0)
    }
    fn candidates(&self) -> Vec<String> {
        ["", "skills/", ".agents/skills/", ".claude/skills/"]
            .iter()
            .map(|prefix| format!("{prefix}{}", self.path()))
            .collect()
    }
}
impl TryFrom<String> for SkillsShSkill {
    type Error = Error;
    fn try_from(value: String) -> Result<Self> {
        Self::try_new(value)
    }
}
impl From<SkillsShSkill> for String {
    fn from(value: SkillsShSkill) -> Self {
        value.identifier()
    }
}

/// Registry metadata grants no execution authority or publisher trust.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "EntryData")]
pub struct SkillsShEntry {
    address: SkillsShSkill,
    name: String,
    description: String,
    installs: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryData {
    address: SkillsShSkill,
    name: String,
    description: String,
    installs: Option<u64>,
}
impl TryFrom<EntryData> for SkillsShEntry {
    type Error = Error;
    fn try_from(data: EntryData) -> Result<Self> {
        Self::try_new(data.address, data.name, data.description, data.installs)
    }
}
impl SkillsShEntry {
    pub fn try_new(
        address: SkillsShSkill,
        name: String,
        description: String,
        installs: Option<u64>,
    ) -> Result<Self> {
        if name.trim().is_empty()
            || name.len() > 256
            || name.chars().any(char::is_control)
            || description.len() > 4096
            || description.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        Ok(Self {
            address,
            name,
            description,
            installs,
        })
    }
    pub fn address(&self) -> &SkillsShSkill {
        &self.address
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn installs(&self) -> Option<u64> {
        self.installs
    }
    fn from_remote(item: &Value) -> Result<Self> {
        let canonical = item
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| s.matches('/').count() >= 2)
            .map(str::to_owned)
            .or_else(|| {
                Some(format!(
                    "{}/{}",
                    item.get("source")?.as_str()?,
                    item.get("skillId")?.as_str()?
                ))
            })
            .ok_or_else(invalid)?;
        let address = SkillsShSkill::from_canonical(&canonical)?;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                address
                    .path()
                    .rsplit('/')
                    .next()
                    .expect("checked skill path")
            })
            .to_owned();
        let installs = item.get("installs").and_then(Value::as_u64);
        let mut description = format!("Indexed by skills.sh from {}", address.repository());
        if let Some(count) = installs {
            let digits = count.to_string();
            let formatted: String = digits
                .chars()
                .enumerate()
                .flat_map(|(i, c)| {
                    let comma = i > 0 && (digits.len() - i).is_multiple_of(3);
                    comma.then_some(',').into_iter().chain(std::iter::once(c))
                })
                .collect();
            description.push_str(&format!(" · {formatted} installs"));
        }
        Self::try_new(address, name, description, installs)
    }
}

pub struct SkillsShSource {
    pub(super) http: WellKnownSource,
    pub(super) base: Url,
}
impl SkillsShSource {
    pub fn try_new(deadline: Duration) -> Result<Self> {
        Ok(Self {
            http: WellKnownSource::try_new(deadline)?,
            base: Url::parse("https://skills.sh/").map_err(|_| invalid())?,
        })
    }
    /// Nonblank queries use the direct search API. Bulk sitemap discovery is separate.
    pub async fn search(
        &self,
        query: &str,
        limit: usize,
        cancel: CancellationToken,
    ) -> Result<Vec<SkillsShEntry>> {
        if query.trim().is_empty()
            || query.len() > 1024
            || query.chars().any(char::is_control)
            || !(1..=100).contains(&limit)
        {
            return Err(invalid());
        }
        self.http
            .run(cancel, async {
                let mut url = self.base.join("api/search").map_err(|_| invalid())?;
                url.query_pairs_mut()
                    .append_pair("q", query)
                    .append_pair("limit", &limit.to_string());
                let bytes = Transfer::new(&self.http).get(url, 2_000_000).await?;
                let data: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                let items = data
                    .get("skills")
                    .and_then(Value::as_array)
                    .filter(|rows| rows.len() <= 20_000)
                    .ok_or_else(invalid)?;
                // Match the reference's slice-before-filter ordering. A bad row cannot
                // create an unchecked entry or silently shift the registry's ranking.
                Ok(items
                    .iter()
                    .take(limit)
                    .filter_map(|item| SkillsShEntry::from_remote(item).ok())
                    .collect())
            })
            .await
    }
    /// Acquire for review. Only an absent manifest permits another candidate;
    /// corruption, transport failure and cancellation stop the operation.
    pub async fn fetch(
        &self,
        address: &SkillsShSkill,
        github: &dyn IndexGitHub,
        cancel: CancellationToken,
    ) -> Result<Option<SkillPackage>> {
        self.http
            .run(cancel.clone(), async {
                let root = github.resolve(address.repository(), cancel.clone()).await?;
                check_cancel(&cancel)?;
                if root.repository() != address.repository() || !root.path().is_empty() {
                    return Err(Error::Integrity);
                }
                let mut visited = BTreeSet::new();
                for path in address.candidates() {
                    let candidate = GitHubSkill::try_new(root.repository(), path, root.commit())?;
                    visited.insert(candidate.path().to_owned());
                    if let Some(package) = checked_fetch(github, &candidate, &cancel).await? {
                        return Ok(Some(package));
                    }
                }
                let slug = address
                    .path()
                    .rsplit('/')
                    .next()
                    .expect("checked skill path");
                let found = github.locate(&root, slug, cancel.clone()).await?;
                check_cancel(&cancel)?;
                if let Some(candidate) = found {
                    if candidate.repository() != root.repository()
                        || candidate.commit() != root.commit()
                    {
                        return Err(Error::Integrity);
                    }
                    if visited.insert(candidate.path().to_owned()) {
                        return checked_fetch(github, &candidate, &cancel).await;
                    }
                }
                Ok(None)
            })
            .await
    }
}
async fn checked_fetch(
    github: &dyn IndexGitHub,
    candidate: &GitHubSkill,
    cancel: &CancellationToken,
) -> Result<Option<SkillPackage>> {
    check_cancel(cancel)?;
    let package = github.fetch(candidate, cancel.clone()).await?;
    check_cancel(cancel)?;
    if let Some(package) = &package
        && (package.source() != &candidate.source()?
            || package.revision() != Some(candidate.commit()))
    {
        return Err(Error::Integrity);
    }
    Ok(package)
}
fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
fn invalid() -> Error {
    Error::Invalid("skills.sh identifier, query or metadata".into())
}
