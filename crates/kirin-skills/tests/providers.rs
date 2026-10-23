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
        resource_directory: None,
        info: SkillInfo::try_new(SkillInfoData {
            display_name: None,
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
    lists: AtomicUsize,
}
impl Provider {
    fn new(name: &str, definitions: Vec<(f64, ActiveSkill)>) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            definitions: RwLock::new(definitions),
            fail: false.into(),
            incomplete: false.into(),
            loads: 0.into(),
            lists: 0.into(),
        })
    }
}
impl SkillProvider for Provider {
    fn list(&self) -> Result<SkillObservation> {
        self.lists.fetch_add(1, Ordering::SeqCst);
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
fn completed_catalog_cache_is_shared_bounded_and_invalidated_but_never_caches_bodies() {
    assert!(SkillLayers::try_new(1025).is_err());
    assert!(SkillLayers::try_new(usize::MAX).is_err());
    assert!(SkillLayers::try_new(1024).is_ok());
    let registry = SkillLayers::try_new(2).unwrap();
    let provider = Provider::new("alpha", vec![(1.0, definition("first", true))]);
    let registration = registry
        .register_provider(layer(&[]), "alpha", provider.clone())
        .unwrap();
    let observe = |path: &[&str]| registry.view(layer(path)).observe().unwrap();
    observe(&[]);
    observe(&["agent"]);
    observe(&[]); // Touch global, making agent the eviction candidate.
    observe(&["sibling"]);
    observe(&[]);
    assert_eq!(provider.lists.load(Ordering::SeqCst), 3);
    observe(&["agent"]);
    assert_eq!(provider.lists.load(Ordering::SeqCst), 4);

    let view = registry.view(layer(&[]));
    view.refresh().unwrap();
    view.activate("research").unwrap();
    view.activate("research").unwrap();
    assert_eq!(provider.loads.load(Ordering::SeqCst), 2);
    let before = provider.lists.load(Ordering::SeqCst);
    provider.definitions.write().unwrap()[0].1 = definition("changed", true);
    assert!(matches!(view.activate("research"), Err(Error::Integrity)));
    view.refresh().unwrap(); // Failed body validation invalidates cached metadata.
    assert_eq!(provider.lists.load(Ordering::SeqCst), before + 1);
    assert_eq!(view.activate("research").unwrap().instructions, "changed");
    registration.invalidate().unwrap();
    observe(&[]);
    assert_eq!(provider.lists.load(Ordering::SeqCst), before + 2);
    registration.dispose().unwrap();
    assert!(observe(&[]).catalog().is_empty());
}

#[test]
fn cache_does_not_retain_failures_partial_results_or_unstable_revisions() {
    let registry = SkillLayers::try_new(2).unwrap();
    let provider = Interleaved::new();
    let handle = registry
        .register_provider(layer(&[]), "alpha", provider.clone())
        .unwrap();
    *provider.handle.lock().unwrap() = Some(handle.clone());
    let view = registry.view(layer(&[]));
    for failed in [true, false] {
        provider.inner.fail.store(failed, Ordering::SeqCst);
        provider.inner.incomplete.store(!failed, Ordering::SeqCst);
        assert!(!view.observe().unwrap().is_complete());
    }
    provider.inner.incomplete.store(false, Ordering::SeqCst);
    provider.churn.store(2, Ordering::SeqCst);
    assert!(!view.observe().unwrap().is_complete());
    assert_eq!(provider.lists.load(Ordering::SeqCst), 4);
    view.refresh().unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 5);
    view.refresh().unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 5);
    handle.dispose().unwrap();
    // Break the fixture's registration/provider ownership cycle.
    provider.handle.lock().unwrap().take();
}

#[test]
fn default_and_zero_capacity_keep_polling_mutable_providers() {
    for registry in [SkillLayers::default(), SkillLayers::try_new(0).unwrap()] {
        let provider = Provider::new("alpha", vec![(1.0, definition("first", true))]);
        let _registration = registry
            .register_provider(layer(&[]), "alpha", provider.clone())
            .unwrap();
        let view = registry.view(layer(&[]));
        view.refresh().unwrap();
        provider.definitions.write().unwrap()[0].1 = definition("changed", true);
        view.refresh().unwrap();
        assert_eq!(provider.lists.load(Ordering::SeqCst), 2);
        assert_eq!(view.activate("research").unwrap().instructions, "changed");
    }
}

#[test]
fn delayed_collector_cannot_overwrite_a_newer_cached_revision() {
    struct Gated {
        provider: Arc<Provider>,
        first: AtomicBool,
        started: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }
    impl SkillProvider for Gated {
        fn list(&self) -> Result<SkillObservation> {
            let observation = self.provider.list()?;
            if self.first.swap(false, Ordering::SeqCst) {
                self.started.send(()).map_err(|_| Error::Transient)?;
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(2))
                    .map_err(|_| Error::Transient)?;
            }
            Ok(observation)
        }
        fn get(&self, candidate: &SkillCandidate) -> Result<ActiveSkill> {
            self.provider.get(candidate)
        }
        fn reference(&self, candidate: &SkillCandidate, path: &str) -> Result<String> {
            self.provider.reference(candidate, path)
        }
    }
    let registry = SkillLayers::try_new(2).unwrap();
    let provider = Provider::new("alpha", vec![(1.0, definition("old", true))]);
    let (started, entered) = std::sync::mpsc::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let _registration = registry
        .register_provider(
            layer(&[]),
            "alpha",
            Arc::new(Gated {
                provider: provider.clone(),
                first: true.into(),
                started,
                release: std::sync::Mutex::new(gate),
            }),
        )
        .unwrap();
    let view = registry.view(layer(&[]));
    let delayed = view.clone();
    let worker = std::thread::spawn(move || delayed.observe());
    entered
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("collector did not enter provider");
    provider.definitions.write().unwrap()[0].1 = definition("new", true);
    _registration.invalidate().unwrap();
    let current = view.observe().unwrap();
    release.send(()).unwrap();
    let retried = worker.join().unwrap().unwrap();
    assert!(retried.is_complete());
    assert_eq!(retried.revision(), current.revision());
    assert_eq!(retried.catalog(), current.catalog());
    assert_eq!(retried.catalog()[0].digest, digest("new"));
    assert_eq!(
        provider.lists.load(Ordering::SeqCst),
        2,
        "retry reuses the new completed catalog"
    );
}

mod collection_history {
    use super::*;
    use proptest::prelude::*;

    #[derive(Default)]
    struct Reports(std::sync::Mutex<Vec<SkillProviderDiagnostic>>);
    impl SkillDiagnosticSink for Reports {
        fn report(&self, diagnostic: &SkillProviderDiagnostic) {
            self.0.lock().unwrap().push(diagnostic.clone());
        }
    }

    #[derive(Debug, Clone)]
    enum Command {
        Change(u8),
        Register,
        Dispose,
        Drop,
        Invalidate,
        LateInvalidate,
        Observe,
    }
    fn histories() -> impl Strategy<Value = Vec<(Command, u8)>> {
        prop::collection::vec(
            (
                prop_oneof![
                    4 => (0u8..3).prop_map(Command::Change),
                    2 => Just(Command::Register),
                    1 => Just(Command::Dispose),
                    1 => Just(Command::Drop),
                    2 => Just(Command::Invalidate),
                    1 => Just(Command::LateInvalidate),
                    3 => Just(Command::Observe),
                ],
                0u8..4,
            ),
            1..96,
        )
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]
        #[test]
        fn cache_observations_and_discovery_counts_match_histories(
            commands in histories(), capacity in 0usize..5,
        ) {
            let reports = Arc::new(Reports::default());
            let registry = SkillLayers::try_with_diagnostics(capacity, reports.clone()).unwrap();
            let provider = Provider::new("alpha", vec![(1.0, definition("body 0", true))]);
            let mut registration: Option<SkillRegistration> = None;
            let mut retired = Vec::new();
            // Independent model: oldest-first scope IDs with their successful
            // catalog version. It contains no production snapshots or adapters.
            let mut cached = Vec::<(u8, Option<u32>)>::new();
            let mut active = false;
            let mut version = 0u32;
            let mut status = 0u8; // complete, partial, error
            let mut revision = 0u64;
            let mut lists = 0usize;
            for (step, (command, scope)) in commands.iter().enumerate() {
                let mut changed = false;
                match command {
                    Command::Change(next) => {
                        version += 1;
                        status = *next;
                        provider.definitions.write().unwrap()[0].1 = definition(&format!("body {version}"), true);
                        provider.incomplete.store(status == 1, Ordering::SeqCst);
                        provider.fail.store(status == 2, Ordering::SeqCst);
                    }
                    Command::Register => {
                        let result = registry.register_provider(layer(&[]), "alpha", provider.clone());
                        if active { prop_assert!(matches!(result, Err(Error::Invalid(_)))); }
                        else { registration = Some(result.unwrap()); active = true; changed = true; }
                    }
                    Command::Dispose => {
                        if let Some(handle) = registration.take() {
                            prop_assert!(handle.dispose().unwrap());
                            retired.push(handle);
                            active = false; changed = true;
                        }
                    }
                    Command::Drop => {
                        drop(registration.take());
                        changed = active;
                        active = false;
                    }
                    Command::Invalidate => {
                        if let Some(handle) = &registration {
                            prop_assert!(handle.invalidate().unwrap()); changed = true;
                        }
                    }
                    Command::LateInvalidate => {
                        for handle in &retired { prop_assert!(!handle.invalidate().unwrap()); }
                    }
                    Command::Observe => {}
                }
                if changed { revision += 1; cached.clear(); }
                let (complete, expected) = if let Some(index) = cached.iter().position(|(key, _)| key == scope) {
                    let hit = cached.remove(index);
                    let expected = hit.1;
                    cached.push(hit);
                    (true, expected)
                } else {
                    lists += usize::from(active);
                    let complete = !active || status == 0;
                    let expected = (active && status != 2).then_some(version);
                    if complete && capacity != 0 {
                        cached.push((*scope, expected));
                        if cached.len() > capacity { cached.remove(0); }
                    }
                    (complete, expected)
                };
                let path = if *scope == 0 { layer(&[]) } else { layer(&[&format!("scope-{scope}")]) };
                let observation = registry.view(path).observe().unwrap();
                // Observe the host boundary after every command. The independent
                // cache model predicts no notification on hits or healthy polls.
                let reported = std::mem::take(&mut *reports.0.lock().unwrap());
                prop_assert_eq!(reported.as_slice(), observation.diagnostics(), "step {}: {:?}", step, command);
                prop_assert_eq!(observation.revision(), revision, "step {}: {:?}", step, command);
                prop_assert_eq!(observation.is_complete(), complete, "step {}: {:?}", step, command);
                let expected_issues = if complete { vec![] } else {
                    vec![("alpha", if status == 1 {
                        SkillProviderDiagnosticKind::Incomplete
                    } else {
                        SkillProviderDiagnosticKind::Failed(SkillProviderFailure::Transient)
                    })]
                };
                let issues: Vec<_> = observation.diagnostics().iter()
                    .map(|issue| (issue.provider(), issue.kind())).collect();
                prop_assert_eq!(issues, expected_issues, "step {}: {:?}", step, command);
                prop_assert!(observation.diagnostics().iter().all(|issue|
                    issue.layer() == &SkillLayer::default() && issue.registration_id() > 0
                ), "step {}: {:?}", step, command);
                prop_assert_eq!(observation.catalog().len(), usize::from(expected.is_some()), "step {}: {:?}", step, command);
                if let Some(version) = expected {
                    prop_assert_eq!(&observation.catalog()[0].digest, &digest(format!("body {version}")), "step {}: {:?}", step, command);
                }
                prop_assert_eq!(provider.lists.load(Ordering::SeqCst), lists, "step {}: {:?}", step, command);
                prop_assert_eq!(provider.loads.load(Ordering::SeqCst), 0);
            }
        }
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
