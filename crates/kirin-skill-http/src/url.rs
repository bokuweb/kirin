//! Direct Markdown URLs, exact referenced support files, and checked previews.
use super::*;
use kirin_skills::ParsedSkill;

mod draft;
mod support;
pub use draft::UrlDraft;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UrlSkill(String);
impl UrlSkill {
    pub fn try_new(input: impl AsRef<str>) -> Result<Self> {
        let url = address::checked_url(input.as_ref())?;
        if !url.path().to_ascii_lowercase().ends_with(".md")
            || url.path().contains("/.well-known/skills/")
        {
            return Err(Error::Invalid("direct skill Markdown URL".into()));
        }
        let canonical = url.to_string();
        PackageSource::try_new("url", &canonical)?;
        Ok(Self(canonical))
    }
    pub fn url(&self) -> &str {
        &self.0
    }
    fn source(&self) -> Result<PackageSource> {
        PackageSource::try_new("url", &self.0)
    }
    fn parsed(&self) -> Result<Url> {
        Url::parse(&self.0).map_err(|_| Error::Integrity)
    }
    fn support_url(&self, path: &str) -> Result<Url> {
        SkillPackage::check_path(path)?;
        let url = self.parsed()?.join(path).map_err(|_| Error::Integrity)?;
        if url.origin() != self.parsed()?.origin() {
            return Err(Error::Integrity);
        }
        address::checked_url(url.as_str())
    }
}
impl TryFrom<String> for UrlSkill {
    type Error = Error;
    fn try_from(value: String) -> Result<Self> {
        Self::try_new(value)
    }
}
impl From<UrlSkill> for String {
    fn from(value: UrlSkill) -> String {
        value.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "EntryData")]
pub struct UrlEntry {
    address: UrlSkill,
    name: String,
    description: String,
    support_paths: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryData {
    address: UrlSkill,
    name: String,
    description: String,
    support_paths: Vec<String>,
}
impl TryFrom<EntryData> for UrlEntry {
    type Error = Error;
    fn try_from(value: EntryData) -> Result<Self> {
        Self::try_new(
            value.address,
            value.name,
            value.description,
            value.support_paths,
        )
    }
}
impl UrlEntry {
    pub fn try_new(
        address: UrlSkill,
        name: String,
        description: String,
        support_paths: Vec<String>,
    ) -> Result<Self> {
        let root = format!(
            "---\nname: {}\ndescription: {}\n---\nPreview",
            serde_json::to_string(&name)?,
            serde_json::to_string(&description)?
        )
        .into_bytes();
        check_manifest(address.source()?, root, &support_paths)?;
        Ok(Self {
            address,
            name,
            description,
            support_paths,
        })
    }
    pub fn address(&self) -> &UrlSkill {
        &self.address
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
    }
    pub fn support_paths(&self) -> &[String] {
        &self.support_paths
    }
}

/// Missing support files are explicit. A missing instruction body is always fatal.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "FetchData")]
pub struct UrlFetch {
    package: SkillPackage,
    missing: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchData {
    package: SkillPackage,
    missing: Vec<String>,
}
impl TryFrom<FetchData> for UrlFetch {
    type Error = Error;
    fn try_from(value: FetchData) -> Result<Self> {
        Self::try_new(value.package, value.missing)
    }
}
impl UrlFetch {
    pub fn try_new(package: SkillPackage, missing: Vec<String>) -> Result<Self> {
        if package.source().provider() != "url" {
            return Err(Error::Invalid("direct skill source".into()));
        }
        UrlSkill::try_new(package.source().identifier())?;
        let mut placeholders = package.files().clone();
        for path in &missing {
            SkillPackage::check_path(path)?;
            if placeholders.insert(path.clone(), vec![]).is_some() {
                return Err(Error::Invalid("duplicate direct skill path".into()));
            }
        }
        SkillPackage::try_new(package.source().clone(), placeholders)?;
        Ok(Self { package, missing })
    }
    pub fn package(&self) -> &SkillPackage {
        &self.package
    }
    pub fn missing(&self) -> &[String] {
        &self.missing
    }
    pub fn into_package(self) -> SkillPackage {
        self.package
    }
}

pub struct UrlSource {
    pub(super) http: WellKnownSource,
}
impl UrlSource {
    pub fn try_new(deadline: Duration) -> Result<Self> {
        Ok(Self {
            http: WellKnownSource::try_new(deadline)?,
        })
    }
    pub async fn inspect(&self, address: &UrlSkill, cancel: CancellationToken) -> Result<UrlEntry> {
        self.run(cancel, async {
            self.load(address, &mut Transfer::new(&self.http))
                .await
                .map(|(_, entry)| entry)
        })
        .await
    }
    pub async fn fetch(&self, address: &UrlSkill, cancel: CancellationToken) -> Result<UrlFetch> {
        self.run(cancel, async {
            let mut transfer = Transfer::new(&self.http);
            let (root, entry) = self.load(address, &mut transfer).await?;
            let (files, missing) = self
                .download_support(
                    address,
                    root.files().clone(),
                    entry.support_paths(),
                    &mut transfer,
                )
                .await?;
            UrlFetch::try_new(SkillPackage::try_new(address.source()?, files)?, missing)
        })
        .await
    }
    /// Acquire bounded raw instructions and referenced files without inventing an installable name.
    pub async fn fetch_draft(
        &self,
        address: &UrlSkill,
        cancel: CancellationToken,
    ) -> Result<UrlDraft> {
        self.run(cancel, async {
            let mut transfer = Transfer::new(&self.http);
            let bytes = transfer.get(address.parsed()?, 24_000).await?;
            let text = std::str::from_utf8(&bytes).map_err(|_| Error::Integrity)?;
            let paths = support::paths(text)?;
            let files = BTreeMap::from([("SKILL.md".into(), bytes)]);
            // Check the entire advertised layout before any support request.
            UrlDraft::try_new(address.clone(), files.clone(), paths.clone())?;
            let (files, missing) = self
                .download_support(address, files, &paths, &mut transfer)
                .await?;
            UrlDraft::try_new(address.clone(), files, missing)
        })
        .await
    }
    async fn download_support(
        &self,
        address: &UrlSkill,
        mut files: BTreeMap<String, Vec<u8>>,
        paths: &[String],
        transfer: &mut Transfer<'_>,
    ) -> Result<(BTreeMap<String, Vec<u8>>, Vec<String>)> {
        let mut total = files["SKILL.md"].len();
        let mut missing = Vec::new();
        for path in paths {
            let limit = if path.starts_with("references/") {
                32_000
            } else {
                1_000_000
            };
            match transfer
                .get_optional(address.support_url(path)?, limit.min(2_000_000 - total))
                .await?
            {
                Some(bytes) => {
                    total += bytes.len();
                    files.insert(path.clone(), bytes);
                }
                None => missing.push(path.clone()),
            }
        }
        Ok((files, missing))
    }
    async fn load(
        &self,
        address: &UrlSkill,
        transfer: &mut Transfer<'_>,
    ) -> Result<(SkillPackage, UrlEntry)> {
        let bytes = transfer.get(address.parsed()?, 24_000).await?;
        let package = SkillPackage::try_new(
            address.source()?,
            BTreeMap::from([("SKILL.md".into(), bytes)]),
        )?;
        let text =
            std::str::from_utf8(&package.files()["SKILL.md"]).map_err(|_| Error::Integrity)?;
        let parsed = ParsedSkill::try_new(text)?;
        let paths = support::paths(text)?;
        let entry = UrlEntry::try_new(
            address.clone(),
            parsed.name().into(),
            parsed.description().into(),
            paths,
        )?;
        Ok((package, entry))
    }
    async fn run<T>(
        &self,
        cancel: CancellationToken,
        operation: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.http.deadline, operation) => result.map_err(|_| Error::Adapter("URL skill acquisition deadline".into()))?,
        }
    }
}

fn check_manifest(source: PackageSource, root: Vec<u8>, paths: &[String]) -> Result<()> {
    let mut files = BTreeMap::from([("SKILL.md".into(), root)]);
    for path in paths {
        SkillPackage::check_path(path)?;
        if files.insert(path.clone(), vec![]).is_some() {
            return Err(Error::Invalid("duplicate direct skill path".into()));
        }
    }
    SkillPackage::try_new(source, files).map(|_| ())
}

#[cfg(test)]
#[path = "url/draft_tests.rs"]
mod draft_tests;
