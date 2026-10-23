use crate::{
    PackageSource, ReviewedPackage, SkillPackage,
    package::{JSON_LIMIT, read_bounded},
};
use fs2::FileExt;
use kirin_core::{ActiveSkill, Error, Result, SkillSource, valid_skill_name};
use kirin_skills::{SkillCandidate, SkillObservation, SkillProvider, SkillRegistry};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "InstalledData", into = "InstalledData")]
pub struct InstalledPackage {
    name: String,
    source: PackageSource,
    digest: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstalledData {
    name: String,
    source: PackageSource,
    digest: String,
}
impl InstalledPackage {
    fn try_new(name: String, source: PackageSource, digest: String) -> Result<Self> {
        if !valid_skill_name(&name)
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::Integrity);
        }
        Ok(Self {
            name,
            source,
            digest,
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn source(&self) -> &PackageSource {
        &self.source
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
}
impl TryFrom<InstalledData> for InstalledPackage {
    type Error = Error;
    fn try_from(value: InstalledData) -> Result<Self> {
        Self::try_new(value.name, value.source, value.digest)
    }
}
impl From<InstalledPackage> for InstalledData {
    fn from(value: InstalledPackage) -> Self {
        Self {
            name: value.name,
            source: value.source,
            digest: value.digest,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "ManifestData", into = "ManifestData")]
pub struct StoreSnapshot {
    revision: u64,
    packages: BTreeMap<String, InstalledPackage>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestData {
    version: u8,
    revision: u64,
    #[serde(deserialize_with = "crate::unique_map")]
    packages: BTreeMap<String, InstalledPackage>,
}
impl StoreSnapshot {
    fn try_new(revision: u64, packages: BTreeMap<String, InstalledPackage>) -> Result<Self> {
        if packages.len() > 64
            || (packages.len() as u64 > revision)
            || (revision == 1 && packages.is_empty())
            || packages.iter().any(|(name, entry)| name != &entry.name)
        {
            return Err(Error::Integrity);
        }
        Ok(Self { revision, packages })
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn packages(&self) -> &BTreeMap<String, InstalledPackage> {
        &self.packages
    }
}
impl TryFrom<ManifestData> for StoreSnapshot {
    type Error = Error;
    fn try_from(value: ManifestData) -> Result<Self> {
        if value.version != 1 {
            return Err(Error::Integrity);
        }
        Self::try_new(value.revision, value.packages)
    }
}
impl From<StoreSnapshot> for ManifestData {
    fn from(value: StoreSnapshot) -> Self {
        Self {
            version: 1,
            revision: value.revision,
            packages: value.packages,
        }
    }
}

/// Process-locked manifest plus immutable version directories. Retired and
/// unpublished objects are retained; removal never recursively deletes a skill.
#[derive(Clone)]
pub struct SkillStore {
    root: PathBuf,
}
impl SkillStore {
    pub fn try_new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        checked_root_input(root)?;
        match fs::symlink_metadata(root) {
            Ok(meta) if !meta.is_dir() || meta.file_type().is_symlink() => {
                return Err(Error::Integrity);
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir_all(root)?,
            Err(e) => return Err(e.into()),
        }
        let root = fs::canonicalize(root)?;
        let lock_existed = root.join(".lock").try_exists()?;
        if !lock_existed
            && fs::read_dir(&root)?.next().is_some()
            && !root.join(".lock").try_exists()?
        {
            return Err(Error::Invalid(
                "managed skill store requires an empty directory".into(),
            ));
        }
        let store = Self { root };
        let _guard = store.open_lock(!lock_existed)?;
        match fs::symlink_metadata(store.root.join("manifest.json")) {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Only an empty, new managed directory can be initialized.
                if fs::read_dir(&store.root)?
                    .any(|entry| entry.map_or(true, |e| e.file_name() != ".lock"))
                {
                    return Err(Error::Integrity);
                }
                store.write_manifest(&StoreSnapshot::try_new(0, BTreeMap::new())?)?;
            }
            Err(e) => return Err(e.into()),
        }
        match fs::symlink_metadata(store.root.join("objects")) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => (),
            Ok(_) => return Err(Error::Integrity),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(store.root.join("objects"))?;
                File::open(&store.root)?.sync_all()?;
            }
            Err(e) => return Err(e.into()),
        }
        let snapshot = store.read_manifest()?;
        store.verify(&snapshot)?;
        Ok(store)
    }
    /// Open an initialized store; reads never create a missing store or lock.
    pub fn try_open(root: impl AsRef<Path>) -> Result<Self> {
        checked_root_input(root.as_ref())?;
        checked_directory(root.as_ref())?;
        let store = Self {
            root: fs::canonicalize(root)?,
        };
        let _guard = store.lock()?;
        let snapshot = store.read_manifest()?;
        store.verify(&snapshot)?;
        Ok(store)
    }
    fn lock(&self) -> Result<File> {
        self.open_lock(false)
    }
    fn open_lock(&self, create: bool) -> Result<File> {
        checked_directory(&self.root)?;
        if fs::canonicalize(&self.root)? != self.root {
            return Err(Error::Integrity);
        }
        let path = self.root.join(".lock");
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
                return Err(Error::Integrity);
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let file = OpenOptions::new()
            .create(create)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        file.lock_exclusive()?;
        Ok(file)
    }
    fn read_manifest(&self) -> Result<StoreSnapshot> {
        serde_json::from_slice(&read_bounded(&self.root.join("manifest.json"), 262_144)?)
            .map_err(|_| Error::Integrity)
    }
    fn write_manifest(&self, snapshot: &StoreSnapshot) -> Result<()> {
        let path = self.root.join("manifest.json");
        match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() || meta.file_type().is_symlink() => {
                return Err(Error::Integrity);
            }
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        let mut temp = tempfile::NamedTempFile::new_in(&self.root)?;
        temp.write_all(&serde_json::to_vec(snapshot)?)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| Error::Io(e.error))?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
    fn object(&self, entry: &InstalledPackage) -> PathBuf {
        self.root.join("objects").join(&entry.digest)
    }
    fn verify(&self, snapshot: &StoreSnapshot) -> Result<()> {
        checked_directory(&self.root.join("objects"))?;
        for entry in snapshot.packages.values() {
            self.verify_object(entry)?;
        }
        Ok(())
    }
    fn verify_object(&self, entry: &InstalledPackage) -> Result<()> {
        self.read_object(entry).map(|_| ())
    }
    fn read_object(&self, entry: &InstalledPackage) -> Result<SkillPackage> {
        let object = self.object(entry);
        checked_directory(&object)?;
        let package: SkillPackage =
            serde_json::from_slice(&read_bounded(&object.join("package.json"), JSON_LIMIT)?)
                .map_err(|_| Error::Integrity)?;
        if package.digest() != entry.digest
            || package.name() != entry.name
            || package.source() != &entry.source
        {
            return Err(Error::Integrity);
        }
        let names = fs::read_dir(&object)?
            .map(|item| item.map(|i| i.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        if names.len() != 2
            || !names.iter().any(|n| n == "package.json")
            || !names.iter().any(|n| n == entry.name.as_str())
        {
            return Err(Error::Integrity);
        }
        verify_tree(&object.join(&entry.name), "", &package)?;
        Ok(package)
    }
    pub fn snapshot(&self) -> Result<StoreSnapshot> {
        let _guard = self.lock()?;
        let snapshot = self.read_manifest()?;
        self.verify(&snapshot)?;
        Ok(snapshot)
    }
    /// Capture complete, verified packages at one manifest revision. No lock is
    /// retained by the caller, including while checking remote updates.
    pub fn packages(&self) -> Result<(u64, Vec<SkillPackage>)> {
        let _guard = self.lock()?;
        let snapshot = self.read_manifest()?;
        checked_directory(&self.root.join("objects"))?;
        let packages = snapshot
            .packages
            .values()
            .map(|entry| self.read_object(entry))
            .collect::<Result<Vec<_>>>()?;
        Ok((snapshot.revision, packages))
    }
    pub fn install(&self, reviewed: &ReviewedPackage, expected_revision: u64) -> Result<u64> {
        let _guard = self.lock()?;
        let mut snapshot = self.read_manifest()?;
        if snapshot.revision != expected_revision {
            return Err(Error::Conflict);
        }
        self.verify(&snapshot)?;
        let package = reviewed.package();
        if let Some(old) = snapshot.packages.get(package.name()) {
            if old.source != *package.source() {
                return Err(Error::Invalid(
                    "package update changed its recorded source".into(),
                ));
            }
            if old.digest == package.digest() {
                return Ok(snapshot.revision);
            }
        } else if snapshot.packages.len() >= 64 {
            return Err(Error::Invalid("installed package limit".into()));
        }
        let revision = snapshot.revision.checked_add(1).ok_or(Error::Integrity)?;
        let entry = InstalledPackage::try_new(
            package.name().into(),
            package.source().clone(),
            package.digest(),
        )?;
        let target = self.object(&entry);
        match fs::symlink_metadata(&target) {
            Ok(_) => self.verify_object(&entry)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let staged = tempfile::tempdir_in(self.root.join("objects"))?;
                write_new(
                    &staged.path().join("package.json"),
                    &serde_json::to_vec(package)?,
                )?;
                let directory = staged.path().join(package.name());
                fs::create_dir(&directory)?;
                for (path, bytes) in package.files() {
                    let path = directory.join(path);
                    fs::create_dir_all(path.parent().ok_or(Error::Integrity)?)?;
                    write_new(&path, bytes)?;
                }
                // The normal activation parser must accept the whole staged package.
                let registry = SkillRegistry::discover(&[staged.path().into()])?;
                if registry.catalog().len() != 1 {
                    return Err(Error::Integrity);
                }
                sync_directories(staged.path())?;
                fs::rename(staged.path(), &target)?;
                File::open(self.root.join("objects"))?.sync_all()?;
            }
            Err(e) => return Err(e.into()),
        }
        snapshot.packages.insert(entry.name.clone(), entry);
        let next = StoreSnapshot::try_new(revision, snapshot.packages)?;
        self.write_manifest(&next)?;
        Ok(revision)
    }
    pub fn uninstall(&self, name: &str, expected_revision: u64) -> Result<u64> {
        if !valid_skill_name(name) {
            return Err(Error::Invalid("skill package name".into()));
        }
        let _guard = self.lock()?;
        let mut snapshot = self.read_manifest()?;
        if snapshot.revision != expected_revision {
            return Err(Error::Conflict);
        }
        self.verify(&snapshot)?;
        if snapshot.packages.remove(name).is_none() {
            return Ok(snapshot.revision);
        }
        let next = StoreSnapshot::try_new(
            snapshot.revision.checked_add(1).ok_or(Error::Integrity)?,
            snapshot.packages,
        )?;
        self.write_manifest(&next)?;
        Ok(next.revision)
    }
    fn registry(&self, snapshot: &StoreSnapshot) -> Result<SkillRegistry> {
        SkillRegistry::discover(
            &snapshot
                .packages
                .values()
                .map(|entry| self.object(entry))
                .collect::<Vec<_>>(),
        )
    }
    fn selected(&self, candidate: &SkillCandidate) -> Result<SkillRegistry> {
        let snapshot = self.snapshot()?;
        let entry = snapshot
            .packages
            .get(candidate.info().name.as_str())
            .ok_or(Error::Integrity)?;
        if candidate.provider() != "managed"
            || candidate.rank() != 350.
            || candidate.locator().as_str() != Some(&entry.digest)
        {
            return Err(Error::Integrity);
        }
        let registry = self.registry(&snapshot)?;
        if !registry.catalog().contains(candidate.info()) {
            return Err(Error::Integrity);
        }
        Ok(registry)
    }
}
impl SkillProvider for SkillStore {
    fn list(&self) -> Result<SkillObservation> {
        let snapshot = self.snapshot()?;
        let registry = self.registry(&snapshot)?;
        let candidates = registry
            .catalog()
            .into_iter()
            .map(|info| {
                let entry = snapshot.packages.get(&info.name).ok_or(Error::Integrity)?;
                SkillCandidate::try_new(
                    info,
                    "managed".into(),
                    350.,
                    serde_json::Value::String(entry.digest.clone()),
                )
            })
            .collect::<Result<_>>()?;
        SkillObservation::try_new(candidates, true)
    }
    fn get(&self, candidate: &SkillCandidate) -> Result<ActiveSkill> {
        self.selected(candidate)?.activate(&candidate.info().name)
    }
    fn reference(&self, candidate: &SkillCandidate, path: &str) -> Result<String> {
        self.selected(candidate)?.reference_at(
            &candidate.info().name,
            path,
            &candidate.info().digest,
        )
    }
}
fn checked_directory(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(Error::Integrity);
    }
    Ok(())
}
fn checked_root_input(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err(Error::Invalid("managed skill store path".into()));
    }
    Ok(())
}
fn verify_tree(directory: &Path, prefix: &str, package: &SkillPackage) -> Result<()> {
    checked_directory(directory)?;
    let mut count = 0;
    for item in fs::read_dir(directory)? {
        let item = item?;
        let name = item
            .file_name()
            .into_string()
            .map_err(|_| Error::Integrity)?;
        let path = format!("{prefix}{name}");
        let metadata = fs::symlink_metadata(item.path())?;
        if metadata.file_type().is_symlink() {
            return Err(Error::Integrity);
        }
        if metadata.is_dir() {
            let next = format!("{path}/");
            if !package.files().keys().any(|p| p.starts_with(&next)) {
                return Err(Error::Integrity);
            }
            verify_tree(&item.path(), &next, package)?;
        } else {
            let expected = package.files().get(&path).ok_or(Error::Integrity)?;
            if read_bounded(&item.path(), 1_000_000)? != *expected {
                return Err(Error::Integrity);
            }
        }
        count += 1;
    }
    let expected_children: std::collections::BTreeSet<_> = package
        .files()
        .keys()
        .filter_map(|path| path.strip_prefix(prefix).and_then(|p| p.split('/').next()))
        .collect();
    if count != expected_children.len() {
        return Err(Error::Integrity);
    }
    Ok(())
}
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
fn sync_directories(directory: &Path) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            sync_directories(&entry.path())?;
        }
    }
    File::open(directory)?.sync_all()?;
    Ok(())
}
