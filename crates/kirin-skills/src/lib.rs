//! Agent Skills metadata discovery and explicit, integrity-checked activation.
use kirin_core::*;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Component, Path, PathBuf},
};
const SKILL_LIMIT: u64 = 24_000;
const REFERENCE_LIMIT: u64 = 32_000;
#[derive(Debug, Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
    #[serde(default)]
    compatibility: Option<String>,
    #[serde(default, rename = "allowed-tools")]
    allowed_tools: Option<String>,
}
#[derive(Debug, Clone)]
pub struct ParsedSkill {
    name: String,
    description: String,
    instructions: String,
    compatibility: Option<String>,
    allowed_tools: Vec<String>,
}
impl ParsedSkill {
    pub fn try_new(source: &str) -> Result<Self> {
        parse_skill(source)
    }
    pub fn compatibility(&self) -> Option<&str> {
        self.compatibility.as_deref()
    }
}
pub fn parse_skill(source: &str) -> Result<ParsedSkill> {
    if source.len() as u64 > SKILL_LIMIT {
        return Err(Error::Invalid("skill too large".into()));
    }
    let normalized = source.replace("\r\n", "\n");
    let rest = normalized
        .strip_prefix("---\n")
        .ok_or_else(|| Error::Invalid("skill frontmatter".into()))?;
    let (header, body) = rest
        .split_once("\n---\n")
        .ok_or_else(|| Error::Invalid("skill frontmatter".into()))?;
    let f: Frontmatter =
        serde_yaml::from_str(header).map_err(|_| Error::Invalid("skill YAML".into()))?;
    if f.name.is_empty()
        || f.name.len() > 64
        || f.name.starts_with('-')
        || f.name.ends_with('-')
        || f.name.contains("--")
        || !f
            .name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(Error::Invalid("skill name".into()));
    }
    if f.description.trim().is_empty()
        || f.description.chars().count() > 1024
        || f.compatibility
            .as_ref()
            .is_some_and(|c| c.trim().is_empty() || c.chars().count() > 500)
        || body.trim().is_empty()
    {
        return Err(Error::Invalid("skill metadata or instructions".into()));
    }
    let mut allowed_tools = f
        .allowed_tools
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if allowed_tools.iter().any(|t| !valid_tool_name(t)) {
        return Err(Error::Invalid("skill allowed-tools".into()));
    }
    allowed_tools.sort();
    allowed_tools.dedup();
    Ok(ParsedSkill {
        name: f.name,
        description: f.description.trim().into(),
        instructions: body.trim().into(),
        compatibility: f.compatibility,
        allowed_tools,
    })
}
#[derive(Clone)]
struct Reference {
    path: PathBuf,
    digest: String,
}
#[derive(Clone)]
struct Entry {
    info: SkillInfo,
    directory: PathBuf,
    source_digest: String,
    references: BTreeMap<String, Reference>,
}
#[derive(Default, Clone)]
pub struct SkillRegistry {
    entries: BTreeMap<String, Entry>,
}
fn bounded_file(path: &Path, root: &Path, limit: u64) -> Result<String> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.len() > limit
        || !fs::canonicalize(path)?.starts_with(root)
    {
        return Err(Error::Invalid("skill file boundary".into()));
    }
    let mut bytes = vec![];
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || fs::canonicalize(path)? != path {
        return Err(Error::Invalid("skill file changed or too large".into()));
    }
    String::from_utf8(bytes).map_err(|_| Error::Invalid("skill file UTF-8".into()))
}
fn references(
    dir: &Path,
    root: &Path,
    depth: usize,
    result: &mut BTreeMap<String, Reference>,
) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.file_type().is_symlink() || depth > 8 {
        return Err(Error::Invalid("reference directory".into()));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            return Err(Error::Invalid("symlinked reference".into()));
        }
        if meta.is_dir() {
            references(&path, root, depth + 1, result)?;
        } else if meta.is_file() {
            if result.len() >= 16 {
                return Err(Error::Invalid("too many skill references".into()));
            }
            let content = bounded_file(&path, root, REFERENCE_LIMIT)?;
            let name = path
                .strip_prefix(root)
                .map_err(|_| Error::Invalid("reference path".into()))?
                .to_str()
                .ok_or_else(|| Error::Invalid("reference path UTF-8".into()))?
                .replace('\\', "/");
            result.insert(
                name,
                Reference {
                    path,
                    digest: digest(content),
                },
            );
        }
    }
    Ok(())
}
impl SkillRegistry {
    pub fn discover(roots: &[PathBuf]) -> Result<Self> {
        let mut registry = Self::default();
        for root in roots {
            let root = fs::canonicalize(root)?;
            for entry in fs::read_dir(&root)? {
                let entry = entry?;
                let directory = entry.path();
                let meta = fs::symlink_metadata(&directory)?;
                if meta.file_type().is_symlink() {
                    return Err(Error::Invalid("symlinked skill".into()));
                }
                if !meta.is_dir() || !directory.join("SKILL.md").exists() {
                    continue;
                }
                let source = bounded_file(&directory.join("SKILL.md"), &directory, SKILL_LIMIT)?;
                let parsed = parse_skill(&source)?;
                if directory.file_name().and_then(|n| n.to_str()) != Some(&parsed.name) {
                    return Err(Error::Invalid("skill directory must match name".into()));
                }
                let mut refs = BTreeMap::new();
                references(&directory.join("references"), &directory, 0, &mut refs)?;
                let source_digest = digest(&source);
                let package_digest = digest(serde_json::to_vec(&(
                    &source_digest,
                    refs.iter()
                        .map(|(n, r)| (n, &r.digest))
                        .collect::<BTreeMap<_, _>>(),
                ))?);
                let info = SkillInfo::try_new(SkillInfoData {
                    name: parsed.name.clone(),
                    description: parsed.description,
                    digest: package_digest,
                })?;
                if registry
                    .entries
                    .insert(
                        parsed.name,
                        Entry {
                            info,
                            directory,
                            source_digest,
                            references: refs,
                        },
                    )
                    .is_some()
                {
                    return Err(Error::Invalid("duplicate skill name".into()));
                }
            }
        }
        Ok(registry)
    }
}
impl SkillSource for SkillRegistry {
    fn catalog(&self) -> Vec<SkillInfo> {
        self.entries.values().map(|e| e.info.clone()).collect()
    }
    fn activate(&self, name: &str) -> Result<ActiveSkill> {
        let e = self
            .entries
            .get(name)
            .ok_or_else(|| Error::Invalid("unknown skill".into()))?;
        let source = bounded_file(&e.directory.join("SKILL.md"), &e.directory, SKILL_LIMIT)?;
        if digest(&source) != e.source_digest {
            return Err(Error::Integrity);
        }
        for path in e.references.keys() {
            self.reference(name, path)?;
        }
        let parsed = parse_skill(&source)?;
        ActiveSkill::try_new(ActiveSkillData {
            info: e.info.clone(),
            instructions: parsed.instructions,
            allowed_tools: parsed.allowed_tools,
            references: e.references.keys().cloned().collect(),
        })
    }
    fn reference(&self, skill: &str, path: &str) -> Result<String> {
        if Path::new(path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(Error::Invalid("reference path traversal".into()));
        }
        let e = self
            .entries
            .get(skill)
            .ok_or_else(|| Error::Invalid("unknown skill".into()))?;
        let reference = e
            .references
            .get(path)
            .ok_or_else(|| Error::Invalid("unregistered reference".into()))?;
        // Recheck every ancestor so replacing a reference directory with a symlink
        // cannot redirect a later lazy read outside the registered package.
        let mut parent = reference.path.parent();
        while let Some(path) = parent {
            if path == e.directory {
                break;
            }
            if fs::symlink_metadata(path)?.file_type().is_symlink() {
                return Err(Error::Invalid("symlinked reference directory".into()));
            }
            parent = path.parent();
        }
        let source = bounded_file(&reference.path, &e.directory, REFERENCE_LIMIT)?;
        if digest(&source) != reference.digest {
            return Err(Error::Integrity);
        }
        Ok(source)
    }
}
