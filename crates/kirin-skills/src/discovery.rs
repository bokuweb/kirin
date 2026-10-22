//! Host-owned ranked filesystem discovery. Environment variables belong to the
//! host; callers provide explicit paths and capture a plan for each lookup cwd.
use crate::{SkillLookup, SkillRegistry};
use kirin_core::{Error, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Unvalidated input. Relative paths are resolved against `cwd`, never against
/// a later process working directory. Unspecified homes omit their user roots.
#[derive(Clone)]
pub struct SkillDiscoveryData {
    pub cwd: PathBuf,
    pub required_roots: Vec<PathBuf>,
    pub optional_roots: Vec<PathBuf>,
    pub include_default_roots: bool,
    pub kirin_home: Option<PathBuf>,
    pub agents_home: Option<PathBuf>,
    /// An explicitly supplied bundle is retained even when defaults are off.
    pub bundled_root: Option<PathBuf>,
}

/// One independently validated source. Duplicates within a source are errors;
/// use `SkillLayers` to resolve names across these ranked sources.
pub struct SkillDirectory {
    name: &'static str,
    rank: f64,
    registry: SkillRegistry,
}
impl SkillDirectory {
    fn try_new(
        name: &'static str,
        rank: f64,
        required: &[PathBuf],
        optional: &[PathBuf],
        skip_system: bool,
    ) -> Result<Self> {
        if !kirin_core::valid_skill_name(name) || !rank.is_finite() {
            return Err(Error::Invalid("skill directory source".into()));
        }
        Ok(Self {
            name,
            rank,
            registry: SkillRegistry::discover_configured(required, optional, skip_system)?,
        })
    }
    pub fn name(&self) -> &str {
        self.name
    }
    pub fn rank(&self) -> f64 {
        self.rank
    }
    pub fn registry(&self) -> &SkillRegistry {
        &self.registry
    }
}

/// A validated, bounded discovery snapshot. Optional directories may be created
/// or removed later; the contained registries revalidate on every refresh.
/// Project selection is captured here; create a fresh plan when lookup cwd changes.
pub struct SkillDiscovery {
    project_root: PathBuf,
    directories: Vec<SkillDirectory>,
    pub(crate) input: SkillDiscoveryData,
}
impl SkillDiscovery {
    pub fn try_new(data: SkillDiscoveryData) -> Result<Self> {
        // Validate lexical paths before canonicalization can erase traversal.
        SkillLookup::try_new(data.cwd.clone())?;
        let cwd = fs::canonicalize(&data.cwd)?;
        if !cwd.is_dir() {
            return Err(Error::Invalid("skill lookup cwd is not a directory".into()));
        }
        let absolute = |path: &Path| -> Result<PathBuf> {
            if path.as_os_str().is_empty() {
                return Err(Error::Invalid("skill discovery path".into()));
            }
            let path = if path.is_absolute() {
                path.to_owned()
            } else {
                cwd.join(path)
            };
            SkillLookup::try_new(path.clone())?;
            Ok(path)
        };
        let required = data
            .required_roots
            .iter()
            .map(|p| absolute(p))
            .collect::<Result<Vec<_>>>()?;
        let optional = data
            .optional_roots
            .iter()
            .map(|p| absolute(p))
            .collect::<Result<Vec<_>>>()?;
        let kirin_home = data.kirin_home.as_deref().map(absolute).transpose()?;
        let agents_home = data.agents_home.as_deref().map(absolute).transpose()?;
        let bundled = data.bundled_root.as_deref().map(absolute).transpose()?;
        // Retain admitted absolute configuration for cwd-aware providers. Only
        // project selection follows later lookup contexts; host settings do not.
        let input = SkillDiscoveryData {
            cwd: cwd.clone(),
            required_roots: required.clone(),
            optional_roots: optional.clone(),
            include_default_roots: data.include_default_roots,
            kirin_home: kirin_home.clone(),
            agents_home: agents_home.clone(),
            bundled_root: bundled.clone(),
        };
        let default_count = if data.include_default_roots {
            2 + usize::from(kirin_home.is_some()) + usize::from(agents_home.is_some())
        } else {
            0
        };
        if required
            .len()
            .saturating_add(optional.len())
            .saturating_add(default_count)
            .saturating_add(usize::from(bundled.is_some()))
            > 64
        {
            return Err(Error::Invalid("skill discovery root limit".into()));
        }
        let project_root = if data.include_default_roots {
            find_project(&cwd)?
        } else {
            cwd
        };
        let mut directories = vec![];
        if data.include_default_roots {
            directories.push(SkillDirectory::try_new(
                "project-kirin",
                100.,
                &[],
                &[project_root.join(".kirin/skills")],
                false,
            )?);
            directories.push(SkillDirectory::try_new(
                "project-agents",
                200.,
                &[],
                &[project_root.join(".agents/skills")],
                false,
            )?);
        }
        if !required.is_empty() || !optional.is_empty() {
            directories.push(SkillDirectory::try_new(
                "custom", 300., &required, &optional, false,
            )?);
        }
        if data.include_default_roots {
            if let Some(home) = kirin_home {
                directories.push(SkillDirectory::try_new(
                    "user-kirin",
                    400.,
                    &[],
                    &[home.join("skills")],
                    true,
                )?);
            }
            if let Some(home) = agents_home {
                directories.push(SkillDirectory::try_new(
                    "user-agents",
                    500.,
                    &[],
                    &[home.join("skills")],
                    false,
                )?);
            }
        }
        if let Some(bundled) = bundled {
            directories.push(SkillDirectory::try_new(
                "bundled",
                600.,
                &[],
                &[bundled],
                false,
            )?);
        }
        Ok(Self {
            project_root,
            directories,
            input,
        })
    }
    pub fn project_root(&self) -> &Path {
        &self.project_root
    }
    pub fn cwd(&self) -> &Path {
        &self.input.cwd
    }
    pub fn directories(&self) -> &[SkillDirectory] {
        &self.directories
    }
}

fn find_project(cwd: &Path) -> Result<PathBuf> {
    for path in cwd.ancestors() {
        match fs::symlink_metadata(path.join(".git")) {
            Ok(meta) if meta.is_file() || meta.is_dir() => return Ok(path.to_owned()),
            // A malformed marker is not a project boundary.
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(cwd.to_owned())
}
