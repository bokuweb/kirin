use kirin_core::{Error, Result, digest, valid_skill_name};
use kirin_skills::ParsedSkill;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
};

pub(crate) const JSON_LIMIT: u64 = 8_100_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "SourceData", into = "SourceData")]
pub struct PackageSource {
    provider: String,
    identifier: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceData {
    provider: String,
    identifier: String,
}
impl PackageSource {
    /// Declared origin, not a trust or publisher authentication assertion.
    pub fn try_new(provider: impl Into<String>, identifier: impl Into<String>) -> Result<Self> {
        let provider = provider.into();
        let identifier = identifier.into();
        if !valid_skill_name(&provider)
            || identifier.trim() != identifier
            || identifier.is_empty()
            || identifier.len() > 2048
            || identifier.chars().any(char::is_control)
        {
            return Err(Error::Invalid("skill package source".into()));
        }
        Ok(Self {
            provider,
            identifier,
        })
    }
    pub fn provider(&self) -> &str {
        &self.provider
    }
    pub fn identifier(&self) -> &str {
        &self.identifier
    }
}
impl TryFrom<SourceData> for PackageSource {
    type Error = Error;
    fn try_from(value: SourceData) -> Result<Self> {
        Self::try_new(value.provider, value.identifier)
    }
}
impl From<PackageSource> for SourceData {
    fn from(value: PackageSource) -> Self {
        Self {
            provider: value.provider,
            identifier: value.identifier,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "PackageData", into = "PackageData")]
pub struct SkillPackage {
    source: PackageSource,
    files: BTreeMap<String, Vec<u8>>,
    name: String,
    digest: String,
    revision: Option<String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageData {
    version: u8,
    source: PackageSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    #[serde(deserialize_with = "crate::unique_map")]
    files: BTreeMap<String, Vec<u8>>,
}
impl SkillPackage {
    /// Validate a portable package-relative path before acquisition or staging.
    pub fn check_path(path: &str) -> Result<()> {
        checked_path(path).map(|_| ())
    }
    /// Bind an opaque immutable source revision to the origin and exact bytes.
    /// A revision label alone is not authenticated publisher identity.
    pub fn try_new_at_revision(
        source: PackageSource,
        files: BTreeMap<String, Vec<u8>>,
        revision: impl Into<String>,
    ) -> Result<Self> {
        let revision = revision.into();
        if revision.is_empty()
            || revision.len() > 128
            || !revision
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err(Error::Invalid("skill package source revision".into()));
        }
        let mut package = Self::try_new(source, files)?;
        let mut encoded = b"kirin-skill-package-v2\0".to_vec();
        encoded.extend_from_slice(package.digest.as_bytes());
        encoded.extend_from_slice(&(revision.len() as u64).to_be_bytes());
        encoded.extend_from_slice(revision.as_bytes());
        package.digest = digest(encoded);
        package.revision = Some(revision);
        Ok(package)
    }
    pub fn revision(&self) -> Option<&str> {
        self.revision.as_deref()
    }
    /// Check bounded portable file paths and bytes, independently of skill metadata.
    /// This does not create an installable package.
    pub fn check_file_layout(files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
        if files.is_empty()
            || files.len() > 128
            || files
                .values()
                .try_fold(0usize, |total, bytes| total.checked_add(bytes.len()))
                .is_none_or(|total| total > 2_000_000)
        {
            return Err(Error::Invalid("skill package size or file count".into()));
        }
        let mut spellings = BTreeMap::new();
        let names: BTreeSet<_> = files.keys().map(|p| p.to_ascii_lowercase()).collect();
        if names.len() != files.len() {
            return Err(Error::Invalid("case-colliding package files".into()));
        }
        let mut reference_count = 0;
        for (path, bytes) in files {
            let parts = checked_path(path)?;
            if bytes.len() > 1_000_000 {
                return Err(Error::Invalid("package file too large".into()));
            }
            for depth in 1..=parts.len() {
                let prefix = parts[..depth].join("/");
                if depth < parts.len() && names.contains(&prefix.to_ascii_lowercase()) {
                    return Err(Error::Invalid("package file/directory collision".into()));
                }
                if spellings
                    .insert(prefix.to_ascii_lowercase(), prefix.clone())
                    .is_some_and(|old| old != prefix)
                {
                    return Err(Error::Invalid("case-colliding package directories".into()));
                }
            }
            if parts[0].eq_ignore_ascii_case("references") {
                reference_count += 1;
                if parts[0] != "references"
                    || parts.len() < 2
                    || parts.len() > 10
                    || reference_count > 16
                    || bytes.len() > 32_000
                    || std::str::from_utf8(bytes).is_err()
                {
                    return Err(Error::Invalid("skill package references".into()));
                }
            }
        }
        Ok(())
    }
    pub fn try_new(source: PackageSource, files: BTreeMap<String, Vec<u8>>) -> Result<Self> {
        Self::check_file_layout(&files)?;
        let instructions = files
            .get("SKILL.md")
            .and_then(|b| std::str::from_utf8(b).ok())
            .ok_or_else(|| Error::Invalid("package requires UTF-8 SKILL.md".into()))?;
        let name = ParsedSkill::try_new(instructions)?.name().to_owned();
        let mut encoded = b"kirin-skill-package-v1\0".to_vec();
        fn frame(encoded: &mut Vec<u8>, bytes: &[u8]) {
            encoded.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
            encoded.extend_from_slice(bytes);
        }
        frame(&mut encoded, source.provider.as_bytes());
        frame(&mut encoded, source.identifier.as_bytes());
        for (path, bytes) in &files {
            frame(&mut encoded, path.as_bytes());
            frame(&mut encoded, bytes);
        }
        let digest = digest(encoded);
        Ok(Self {
            source,
            files,
            name,
            digest,
            revision: None,
        })
    }
    pub fn read_json(path: impl AsRef<Path>) -> Result<Self> {
        serde_json::from_slice(&read_bounded(path.as_ref(), JSON_LIMIT)?).map_err(Error::from)
    }
    /// Copy only bounded regular files; directory links are never traversed.
    pub fn read_directory(source: PackageSource, directory: impl AsRef<Path>) -> Result<Self> {
        let directory = directory.as_ref();
        let metadata = std::fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(Error::Integrity);
        }
        let mut files = BTreeMap::new();
        let mut entries = 0;
        collect(
            &std::fs::canonicalize(directory)?,
            "",
            &mut files,
            &mut entries,
        )?;
        Self::try_new(source, files)
    }
    pub fn source(&self) -> &PackageSource {
        &self.source
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn digest(&self) -> String {
        self.digest.clone()
    }
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }
}
impl TryFrom<PackageData> for SkillPackage {
    type Error = Error;
    fn try_from(value: PackageData) -> Result<Self> {
        match (value.version, value.revision) {
            (1, None) => Self::try_new(value.source, value.files),
            (2, Some(revision)) => Self::try_new_at_revision(value.source, value.files, revision),
            _ => Err(Error::Invalid(
                "skill package format version/revision".into(),
            )),
        }
    }
}
impl From<SkillPackage> for PackageData {
    fn from(value: SkillPackage) -> Self {
        Self {
            version: if value.revision.is_some() { 2 } else { 1 },
            source: value.source,
            files: value.files,
            revision: value.revision,
        }
    }
}

/// Host's explicit approval of these exact origin and file bytes. This is not
/// a malware verdict. It cannot be deserialized from an untrusted bundle.
#[derive(Debug, Clone)]
pub struct ReviewedPackage {
    package: SkillPackage,
}
impl ReviewedPackage {
    pub fn try_new(package: SkillPackage, approved_digest: &str) -> Result<Self> {
        if package.digest != approved_digest {
            return Err(Error::Invalid("package approval digest mismatch".into()));
        }
        Ok(Self { package })
    }
    pub fn package(&self) -> &SkillPackage {
        &self.package
    }
}

pub(crate) fn checked_path(path: &str) -> Result<Vec<&str>> {
    let parts: Vec<_> = path.split('/').collect();
    if path.len() > 240
        || parts.len() > 16
        || parts.iter().any(|part| {
            let base = part.split('.').next().unwrap_or("").to_ascii_uppercase();
            part.is_empty()
                || *part == "."
                || *part == ".."
                || part.ends_with('.')
                || !part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
                || matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || (base.len() == 4
                    && (base.starts_with("COM") || base.starts_with("LPT"))
                    && matches!(base.as_bytes()[3], b'1'..=b'9'))
        })
    {
        return Err(Error::Invalid("skill package relative path".into()));
    }
    Ok(parts)
}
pub(crate) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > limit {
        return Err(Error::Integrity);
    }
    let mut bytes = vec![];
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Integrity);
    }
    Ok(bytes)
}

fn collect(
    directory: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    entries: &mut usize,
) -> Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        *entries += 1;
        if *entries > 256 {
            return Err(Error::Invalid("package directory entry limit".into()));
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| Error::Invalid("package filename UTF-8".into()))?;
        let relative = format!("{prefix}{name}");
        checked_path(&relative)?;
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if metadata.file_type().is_symlink() {
            return Err(Error::Integrity);
        }
        if metadata.is_dir() {
            collect(&entry.path(), &format!("{relative}/"), files, entries)?;
        } else {
            let bytes = read_bounded(&entry.path(), 1_000_000)?;
            if files.len() >= 128
                || files.values().map(Vec::len).sum::<usize>() + bytes.len() > 2_000_000
            {
                return Err(Error::Invalid("skill package size or file count".into()));
            }
            files.insert(relative, bytes);
        }
    }
    Ok(())
}
