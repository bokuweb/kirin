//! Agent Skills metadata discovery and explicit, integrity-checked activation.
mod discovery;
mod filesystem;
mod providers;
mod roots;
mod watching;
mod work;
pub use discovery::{SkillDirectory, SkillDiscovery, SkillDiscoveryData};
pub use filesystem::{SkillFilesystem, SkillFilesystemRegistration};
use kirin_core::*;
pub use kirin_core::{SkillCommand, SkillSelection};
pub use providers::*;
use roots::SkillRoot;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::{Arc, RwLock},
};
pub use watching::{SkillWatch, SkillWatchBackend, SkillWatchOptions, SkillWatchStatus};
const SKILL_LIMIT: u64 = 24_000;
const REFERENCE_LIMIT: u64 = 32_000;
#[derive(Debug, Deserialize)]
struct Frontmatter {
    #[serde(default, rename = "display-name")]
    display_name: Option<String>,
    name: String,
    description: String,
    #[serde(default)]
    compatibility: Option<String>,
    #[serde(default, rename = "allowed-tools")]
    allowed_tools: Option<String>,
    #[serde(
        default,
        rename = "disable-model-invocation",
        deserialize_with = "invocation_bool"
    )]
    disable_model_invocation: bool,
    #[serde(
        default = "permit",
        rename = "user-invocable",
        deserialize_with = "invocation_bool"
    )]
    user_invocable: bool,
}
fn permit() -> bool {
    true
}
fn invocation_bool<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<bool, D::Error> {
    let value = serde_yaml::Value::deserialize(deserializer)?;
    match value {
        serde_yaml::Value::Bool(value) => Ok(value),
        serde_yaml::Value::Number(value) if value.as_i64() == Some(0) => Ok(false),
        serde_yaml::Value::Number(value) if value.as_i64() == Some(1) => Ok(true),
        serde_yaml::Value::String(value) => match value.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Ok(true),
            "false" | "no" | "off" | "0" => Ok(false),
            _ => Err(serde::de::Error::custom("invalid invocation boolean")),
        },
        _ => Err(serde::de::Error::custom("invalid invocation boolean")),
    }
}
#[derive(Debug, Clone)]
pub struct ParsedSkill {
    display_name: Option<String>,
    name: String,
    description: String,
    instructions: String,
    compatibility: Option<String>,
    allowed_tools: Vec<String>,
    model_invocable: bool,
    user_invocable: bool,
}
impl ParsedSkill {
    pub fn try_new(source: &str) -> Result<Self> {
        parse_skill(source)
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn description(&self) -> &str {
        &self.description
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
    if f.display_name
        .as_ref()
        .is_some_and(|name| SkillCommand::slugify_display_name(name).is_err())
        || f.description.trim().is_empty()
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
        display_name: f.display_name,
        name: f.name,
        description: f.description.trim().into(),
        instructions: body.trim().into(),
        compatibility: f.compatibility,
        allowed_tools,
        model_invocable: !f.disable_model_invocation,
        user_invocable: f.user_invocable,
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
    instruction_file: PathBuf,
    source_digest: String,
    references: BTreeMap<String, Reference>,
}
impl Entry {
    /// Both filesystem layouts cross the same validation boundary before an
    /// entry can be published. Flat filenames do not determine the skill name.
    fn try_new(instruction_file: PathBuf, directory: PathBuf, bundled: bool) -> Result<Self> {
        let source = bounded_file(&instruction_file, &directory, SKILL_LIMIT)?;
        let parsed = parse_skill(&source)?;
        if bundled && directory.file_name().and_then(|n| n.to_str()) != Some(&parsed.name) {
            return Err(Error::Invalid("skill directory must match name".into()));
        }
        let mut refs = BTreeMap::new();
        references(&directory.join("references"), &directory, 0, &mut refs)?;
        let source_digest = digest(&source);
        let mut package_digest = digest(serde_json::to_vec(&(
            &source_digest,
            refs.iter()
                .map(|(n, r)| (n, &r.digest))
                .collect::<BTreeMap<_, _>>(),
        ))?);
        // Resource-base expansion changes the effective body when a package moves.
        // Keep source-only identity for packages that do not observe their location.
        if parsed.instructions.contains("${KIRIN_SKILL_DIR}")
            || parsed.instructions.contains("${HERMES_SKILL_DIR}")
        {
            package_digest = digest(serde_json::to_vec(&(&package_digest, &directory))?);
        }
        let info = SkillInfo::try_new(SkillInfoData {
            display_name: parsed.display_name,
            name: parsed.name,
            description: parsed.description,
            digest: package_digest,
            model_invocable: parsed.model_invocable,
            user_invocable: parsed.user_invocable,
        })?;
        Ok(Self {
            info,
            directory,
            instruction_file,
            source_digest,
            references: refs,
        })
    }
}
#[derive(Default)]
struct RegistryState {
    entries: BTreeMap<String, Entry>,
    revision: u64,
}
#[derive(Default, Clone)]
pub struct SkillRegistry {
    roots: Vec<SkillRoot>,
    state: Arc<RwLock<RegistryState>>,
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
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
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
    /// Discover direct `.md` files and `<name>/SKILL.md` bundles. Flat files
    /// use frontmatter names and the root's references; bundles use their own.
    /// Every eligible file must validate and names must be unique across roots.
    pub fn discover(roots: &[PathBuf]) -> Result<Self> {
        Self::discover_with_optional(roots, &[])
    }
    /// Required roots must exist. Optional roots may be absent and contribute an
    /// empty catalog until created, including after later removal. Existing
    /// malformed packages and filesystem errors still reject the entire scan.
    /// Paths are resolved once; later symlink redirection is rejected.
    pub fn discover_with_optional(required: &[PathBuf], optional: &[PathBuf]) -> Result<Self> {
        Self::discover_configured(required, optional, false)
    }
    fn discover_configured(
        required: &[PathBuf],
        optional: &[PathBuf],
        skip_system: bool,
    ) -> Result<Self> {
        let registry = Self {
            roots: required
                .iter()
                .map(|path| SkillRoot::try_new(path, false, skip_system))
                .chain(
                    optional
                        .iter()
                        .map(|path| SkillRoot::try_new(path, true, skip_system)),
                )
                .collect::<Result<_>>()?,
            ..Self::default()
        };
        registry.reload()?;
        Ok(registry)
    }
    fn scan(roots: &[SkillRoot]) -> Result<BTreeMap<String, Entry>> {
        let mut entries = BTreeMap::new();
        for root in roots {
            let Some(directory) = root.directory()? else {
                continue;
            };
            for entry in fs::read_dir(directory)? {
                let entry = entry?;
                if root.skips_system() && entry.file_name() == ".system" {
                    continue;
                }
                let path = entry.path();
                let meta = fs::symlink_metadata(&path)?;
                if meta.file_type().is_symlink() {
                    return Err(Error::Invalid("symlinked skill".into()));
                }
                let skill = if meta.is_dir() {
                    let instruction_file = path.join("SKILL.md");
                    // `exists` follows links and would silently skip dangling
                    // links or suppress metadata errors as an absent skill.
                    match fs::symlink_metadata(&instruction_file) {
                        Ok(_) => Entry::try_new(instruction_file, path, true)?,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error.into()),
                    }
                } else if meta.is_file() && path.extension().is_some_and(|ext| ext == "md") {
                    Entry::try_new(path, directory.to_owned(), false)?
                } else {
                    continue;
                };
                if entries.insert(skill.info.name.clone(), skill).is_some() {
                    return Err(Error::Invalid("duplicate skill name".into()));
                }
            }
        }
        Ok(entries)
    }
    /// Publish a complete validated snapshot; failed scans retain the prior revision.
    pub fn reload(&self) -> Result<u64> {
        // Serialize scanning as well as publication so an older concurrent scan
        // cannot overwrite a newer observation.
        let mut state = self.state.write().map_err(|_| Error::Integrity)?;
        let entries = Self::scan(&self.roots)?;
        let changed = state.entries.len() != entries.len()
            || entries.iter().any(|(name, e)| {
                state.entries.get(name).is_none_or(|old| {
                    old.info != e.info
                        || old.directory != e.directory
                        || old.instruction_file != e.instruction_file
                })
            });
        if changed {
            let revision = state.revision.checked_add(1).ok_or(Error::Integrity)?;
            *state = RegistryState { entries, revision };
        }
        Ok(state.revision)
    }
    pub fn revision(&self) -> Result<u64> {
        Ok(self.state.read().map_err(|_| Error::Integrity)?.revision)
    }
    fn entry(&self, name: &str) -> Result<Entry> {
        self.state
            .read()
            .map_err(|_| Error::Integrity)?
            .entries
            .get(name)
            .cloned()
            .ok_or_else(|| Error::Invalid("unknown skill".into()))
    }
}
impl SkillSource for SkillRegistry {
    fn refresh(&self) -> Result<()> {
        self.reload().map(|_| ())
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .values()
            .map(|e| e.info.clone())
            .collect()
    }
    fn activate(&self, name: &str) -> Result<ActiveSkill> {
        let e = self.entry(name)?;
        let source = bounded_file(&e.instruction_file, &e.directory, SKILL_LIMIT)?;
        if digest(&source) != e.source_digest {
            return Err(Error::Integrity);
        }
        for path in e.references.keys() {
            checked_reference(&e, path)?;
        }
        let parsed = parse_skill(&source)?;
        ActiveSkill::try_new(ActiveSkillData {
            info: e.info.clone(),
            instructions: parsed.instructions,
            resource_directory: Some(
                e.directory
                    .to_str()
                    .ok_or_else(|| Error::Invalid("skill directory UTF-8".into()))?
                    .to_owned(),
            ),
            allowed_tools: parsed.allowed_tools,
            references: e.references.keys().cloned().collect(),
        })
    }
    fn reference(&self, skill: &str, path: &str) -> Result<String> {
        checked_reference(&self.entry(skill)?, path)
    }
    fn reference_at(&self, skill: &str, path: &str, expected_digest: &str) -> Result<String> {
        let entry = self.entry(skill)?;
        if entry.info.digest != expected_digest {
            return Err(Error::Integrity);
        }
        checked_reference(&entry, path)
    }
}
fn checked_reference(e: &Entry, path: &str) -> Result<String> {
    if Path::new(path)
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(Error::Invalid("reference path traversal".into()));
    }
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
