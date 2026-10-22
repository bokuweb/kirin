//! CLI-owned filesystem skills and optional native observation.
use kirin_core::{Result, SkillSource};
use kirin_skills::{SkillLayer, SkillLayers, SkillRegistry, SkillWatch, SkillWatchOptions};
use std::{path::PathBuf, sync::Arc};

pub(super) struct SkillHost {
    source: Arc<dyn SkillSource>,
    // The command retains this guard, including while requests are idle.
    _watch: Option<SkillWatch>,
}
impl SkillHost {
    pub(super) fn try_new(required: &[PathBuf], optional: &[PathBuf], watch: bool) -> Result<Self> {
        let registry = SkillRegistry::discover_with_optional(required, optional)?;
        if !watch {
            return Ok(Self {
                source: Arc::new(registry),
                _watch: None,
            });
        }
        // Keep collection caching disabled: every engine refresh validates the
        // filesystem, even before a native event arrives or after one is lost.
        let layers = SkillLayers::try_new(0)?;
        let layer = SkillLayer::default();
        let watch = registry.register_watched(
            &layers,
            layer.clone(),
            "filesystem",
            100.,
            SkillWatchOptions::try_native(500)?,
        )?;
        Ok(Self {
            source: Arc::new(layers.view(layer)),
            _watch: Some(watch),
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

    #[test]
    fn admission_validates_roots_and_runtime_before_returning_a_host() {
        let root = tempfile::tempdir().unwrap();
        assert!(SkillHost::try_new(&[root.path().join("missing")], &[], false).is_err());
        assert!(SkillHost::try_new(&[root.path().into()], &[], true).is_err());
        assert!(SkillHost::try_new(&[root.path().into()], &[], false).is_ok());
    }

    #[tokio::test]
    async fn watched_host_keeps_validation_fresh_and_disposes_retained_sources() {
        let root = tempfile::tempdir().unwrap();
        write(root.path(), "first");
        let host = SkillHost::try_new(&[root.path().into()], &[], true).unwrap();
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

        let watch = host._watch.as_ref().unwrap();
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
