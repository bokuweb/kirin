use kirin_core::*;
use kirin_skills::*;
use serde_json::json;
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

fn layer(path: &[&str]) -> SkillLayer {
    SkillLayer::try_new(path.iter().map(|s| (*s).into()).collect()).unwrap()
}
fn definition(body: &str, model: bool) -> ActiveSkill {
    ActiveSkill::try_new(ActiveSkillData {
        info: SkillInfo::try_new(SkillInfoData {
            name: "research".into(),
            description: "Research".into(),
            digest: digest(body),
            model_invocable: model,
            user_invocable: true,
        })
        .unwrap(),
        instructions: body.into(),
        allowed_tools: vec![],
        references: vec![],
    })
    .unwrap()
}
struct Provider {
    name: String,
    definitions: RwLock<Vec<(f64, ActiveSkill)>>,
    fail: AtomicBool,
    incomplete: AtomicBool,
    loads: AtomicUsize,
}
impl Provider {
    fn new(name: &str, definitions: Vec<(f64, ActiveSkill)>) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            definitions: RwLock::new(definitions),
            fail: false.into(),
            incomplete: false.into(),
            loads: 0.into(),
        })
    }
}
impl SkillProvider for Provider {
    fn list(&self) -> Result<SkillObservation> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::Transient);
        }
        SkillObservation::try_new(
            self.definitions
                .read()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, (rank, def))| {
                    SkillCandidate::try_new(def.info.clone(), self.name.clone(), *rank, json!(i))
                        .unwrap()
                })
                .collect(),
            !self.incomplete.load(Ordering::SeqCst),
        )
    }
    fn get(&self, candidate: &SkillCandidate) -> Result<ActiveSkill> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Ok(
            self.definitions.read().unwrap()[candidate.locator().as_u64().unwrap() as usize]
                .1
                .clone(),
        )
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        unreachable!()
    }
}

#[test]
fn layered_resolution_uses_nearest_scope_then_rank_registration_and_local_order() {
    let registry = SkillLayers::default();
    let a = Provider::new(
        "alpha",
        vec![
            (100.0, definition("first", true)),
            (100.0, definition("second", true)),
        ],
    );
    let b = Provider::new("beta", vec![(100.0, definition("later", true))]);
    let _a = registry.register_provider(layer(&[]), "alpha", a).unwrap();
    let b_handle = registry
        .register_provider(layer(&[]), "beta", b.clone())
        .unwrap();
    let global = registry.view(layer(&[]));
    global.refresh().unwrap();
    assert_eq!(global.activate("research").unwrap().instructions, "first");
    b.definitions.write().unwrap()[0].0 = 99.0;
    b_handle.invalidate().unwrap();
    global.refresh().unwrap();
    assert_eq!(global.activate("research").unwrap().instructions, "later");
    let child = Provider::new("child", vec![(10000.0, definition("private child", false))]);
    let _child = registry
        .register_provider(layer(&["agent"]), "child", child.clone())
        .unwrap();
    let view = registry.view(layer(&["agent", "nested"]));
    view.refresh().unwrap();
    assert_eq!(
        view.activate("research").unwrap().instructions,
        "private child"
    );
    assert!(
        view.catalog_for(SkillOrigin::Model).is_empty(),
        "filter after resolution; do not reveal a shadowed global skill"
    );
    assert!(view.activate_for("research", SkillOrigin::Model).is_err());
    assert_eq!(child.loads.load(Ordering::SeqCst), 1);
    let sibling = registry.view(layer(&["sibling"]));
    sibling.refresh().unwrap();
    assert_eq!(sibling.activate("research").unwrap().instructions, "later");
}

#[test]
fn incomplete_observations_do_not_replace_a_views_last_complete_catalog() {
    let registry = SkillLayers::default();
    let a = Provider::new("alpha", vec![(10.0, definition("first", true))]);
    let b = Provider::new("beta", vec![(20.0, definition("fallback", true))]);
    let _a = registry
        .register_provider(layer(&[]), "alpha", a.clone())
        .unwrap();
    let _b = registry
        .register_provider(layer(&[]), "beta", b.clone())
        .unwrap();
    let view = registry.view(layer(&[]));
    view.refresh().unwrap();
    let old = view.catalog();
    a.fail.store(true, Ordering::SeqCst);
    let partial = view.observe().unwrap();
    assert!(!partial.is_complete());
    assert_eq!(partial.provider("research"), Some("beta"));
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), old);
    a.fail.store(false, Ordering::SeqCst);
    a.incomplete.store(true, Ordering::SeqCst);
    assert_eq!(view.observe().unwrap().provider("research"), Some("alpha"));
    assert!(view.refresh().is_err());
    a.incomplete.store(false, Ordering::SeqCst);
    view.refresh().unwrap();
    a.definitions.write().unwrap()[0].1 = definition("changed before load", true);
    assert!(view.activate("research").is_err());
}

#[test]
fn registration_lifecycle_events_and_late_callbacks_are_bound_to_exact_registration() {
    let registry = SkillLayers::default();
    let events = registry.subscribe();
    let a = Provider::new("alpha", vec![(10.0, definition("first", true))]);
    let registration = registry
        .register_provider(layer(&[]), "alpha", a.clone())
        .unwrap();
    assert!(events.has_changed().unwrap());
    let first = registry.revision().unwrap();
    assert!(registration.invalidate().unwrap());
    assert_eq!(registry.revision().unwrap(), first + 1);
    assert!(registration.dispose().unwrap());
    assert!(!registration.dispose().unwrap());
    let replacement = registry.register_provider(layer(&[]), "alpha", a).unwrap();
    let revision = registry.revision().unwrap();
    assert!(!registration.invalidate().unwrap());
    assert_eq!(registry.revision().unwrap(), revision);
    let view = registry.view(layer(&[]));
    view.refresh().unwrap();
    drop(replacement);
    assert!(view.activate("research").is_err());
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
}

#[test]
fn invalid_instances_and_provider_ownership_fail_before_publication() {
    for path in [
        vec!["".into()],
        vec!["../agent".into()],
        vec!["a".repeat(65)],
    ] {
        assert!(SkillLayer::try_new(path).is_err());
    }
    for rank in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(
            SkillCandidate::try_new(
                definition("body", true).info.clone(),
                "alpha".into(),
                rank,
                json!(null)
            )
            .is_err()
        );
    }
    let registry = SkillLayers::default();
    let provider = Provider::new("wrong-owner", vec![(10.0, definition("body", true))]);
    assert!(
        registry
            .register_provider(layer(&[]), "runtime", provider.clone())
            .is_err()
    );
    let _handle = registry
        .register_provider(layer(&[]), "alpha", provider.clone())
        .unwrap();
    assert!(
        registry
            .register_provider(layer(&[]), "alpha", provider)
            .is_err()
    );
    let view = registry.view(layer(&[]));
    assert!(view.observe().is_err());
    assert!(view.catalog().is_empty());
}

// Deterministic interleavings exercise mutations while provider I/O is running.
// Holding a registry lock across any of these callbacks would deadlock.
struct Interleaved {
    inner: Arc<Provider>,
    handle: std::sync::Mutex<Option<SkillRegistration>>,
    churn: AtomicUsize,
    lists: AtomicUsize,
    dispose_on_load: AtomicBool,
}
impl Interleaved {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Provider::new("alpha", vec![(1.0, definition("body", true))]),
            handle: std::sync::Mutex::new(None),
            churn: 0.into(),
            lists: 0.into(),
            dispose_on_load: false.into(),
        })
    }
}
impl SkillProvider for Interleaved {
    fn list(&self) -> Result<SkillObservation> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        if self
            .churn
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            let handle = self.handle.lock().unwrap().clone().unwrap();
            handle.invalidate()?;
        }
        self.inner.list()
    }
    fn get(&self, candidate: &SkillCandidate) -> Result<ActiveSkill> {
        let value = self.inner.get(candidate)?;
        if self.dispose_on_load.load(Ordering::SeqCst) {
            self.handle.lock().unwrap().as_ref().unwrap().dispose()?;
        }
        Ok(value)
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        if self.dispose_on_load.load(Ordering::SeqCst) {
            self.handle.lock().unwrap().as_ref().unwrap().dispose()?;
        }
        Ok("reference body".into())
    }
}
#[test]
fn revision_races_retry_once_and_never_publish_an_unstable_observation() {
    let registry = SkillLayers::default();
    let provider = Interleaved::new();
    let handle = registry
        .register_provider(layer(&[]), "alpha", provider.clone())
        .unwrap();
    *provider.handle.lock().unwrap() = Some(handle);
    let view = registry.view(layer(&[]));
    provider.churn.store(1, Ordering::SeqCst);
    view.refresh().unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 2);
    let last_good = view.catalog();
    provider.churn.store(2, Ordering::SeqCst);
    let observation = view.observe().unwrap();
    assert!(!observation.is_complete());
    assert_eq!(provider.lists.load(Ordering::SeqCst), 4);
    provider.churn.store(2, Ordering::SeqCst);
    assert!(matches!(view.refresh(), Err(Error::Transient)));
    assert_eq!(view.catalog(), last_good);
    assert!(matches!(view.activate("research"), Err(Error::Integrity)));
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "body");
}
#[test]
fn disposal_during_body_or_reference_loading_rejects_the_result() {
    for reference in [false, true] {
        let registry = SkillLayers::default();
        let provider = Interleaved::new();
        let handle = registry
            .register_provider(layer(&[]), "alpha", provider.clone())
            .unwrap();
        *provider.handle.lock().unwrap() = Some(handle);
        let view = registry.view(layer(&[]));
        view.refresh().unwrap();
        provider.dispose_on_load.store(true, Ordering::SeqCst);
        if reference {
            assert!(matches!(
                view.reference_at("research", "note.md", &digest("body")),
                Err(Error::Integrity)
            ));
        } else {
            assert!(matches!(view.activate("research"), Err(Error::Integrity)));
        }
    }
}
#[test]
fn runtime_skills_resolve_at_rank_250_and_fall_back_after_disposal() {
    let registry = SkillLayers::default();
    let first = registry
        .register_skill(layer(&[]), definition("embedded first", true))
        .unwrap();
    let _second = registry
        .register_skill(layer(&[]), definition("embedded second", true))
        .unwrap();
    let provider = Provider::new("alpha", vec![(251.0, definition("provider", true))]);
    let _provider = registry
        .register_provider(layer(&[]), "alpha", provider.clone())
        .unwrap();
    let view = registry.view(layer(&[]));
    view.refresh().unwrap();
    assert_eq!(
        view.activate("research").unwrap().instructions,
        "embedded first"
    );
    first.dispose().unwrap();
    view.refresh().unwrap();
    assert_eq!(
        view.activate("research").unwrap().instructions,
        "embedded second"
    );
    provider.definitions.write().unwrap()[0].0 = 249.5;
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "provider");
}
#[test]
fn filesystem_source_integrates_discovery_body_and_digest_bound_references() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("research");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(
        directory.join("SKILL.md"),
        "---\nname: research\ndescription: Research\n---\nInstructions",
    )
    .unwrap();
    std::fs::create_dir(directory.join("references")).unwrap();
    std::fs::write(directory.join("references/note.md"), "original").unwrap();
    let source = SkillRegistry::discover(&[root.path().into()]).unwrap();
    let layers = SkillLayers::default();
    let _handle = layers
        .register_source(layer(&[]), "filesystem", 100.0, Arc::new(source))
        .unwrap();
    let view = layers.view(layer(&[]));
    view.refresh().unwrap();
    let active = view.activate("research").unwrap();
    assert_eq!(
        view.reference_at("research", "references/note.md", &active.info.digest)
            .unwrap(),
        "original"
    );
    std::fs::write(directory.join("references/note.md"), "updated").unwrap();
    assert!(
        view.reference_at("research", "references/note.md", &active.info.digest)
            .is_err()
    );
    view.refresh().unwrap();
    assert!(
        view.reference_at("research", "references/note.md", &active.info.digest)
            .is_err()
    );
    let current = view.activate("research").unwrap();
    assert_eq!(
        view.reference_at("research", "references/note.md", &current.info.digest)
            .unwrap(),
        "updated"
    );
}

#[test]
fn scoped_provider_names_metadata_only_discovery_and_bounds_are_enforced() {
    let registry = SkillLayers::default();
    let mut events = registry.subscribe();
    let global = Provider::new("alpha", vec![(0.0, definition("global", true))]);
    let child = Provider::new("alpha", vec![(999.0, definition("child", true))]);
    let _global = registry
        .register_provider(layer(&[]), "alpha", global.clone())
        .unwrap();
    let _child = registry
        .register_provider(layer(&["agent"]), "alpha", child.clone())
        .unwrap();
    assert_eq!(*events.borrow_and_update(), registry.revision().unwrap());
    let global_view = registry.view(layer(&[]));
    let child_view = registry.view(layer(&["agent"]));
    global_view.refresh().unwrap();
    child_view.refresh().unwrap();
    assert_eq!(global.loads.load(Ordering::SeqCst), 0);
    assert_eq!(child.loads.load(Ordering::SeqCst), 0);
    assert_eq!(
        global_view.activate("research").unwrap().instructions,
        "global"
    );
    assert_eq!(
        child_view.activate("research").unwrap().instructions,
        "child"
    );
    let _sibling = registry
        .register_skill(layer(&["sibling"]), definition("sibling", true))
        .unwrap();
    assert!(
        events.has_changed().unwrap(),
        "events are global; consumers apply their view"
    );

    let candidate = SkillCandidate::try_new(
        definition("body", true).info.clone(),
        "alpha".into(),
        -0.0,
        json!(null),
    )
    .unwrap();
    assert!(!candidate.rank().is_sign_negative());
    assert!(SkillObservation::try_new(vec![candidate.clone(); 2048], true).is_ok());
    assert!(SkillObservation::try_new(vec![candidate; 2049], true).is_err());
    assert!(SkillLayer::try_new(vec!["scope".into(); 32]).is_ok());
    assert!(SkillLayer::try_new(vec!["scope".into(); 33]).is_err());
    assert!(
        SkillCandidate::try_new(
            definition("body", true).info.clone(),
            "alpha".into(),
            1.0,
            json!("x".repeat(8192))
        )
        .is_err()
    );
    let before = registry.revision().unwrap();
    let source = Arc::new(SkillRegistry::discover(&[]).unwrap());
    assert!(
        registry
            .register_source(layer(&[]), "source", f64::NAN, source)
            .is_err()
    );
    let mut data = definition("embedded", true).into_data();
    data.references.push("references/note.md".into());
    assert!(
        registry
            .register_skill(layer(&[]), ActiveSkill::try_new(data).unwrap())
            .is_err()
    );
    assert_eq!(registry.revision().unwrap(), before);
}

struct NotifiesOnDrop {
    other: SkillRegistration,
}
impl Drop for NotifiesOnDrop {
    fn drop(&mut self) {
        self.other.invalidate().unwrap();
    }
}
impl SkillProvider for NotifiesOnDrop {
    fn list(&self) -> Result<SkillObservation> {
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                definition("retired", true).info.clone(),
                "alpha".into(),
                1.0,
                json!(null),
            )?],
            true,
        )
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        Ok(definition("retired", true))
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        unreachable!()
    }
}
#[test]
fn provider_teardown_can_reenter_registry_without_holding_its_write_lock() {
    let registry = SkillLayers::default();
    let other = registry
        .register_skill(layer(&[]), definition("other", true))
        .unwrap();
    let registration = registry
        .register_provider(layer(&[]), "alpha", Arc::new(NotifiesOnDrop { other }))
        .unwrap();
    let before = registry.revision().unwrap();
    let (done, result) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        done.send(registration.dispose()).unwrap();
    });
    assert!(
        result
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("provider teardown deadlocked")
            .unwrap()
    );
    worker.join().unwrap();
    // Removing alpha, its teardown invalidation, and its last handle's drop.
    assert_eq!(registry.revision().unwrap(), before + 3);
}

#[test]
fn replacing_a_view_snapshot_drops_retired_providers_outside_both_locks() {
    let registry = SkillLayers::default();
    let other = registry
        .register_skill(layer(&[]), definition("other", true))
        .unwrap();
    let registration = registry
        .register_provider(layer(&[]), "alpha", Arc::new(NotifiesOnDrop { other }))
        .unwrap();
    let view = registry.view(layer(&[]));
    view.refresh().unwrap();
    registration.dispose().unwrap();
    // Only the last published snapshot now owns the retired alpha provider.
    let (done, result) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _registration = registration;
        let refreshed = view.refresh();
        done.send((view, refreshed)).unwrap();
    });
    let (view, refreshed) = result
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("snapshot replacement deadlocked");
    refreshed.unwrap();
    worker.join().unwrap();
    // Teardown invalidated the newly published selection, so it cannot load.
    assert!(matches!(view.activate("research"), Err(Error::Integrity)));
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
}
