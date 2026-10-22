//! CLI-owned filesystem skills and optional native observation.
use kirin_core::{Result, SkillSource};
use kirin_skills::{
    SkillDiscovery, SkillDiscoveryData, SkillLayer, SkillLayers, SkillRegistration, SkillWatch,
    SkillWatchOptions,
};
use std::{path::PathBuf, sync::Arc};

pub(super) struct SkillHost {
    source: Arc<dyn SkillSource>,
    // The command retains this guard, including while requests are idle.
    _watches: Vec<SkillWatch>,
    _registrations: Vec<SkillRegistration>,
}
impl SkillHost {
    pub(super) fn try_from_config(config: &super::ConfigData, watch: bool) -> Result<Self> {
        let enabled = config.include_default_skill_roots;
        let home = enabled.then(std::env::home_dir).flatten();
        let from_env = |key| {
            enabled
                .then(|| std::env::var_os(key).map(PathBuf::from))
                .flatten()
        };
        let discovery = SkillDiscovery::try_new(SkillDiscoveryData {
            cwd: std::env::current_dir()?,
            required_roots: config.skill_roots.clone(),
            optional_roots: config.optional_skill_roots.clone(),
            include_default_roots: enabled,
            kirin_home: config
                .kirin_home
                .clone()
                .or_else(|| from_env("KIRIN_HOME"))
                .or_else(|| home.as_ref().map(|p| p.join(".kirin"))),
            agents_home: config
                .agents_home
                .clone()
                .or_else(|| from_env("KIRIN_AGENTS_HOME"))
                .or_else(|| home.as_ref().map(|p| p.join(".agents"))),
            bundled_root: config
                .bundled_skill_root
                .clone()
                .or_else(|| from_env("KIRIN_BUNDLED_SKILL_DIR")),
        })?;
        Self::try_new(discovery, watch)
    }
    fn try_new(discovery: SkillDiscovery, watch: bool) -> Result<Self> {
        // Keep collection caching disabled: every engine refresh validates the
        // filesystem, even before a native event arrives or after one is lost.
        let layers = SkillLayers::try_new(0)?;
        let layer = SkillLayer::default();
        let mut watches = vec![];
        let mut registrations = vec![];
        for directory in discovery.directories() {
            let registry = directory.registry().clone();
            if watch {
                watches.push(registry.register_watched(
                    &layers,
                    layer.clone(),
                    directory.name(),
                    directory.rank(),
                    SkillWatchOptions::try_native(500)?,
                )?);
            } else {
                registrations.push(layers.register_source(
                    layer.clone(),
                    directory.name(),
                    directory.rank(),
                    Arc::new(registry),
                )?);
            }
        }
        Ok(Self {
            source: Arc::new(layers.view(layer)),
            _watches: watches,
            _registrations: registrations,
        })
    }

    pub(super) fn source(&self) -> Arc<dyn SkillSource> {
        self.source.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirin_skills::SkillWatchStatus;
    use std::{fs, path::Path, time::Duration};
    use tokio_util::sync::CancellationToken;

    fn write(root: &Path, body: &str) {
        fs::create_dir_all(root.join("research")).unwrap();
        fs::write(
            root.join("research/SKILL.md"),
            format!("---\nname: research\ndescription: Research\n---\n{body}"),
        )
        .unwrap();
    }
    fn discover(required: &[PathBuf], optional: &[PathBuf]) -> Result<SkillDiscovery> {
        SkillDiscovery::try_new(SkillDiscoveryData {
            cwd: std::env::current_dir()?,
            required_roots: required.into(),
            optional_roots: optional.into(),
            include_default_roots: false,
            kirin_home: None,
            agents_home: None,
            bundled_root: None,
        })
    }

    #[test]
    fn admission_validates_roots_and_runtime_before_returning_a_host() {
        let root = tempfile::tempdir().unwrap();
        assert!(discover(&[root.path().join("missing")], &[]).is_err());
        assert!(SkillHost::try_new(discover(&[root.path().into()], &[]).unwrap(), true).is_err());
        assert!(SkillHost::try_new(discover(&[root.path().into()], &[]).unwrap(), false).is_ok());
    }

    #[tokio::test]
    async fn all_ranked_watch_registrations_are_retained_and_disposed() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        fs::write(cwd.join(".git"), "gitdir: elsewhere").unwrap();
        write(&cwd.join(".agents/skills"), "project");
        let user = root.path().join("user/skills");
        write(&user, "user");
        // Ignored system directories must not consume native bindings or fail
        // their depth checks, even if their contents aren't valid packages.
        let ignored = user.join(".system/references/1/2/3/4/5/6/7/8/9");
        fs::create_dir_all(ignored).unwrap();
        fs::write(user.join(".system/SKILL.md"), "invalid").unwrap();
        let discovery = SkillDiscovery::try_new(SkillDiscoveryData {
            cwd,
            required_roots: vec![],
            optional_roots: vec![],
            include_default_roots: true,
            kirin_home: Some(root.path().join("user")),
            agents_home: None,
            bundled_root: None,
        })
        .unwrap();
        let host = SkillHost::try_new(discovery, true).unwrap();
        assert_eq!(host._watches.len(), 3);
        let source = host.source();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(source.activate("research").unwrap().instructions, "project");
        fs::remove_dir_all(root.path().join("project/.agents/skills")).unwrap();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(source.activate("research").unwrap().instructions, "user");
        for watch in &host._watches {
            watch.rescan().await.unwrap();
        }
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(source.activate("research").unwrap().instructions, "user");
        drop(host);
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert!(source.catalog().is_empty());
    }

    #[tokio::test]
    async fn watched_host_keeps_validation_fresh_and_disposes_retained_sources() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), "first");
        let host = SkillHost::try_new(discover(&[root.path().into()], &[]).unwrap(), true).unwrap();
        let source = host.source();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(source.activate("research").unwrap().instructions, "first");

        // These reads do not wait for notifications or reconciliation ticks.
        write(root.path(), "second");
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(source.activate("research").unwrap().instructions, "second");
        fs::write(root.path().join("research/SKILL.md"), "broken").unwrap();
        assert!(
            source
                .refresh_async(CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(source.catalog().len(), 1);
        assert!(source.activate("research").is_err());
        write(root.path(), "second");
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(source.activate("research").unwrap().instructions, "second");

        let watch = &host._watches[0];
        let previous = watch.rescan().await.unwrap();
        let mut changes = watch.subscribe();
        write(root.path(), "third");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let current = *changes.borrow_and_update();
                if current != previous && matches!(current, SkillWatchStatus::Healthy { .. }) {
                    break;
                }
                changes.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        drop(host);
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert!(source.catalog().is_empty());
        assert!(source.activate("research").is_err());
    }
}
