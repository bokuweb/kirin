//! Resolve an unresolved registry slug without substituting an unrelated skill.
use super::*;

impl GitHubSource {
    /// Search an already pinned repository tree. Named directory first; otherwise
    /// only one generic directory or a sole root SKILL.md qualifies.
    pub async fn locate_skill(
        &self,
        root: &GitHubSkill,
        slug: &str,
        cancel: CancellationToken,
    ) -> Result<Option<GitHubSkill>> {
        let read = async {
            if !root.path().is_empty() || slug.is_empty() || slug.contains(['/', '\\']) {
                return Err(Error::Invalid("GitHub skill lookup".into()));
            }
            SkillPackage::check_path(slug)?;
            let tree = self.catalog_tree(root).await?;
            let mut entries = BTreeMap::new();
            for entry in &tree.tree {
                SkillPackage::check_path(&entry.path).map_err(|_| Error::Integrity)?;
                if entries.insert(entry.path.as_str(), entry).is_some() || !sha(&entry.sha) {
                    return Err(Error::Integrity);
                }
            }
            let mut directories = Vec::new();
            for entry in &tree.tree {
                if entry.kind != "blob" || entry.mode == "120000" {
                    continue;
                }
                let path = if entry.path == "SKILL.md" {
                    ""
                } else if let Some(path) = entry.path.strip_suffix("/SKILL.md") {
                    path
                } else {
                    continue;
                };
                if !matches!(entry.mode.as_str(), "100644" | "100755") {
                    return Err(Error::Integrity);
                }
                let mut ancestor = path;
                while !ancestor.is_empty() {
                    if entries
                        .get(ancestor)
                        .is_some_and(|e| e.kind != "tree" || e.mode != "040000")
                    {
                        return Err(Error::Integrity);
                    }
                    ancestor = ancestor.rsplit_once('/').map_or("", |(p, _)| p);
                }
                directories.push(path);
            }
            let selected = directories
                .iter()
                .copied()
                .find(|path| path.rsplit('/').next() == Some(slug))
                .or(match directories.as_slice() {
                    [path]
                        if matches!(*path, "" | "skills" | ".agents/skills" | ".claude/skills") =>
                    {
                        Some(*path)
                    }
                    _ => None,
                });
            selected
                .map(|path| GitHubSkill::try_new(root.repository(), path, root.commit()))
                .transpose()
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = tokio::time::timeout(self.deadline, read) =>
                result.map_err(|_| Error::Adapter("GitHub skill lookup deadline".into()))?,
        }
    }
}
