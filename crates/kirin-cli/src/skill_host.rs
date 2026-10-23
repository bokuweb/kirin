//! CLI-owned filesystem skills and optional native observation.
use kirin_core::{Result, SkillSource};
use kirin_skills::{
    SkillDiagnosticSink, SkillDiscovery, SkillDiscoveryData, SkillFilesystem,
    SkillFilesystemRegistration, SkillLayer, SkillLayers, SkillLookup, SkillProviderDiagnostic,
    SkillRegistration, SkillWatchOptions,
};
use std::{io::Write, path::PathBuf, sync::Arc};

struct StderrSkillDiagnostics;
impl SkillDiagnosticSink for StderrSkillDiagnostics {
    fn report(&self, diagnostic: &SkillProviderDiagnostic) {
        // Only validated registration metadata and fixed categories reach stderr.
        // A broken diagnostic destination must not change the discovery outcome.
        let _ = writeln!(
            std::io::stderr().lock(),
            "kirin: skill provider {:?} layer={:?} registration={} {:?}",
            diagnostic.provider(),
            diagnostic.layer().path(),
            diagnostic.registration_id(),
            diagnostic.kind()
        );
    }
}

pub(super) struct SkillHost {
    source: Arc<dyn SkillSource>,
    // The command retains this guard, including while requests are idle.
    _filesystem: SkillFilesystemRegistration,
    _managed: Option<SkillRegistration>,
    layers: SkillLayers,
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
        let mut host = Self::try_new(discovery, watch)?;
        if let Some(path) = &config.managed_skill_store {
            host._managed = Some(host.layers.register_provider(
                SkillLayer::default(),
                "managed",
                Arc::new(kirin_skill_store::SkillStore::try_open(path)?),
            )?);
        }
        if let Some(options) = &config.skill_inline_shell {
            host.source = Arc::new(kirin_skill_shell::InlineShellSource::try_new(
                host.source,
                options.clone(),
            )?);
        }
        Ok(host)
    }
    fn try_new(discovery: SkillDiscovery, watch: bool) -> Result<Self> {
        // Keep collection caching disabled: every engine refresh validates the
        // filesystem, even before a native event arrives or after one is lost.
        let layers = SkillLayers::try_with_diagnostics(0, Arc::new(StderrSkillDiagnostics))?;
        let layer = SkillLayer::default();
        let context = SkillLookup::try_new(discovery.cwd().into())?;
        let filesystem = SkillFilesystem::try_from_discovery(
            discovery,
            8,
            watch
                .then(|| SkillWatchOptions::try_native(500))
                .transpose()?,
        )?
        .register(&layers, layer.clone(), "filesystem")?;
        Ok(Self {
            source: Arc::new(layers.view_in(layer, context).try_with_revalidation(4)?),
            _filesystem: filesystem,
            _managed: None,
            layers,
        })
    }

    pub(super) fn source(&self) -> Arc<dyn SkillSource> {
        self.source.clone()
    }
    pub(super) async fn shutdown(&self) -> Result<()> {
        let managed = self
            ._managed
            .as_ref()
            .map(SkillRegistration::dispose)
            .transpose();
        let filesystem = self._filesystem.shutdown().await;
        filesystem.and(managed.map(|_| ()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn managed_updates_are_refreshed_without_restart_and_registration_is_disposed() {
        use kirin_skill_store::{PackageSource, ReviewedPackage, SkillPackage, SkillStore};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("managed");
        let store = SkillStore::try_new(&path).unwrap();
        let install = |version: u8, revision| {
            let package = SkillPackage::try_new(
                PackageSource::try_new("local", "test/research")?,
                std::collections::BTreeMap::from([(
                    "SKILL.md".into(),
                    format!("---\nname: research\ndescription: Research\n---\nVersion {version}")
                        .into_bytes(),
                )]),
            )?;
            let hash = package.digest();
            store.install(&ReviewedPackage::try_new(package, &hash)?, revision)
        };
        install(1, 0).unwrap();
        let config: super::super::ConfigData = serde_json::from_value(serde_json::json!({
            "host":{"principal":"test","tenant":"local","system":"Help"},
            "model":{"endpoint":"http://127.0.0.1:1/chat","model":"test"},
            "managed_skill_store":path,"include_default_skill_roots":false,"state_dir":root.path().join("state")
        })).unwrap();
        let host = SkillHost::try_from_config(&config, false).unwrap();
        let source = host.source();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "Version 1"
        );
        install(2, 1).unwrap();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "Version 2"
        );
        store.uninstall("research", 2).unwrap();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert!(source.catalog().is_empty());
        install(3, 3).unwrap();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "Version 3"
        );
        drop(host);
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert!(source.catalog().is_empty());
    }

    async fn activate(source: &dyn SkillSource) -> kirin_core::Result<kirin_core::ActiveSkill> {
        source
            .activate_for_async(
                "research",
                kirin_core::SkillOrigin::User,
                CancellationToken::new(),
            )
            .await
    }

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

    #[tokio::test]
    async fn host_resolves_changed_project_boundary_on_each_refresh() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("nested");
        fs::create_dir_all(&cwd).unwrap();
        fs::write(root.path().join(".git"), "gitdir: elsewhere").unwrap();
        write(&root.path().join(".kirin/skills"), "parent");
        write(&cwd.join(".kirin/skills"), "nested");
        let host = SkillHost::try_new(
            SkillDiscovery::try_new(SkillDiscoveryData {
                cwd: cwd.clone(),
                required_roots: vec![],
                optional_roots: vec![],
                include_default_roots: true,
                kirin_home: None,
                agents_home: None,
                bundled_root: None,
            })
            .unwrap(),
            false,
        )
        .unwrap();
        let source = host.source();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            source
                .activate_for_async(
                    "research",
                    kirin_core::SkillOrigin::User,
                    CancellationToken::new()
                )
                .await
                .unwrap()
                .instructions,
            "parent"
        );
        fs::write(cwd.join(".git"), "gitdir: elsewhere").unwrap();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            source
                .activate_for_async(
                    "research",
                    kirin_core::SkillOrigin::User,
                    CancellationToken::new()
                )
                .await
                .unwrap()
                .instructions,
            "nested"
        );
    }

    #[test]
    fn admission_validates_roots_and_runtime_before_returning_a_host() {
        let root = tempfile::tempdir().unwrap();
        assert!(discover(&[root.path().join("missing")], &[]).is_err());
        assert!(SkillHost::try_new(discover(&[root.path().into()], &[]).unwrap(), true).is_err());
        assert!(SkillHost::try_new(discover(&[root.path().into()], &[]).unwrap(), false).is_err());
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
        assert_eq!(host._filesystem.mounted_projects().unwrap().len(), 1);
        let source = host.source();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "project"
        );
        fs::remove_dir_all(root.path().join("project/.agents/skills")).unwrap();
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "user"
        );
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "user"
        );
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
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "first"
        );

        // These reads do not wait for notifications or reconciliation ticks.
        write(root.path(), "second");
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "second"
        );
        fs::write(root.path().join("research/SKILL.md"), "broken").unwrap();
        assert!(
            source
                .refresh_async(CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(source.catalog().len(), 1);
        assert!(activate(source.as_ref()).await.is_err());
        write(root.path(), "second");
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "second"
        );

        write(root.path(), "third");
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            activate(source.as_ref()).await.unwrap().instructions,
            "third"
        );

        drop(host);
        source
            .refresh_async(CancellationToken::new())
            .await
            .unwrap();
        assert!(source.catalog().is_empty());
        assert!(activate(source.as_ref()).await.is_err());
    }
}
