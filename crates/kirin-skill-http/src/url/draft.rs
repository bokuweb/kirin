//! Valid raw acquisitions; only explicit fallible finalization creates packages.
use super::*;
use serde_yaml::{Mapping, Value};
use std::{io::Read, path::Path};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "DraftData", into = "DraftData")]
pub struct UrlDraft {
    address: UrlSkill,
    files: BTreeMap<String, Vec<u8>>,
    missing: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftData {
    version: u8,
    address: UrlSkill,
    #[serde(deserialize_with = "unique_files")]
    files: BTreeMap<String, Vec<u8>>,
    missing: Vec<String>,
}

impl TryFrom<DraftData> for UrlDraft {
    type Error = Error;
    fn try_from(data: DraftData) -> Result<Self> {
        if data.version != 1 {
            return Err(Error::Invalid("URL draft version".into()));
        }
        Self::try_new(data.address, data.files, data.missing)
    }
}
impl From<UrlDraft> for DraftData {
    fn from(value: UrlDraft) -> Self {
        Self {
            version: 1,
            address: value.address,
            files: value.files,
            missing: value.missing,
        }
    }
}

impl UrlDraft {
    /// Read only bounded regular JSON files and revalidate all draft invariants.
    pub fn read_json(path: impl AsRef<Path>) -> Result<Self> {
        const LIMIT: u64 = 8_100_000;
        let path = path.as_ref();
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > LIMIT {
            return Err(Error::Integrity);
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(Error::Integrity);
        }
        serde_json::from_slice(&bytes).map_err(Error::from)
    }
    pub fn try_new(
        address: UrlSkill,
        files: BTreeMap<String, Vec<u8>>,
        missing: Vec<String>,
    ) -> Result<Self> {
        let text = files
            .get("SKILL.md")
            .and_then(|b| std::str::from_utf8(b).ok())
            .filter(|s| !s.trim().is_empty() && s.len() <= 24_000)
            .ok_or_else(|| Error::Invalid("URL draft instructions".into()))?;
        let expected = support::paths(text)?.into_iter().collect::<BTreeSet<_>>();
        let mut layout = files.clone();
        for path in &missing {
            if layout.insert(path.clone(), vec![]).is_some() {
                return Err(Error::Invalid("duplicate URL draft member".into()));
            }
        }
        let actual = layout
            .keys()
            .filter(|p| p.as_str() != "SKILL.md")
            .cloned()
            .collect::<BTreeSet<_>>();
        if expected != actual {
            return Err(Error::Invalid("URL draft reference membership".into()));
        }
        SkillPackage::check_file_layout(&layout)?;
        Ok(Self {
            address,
            files,
            missing,
        })
    }
    pub fn address(&self) -> &UrlSkill {
        &self.address
    }
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }
    pub fn missing(&self) -> &[String] {
        &self.missing
    }

    /// Prefer declared metadata, then a useful URL slug. Never suggest generic filenames.
    pub fn suggested_name(&self) -> Option<String> {
        let text = std::str::from_utf8(&self.files["SKILL.md"]).ok()?;
        if let Ok((metadata, _)) = document(text)
            && let Some(name) = metadata
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| usable_name(s))
        {
            return Some(name.into());
        }
        let url = self.address.parsed().ok()?;
        let parts = url
            .path()
            .split('/')
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>();
        let last = parts.last()?;
        let candidate = if last.eq_ignore_ascii_case("SKILL.md") && parts.len() >= 2 {
            parts[parts.len() - 2]
        } else {
            last.get(..last.len().checked_sub(3)?)?
        };
        usable_name(candidate).then(|| candidate.to_owned())
    }

    /// Offline transformation. Raw bytes remain available for review; approval applies only
    /// to the resulting package digest. Unknown YAML fields and instruction body are retained.
    pub fn finalize(&self, name: Option<&str>, description: Option<&str>) -> Result<UrlFetch> {
        let suggested = self.suggested_name();
        let name = name
            .or(suggested.as_deref())
            .filter(|s| usable_name(s))
            .ok_or_else(|| Error::Invalid("URL skill requires an explicit valid name".into()))?;
        let text = std::str::from_utf8(&self.files["SKILL.md"]).map_err(|_| Error::Integrity)?;
        if description.is_none() && ParsedSkill::try_new(text).is_ok_and(|p| p.name() == name) {
            return UrlFetch::try_new(
                SkillPackage::try_new(self.address.source()?, self.files.clone())?,
                self.missing.clone(),
            );
        }
        let (mut metadata, body) = document(text)?;
        metadata.insert(Value::String("name".into()), Value::String(name.into()));
        if let Some(description) = description {
            metadata.insert(
                Value::String("description".into()),
                Value::String(description.into()),
            );
        } else if !metadata.contains_key("description") {
            metadata.insert(
                Value::String("description".into()),
                Value::String("Imported Markdown instructions.".into()),
            );
        }
        let header = serde_yaml::to_string(&metadata)
            .map_err(|_| Error::Invalid("URL skill YAML".into()))?;
        let root = format!("---\n{header}---\n{body}").into_bytes();
        let mut files = self.files.clone();
        files.insert("SKILL.md".into(), root);
        UrlFetch::try_new(
            SkillPackage::try_new(self.address.source()?, files)?,
            self.missing.clone(),
        )
    }
}

fn usable_name(name: &str) -> bool {
    name.len() <= 64
        && name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        && !matches!(name, "skill" | "readme" | "index" | "unnamed-skill")
}

fn document(text: &str) -> Result<(Mapping, &str)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(first) = text
        .split_inclusive('\n')
        .next()
        .filter(|s| s.trim_end() == "---")
    else {
        return Ok((Mapping::new(), text));
    };
    let mut offset = first.len();
    for line in text[offset..].split_inclusive('\n') {
        if line.trim_end() == "---" {
            let header = &text[first.len()..offset];
            let parsed: Value = serde_yaml::from_str(header)
                .map_err(|_| Error::Invalid("URL skill YAML".into()))?;
            let metadata = match parsed {
                Value::Mapping(mapping) => mapping,
                Value::Null => Mapping::new(),
                _ => return Err(Error::Invalid("URL skill YAML mapping".into())),
            };
            return Ok((metadata, &text[offset + line.len()..]));
        }
        offset += line.len();
    }
    Err(Error::Invalid("URL skill frontmatter delimiter".into()))
}

fn unique_files<'de, D: serde::de::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, Vec<u8>>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = BTreeMap<String, Vec<u8>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most 128 unique files")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut access: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut files = BTreeMap::new();
            while let Some((key, value)) = access.next_entry()? {
                if files.len() >= 128 || files.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom(
                        "duplicate URL draft file or file count",
                    ));
                }
            }
            Ok(files)
        }
    }
    deserializer.deserialize_map(Visitor)
}
