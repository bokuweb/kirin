use async_trait::async_trait;
use kirin_core::*;
use kirin_skills::*;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn skill(body: &str, model: bool) -> ActiveSkill {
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
fn lookup(path: &str) -> SkillLookup {
    SkillLookup::try_new(std::env::temp_dir().join(path)).unwrap()
}
struct Provider {
    lists: AtomicUsize,
    loads: AtomicUsize,
    references: AtomicUsize,
    changed: AtomicBool,
    private: AtomicBool,
    fail: AtomicBool,
    partial: AtomicBool,
    block_list: AtomicBool,
    block_load: AtomicBool,
    block_reference: AtomicBool,
    started: Notify,
    release: Notify,
    dropped: AtomicUsize,
    registration: Mutex<Option<SkillRegistration>>,
    churn: AtomicUsize,
    observed_token: Mutex<Option<CancellationToken>>,
}
impl Provider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            lists: 0.into(),
            loads: 0.into(),
            references: 0.into(),
            changed: false.into(),
            private: false.into(),
            fail: false.into(),
            partial: false.into(),
            block_list: false.into(),
            block_load: false.into(),
            block_reference: false.into(),
            started: Notify::new(),
            release: Notify::new(),
            dropped: 0.into(),
            registration: Mutex::new(None),
            churn: 0.into(),
            observed_token: Mutex::new(None),
        })
    }
    fn definition(&self, context: &SkillLookup) -> ActiveSkill {
        skill(
            &format!(
                "{} version {}",
                context.cwd().display(),
                self.changed.load(Ordering::SeqCst)
            ),
            !self.private.load(Ordering::SeqCst),
        )
    }
    async fn gate(&self, blocked: &AtomicBool) {
        if blocked.load(Ordering::SeqCst) {
            struct Dropped<'a>(&'a AtomicUsize);
            impl Drop for Dropped<'_> {
                fn drop(&mut self) {
                    self.0.fetch_add(1, Ordering::SeqCst);
                }
            }
            let _dropped = Dropped(&self.dropped);
            self.started.notify_one();
            self.release.notified().await;
        }
    }
}
#[async_trait]
impl AsyncSkillProvider for Provider {
    async fn list(
        &self,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<SkillObservation> {
        *self.observed_token.lock().unwrap() = Some(cancel);
        self.lists.fetch_add(1, Ordering::SeqCst);
        self.gate(&self.block_list).await;
        if self
            .churn
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
        {
            self.registration
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .invalidate()?;
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::Transient);
        }
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                self.definition(context).info.clone(),
                "remote".into(),
                1.0,
                Value::Null,
            )?],
            !self.partial.load(Ordering::SeqCst),
        )
    }
    async fn get(
        &self,
        _: &SkillCandidate,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<ActiveSkill> {
        *self.observed_token.lock().unwrap() = Some(cancel);
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.gate(&self.block_load).await;
        Ok(self.definition(context))
    }
    async fn reference(
        &self,
        _: &SkillCandidate,
        path: &str,
        context: &SkillLookup,
        cancel: CancellationToken,
    ) -> Result<String> {
        *self.observed_token.lock().unwrap() = Some(cancel);
        self.references.fetch_add(1, Ordering::SeqCst);
        self.gate(&self.block_reference).await;
        Ok(format!("{}:{path}", context.cwd().display()))
    }
}
fn registry() -> (SkillLayers, Arc<Provider>, SkillRegistration) {
    let layers = SkillLayers::try_new(2).unwrap();
    let provider = Provider::new();
    let handle = layers
        .register_async_provider(SkillLayer::default(), "remote", provider.clone())
        .unwrap();
    (layers, provider, handle)
}

#[tokio::test]
async fn catalog_refresh_distinguishes_failure_churn_and_recovery_without_replacing_last_good() {
    let (layers, provider, handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-catalog-status"));
    assert_eq!(
        view.refresh_catalog_async(CancellationToken::new())
            .await
            .unwrap(),
        SkillCatalogRefresh::Complete
    );
    let old = view.catalog();
    provider.changed.store(true, Ordering::SeqCst);
    provider.fail.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    assert_eq!(
        view.refresh_catalog_async(CancellationToken::new())
            .await
            .unwrap(),
        SkillCatalogRefresh::Incomplete
    );
    assert_eq!(view.catalog(), old);
    assert!(matches!(
        view.refresh_async(CancellationToken::new()).await,
        Err(Error::Transient)
    ));
    provider.fail.store(false, Ordering::SeqCst);
    *provider.registration.lock().unwrap() = Some(handle.clone());
    provider.churn.store(2, Ordering::SeqCst);
    assert_eq!(
        view.refresh_catalog_async(CancellationToken::new())
            .await
            .unwrap(),
        SkillCatalogRefresh::Incomplete
    );
    assert_eq!(view.catalog(), old);
    assert_eq!(
        view.refresh_catalog_async(CancellationToken::new())
            .await
            .unwrap(),
        SkillCatalogRefresh::Complete
    );
    assert_ne!(view.catalog(), old);
    assert_eq!(provider.loads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn catalog_refresh_cancellation_remains_an_error_and_discards_late_metadata() {
    let (layers, provider, handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-catalog-cancel"));
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let old = view.catalog();
    provider.changed.store(true, Ordering::SeqCst);
    provider.block_list.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    let cancel = CancellationToken::new();
    let future = view.refresh_catalog_async(cancel.clone());
    tokio::pin!(future);
    tokio::select! {
        result = &mut future => panic!("unexpected completion: {result:?}"),
        _ = provider.started.notified() => {},
    }
    cancel.cancel();
    assert!(matches!(future.await, Err(Error::Cancelled)));
    assert_eq!(provider.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(view.catalog(), old);
    let reads = provider.lists.load(Ordering::SeqCst);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        view.refresh_catalog_async(cancelled).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(provider.lists.load(Ordering::SeqCst), reads);
    assert_eq!(provider.loads.load(Ordering::SeqCst), 0);
}

#[test]
fn lookup_is_validated_and_normalized_without_filesystem_io() {
    for invalid in [
        PathBuf::new(),
        PathBuf::from("relative"),
        std::env::temp_dir().join("../escape"),
        std::env::temp_dir().join("nul\0path"),
        std::env::temp_dir().join("x".repeat(4097)),
    ] {
        assert!(SkillLookup::try_new(invalid).is_err());
    }
    assert_eq!(
        SkillLookup::try_new(std::env::temp_dir().join("./kirin-async-skill")).unwrap(),
        lookup("kirin-async-skill")
    );
}

#[tokio::test]
async fn cwd_cache_and_definition_loads_are_isolated_and_sync_access_fails_before_io() {
    let (layers, provider, _handle) = registry();
    let a = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    let b = layers.view_in(SkillLayer::default(), lookup("kirin-b"));
    assert!(matches!(a.observe(), Err(Error::Invalid(_))));
    assert!(matches!(
        layers
            .view(SkillLayer::default())
            .observe_async(CancellationToken::new())
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(provider.lists.load(Ordering::SeqCst), 0);
    let source: &dyn SkillSource = &a;
    source
        .refresh_async(CancellationToken::new())
        .await
        .unwrap();
    b.refresh_async(CancellationToken::new()).await.unwrap();
    let same_a = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    same_a
        .refresh_async(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 2);
    assert!(
        matches!(a.observe(), Err(Error::Invalid(_))),
        "cached async catalog must not bypass sync rejection"
    );
    for _ in 0..2 {
        let loaded = a
            .activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
            .await
            .unwrap();
        assert!(loaded.instructions.contains("kirin-a"));
    }
    assert_eq!(provider.loads.load(Ordering::SeqCst), 2);
    assert_ne!(a.catalog()[0].digest, b.catalog()[0].digest);
}

#[tokio::test]
async fn cancellation_drops_pending_discovery_and_does_not_publish_or_cache_it() {
    let (layers, provider, handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let old = view.catalog();
    provider.changed.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    provider.block_list.store(true, Ordering::SeqCst);
    let cancel = CancellationToken::new();
    let future = view.refresh_async(cancel.clone());
    tokio::pin!(future);
    tokio::select! {
        result = &mut future => panic!("unexpected completion: {result:?}"),
        _ = provider.started.notified() => {},
    }
    cancel.cancel();
    assert!(matches!(future.await, Err(Error::Cancelled)));
    assert_eq!(provider.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(view.catalog(), old);
    provider.block_list.store(false, Ordering::SeqCst);
    view.refresh_async(CancellationToken::new()).await.unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 3);
    assert_ne!(view.catalog(), old);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        view.observe_async(cancel.clone()).await,
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        view.activate_for_async("research", SkillOrigin::Model, cancel)
            .await,
        Err(Error::Cancelled)
    ));
    assert_eq!(provider.loads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn invocation_policy_staleness_and_disposal_are_checked_around_async_io() {
    let (layers, provider, handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    provider.private.store(true, Ordering::SeqCst);
    view.refresh_async(CancellationToken::new()).await.unwrap();
    assert!(
        view.activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(provider.loads.load(Ordering::SeqCst), 0);
    let active = view
        .activate_for_async("research", SkillOrigin::User, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        view.reference_at_async(
            "research",
            "references/a.md",
            &digest("wrong"),
            CancellationToken::new()
        )
        .await
        .is_err()
    );
    assert_eq!(provider.references.load(Ordering::SeqCst), 0);
    provider.block_reference.store(true, Ordering::SeqCst);
    let future = view.reference_at_async(
        "research",
        "references/a.md",
        &active.info.digest,
        CancellationToken::new(),
    );
    tokio::pin!(future);
    tokio::select! {
        result = &mut future => panic!("unexpected completion: {result:?}"),
        _ = provider.started.notified() => {},
    }
    handle.dispose().unwrap();
    provider.release.notify_one();
    assert!(matches!(future.await, Err(Error::Integrity)));
    view.refresh_async(CancellationToken::new()).await.unwrap();
    assert!(view.catalog().is_empty());
}

#[tokio::test]
async fn revision_churn_retries_once_and_partial_results_preserve_last_good_view() {
    let (layers, provider, handle) = registry();
    *provider.registration.lock().unwrap() = Some(handle.clone());
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    provider.churn.store(1, Ordering::SeqCst);
    view.refresh_async(CancellationToken::new()).await.unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 2);
    let old = view.catalog();
    handle.invalidate().unwrap();
    provider.churn.store(2, Ordering::SeqCst);
    assert!(
        !view
            .observe_async(CancellationToken::new())
            .await
            .unwrap()
            .is_complete()
    );
    assert_eq!(provider.lists.load(Ordering::SeqCst), 4);
    provider.fail.store(true, Ordering::SeqCst);
    assert!(view.refresh_async(CancellationToken::new()).await.is_err());
    assert_eq!(view.catalog(), old);
    provider.fail.store(false, Ordering::SeqCst);
    view.refresh_async(CancellationToken::new()).await.unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 6);
    handle.dispose().unwrap();
    provider.registration.lock().unwrap().take();
}

#[tokio::test]
async fn disposal_interrupts_pending_discovery_without_waiting_for_the_adapter() {
    let (layers, provider, handle) = registry();
    provider.block_list.store(true, Ordering::SeqCst);
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    let future = view.refresh_async(CancellationToken::new());
    tokio::pin!(future);
    tokio::select! { result = &mut future => panic!("unexpected completion: {result:?}"), _ = provider.started.notified() => {} }
    handle.dispose().unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), future)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(provider.dropped.load(Ordering::SeqCst), 1);
    assert!(view.catalog().is_empty());
}

#[tokio::test]
async fn changed_async_definition_invalidates_the_selected_registration() {
    let (layers, provider, _handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let old = view.catalog();
    let revision = layers.revision().unwrap();
    provider.changed.store(true, Ordering::SeqCst);
    assert!(matches!(
        view.activate_for_async("research", SkillOrigin::User, CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
    assert_eq!(layers.revision().unwrap(), revision + 1);
    assert_eq!(view.catalog(), old);
    view.refresh_async(CancellationToken::new()).await.unwrap();
    assert_ne!(view.catalog(), old);
    assert_eq!(provider.lists.load(Ordering::SeqCst), 2);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Ok,
    Invalid,
    Integrity,
    Transient,
    Cancelled,
}
fn outcome<T>(result: &Result<T>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(Error::Invalid(_)) => Outcome::Invalid,
        Err(Error::Integrity) => Outcome::Integrity,
        Err(Error::Transient) => Outcome::Transient,
        Err(Error::Cancelled) => Outcome::Cancelled,
        Err(error) => panic!("unexpected error: {error:?}"),
    }
}
#[derive(Clone, Copy)]
struct Published {
    revision: u64,
    definition: Option<(bool, bool)>,
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(128))]
    #[test]
    fn async_cwd_cache_and_publication_match_operation_histories(
        capacity in 0usize..5,
        commands in proptest::collection::vec((0u8..15, 0usize..3), 1..96),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let layers = SkillLayers::try_new(capacity).unwrap();
            let provider = Provider::new();
            let mut handle = Some(layers.register_async_provider(SkillLayer::default(), "remote", provider.clone()).unwrap());
            let contexts = [lookup("kirin-a"), lookup("kirin-b"), lookup("kirin-c")];
            let views: Vec<_> = contexts.iter().map(|ctx| layers.view_in(SkillLayer::default(), ctx.clone())).collect();
            // The model records semantic versions, published views and access
            // order only; it never queries the SUT to compute expectations.
            let mut version = false; let mut private = false; let mut fail = false;
            let mut revision = 1;
            let mut published = [None::<Published>; 3];
            let mut cache = Vec::<(usize, Option<(bool, bool)>)>::new();
            let mut lists = 0; let mut loads = 0; let mut references = 0;
            for (step, (command, cwd)) in commands.into_iter().enumerate() {
                match command {
                    0 => { version = !version; provider.changed.store(version, Ordering::SeqCst); }
                    1 => { private = !private; provider.private.store(private, Ordering::SeqCst); }
                    2 => { fail = !fail; provider.fail.store(fail, Ordering::SeqCst); }
                    3 => {
                        let effective = handle.is_some();
                        if let Some(handle) = &handle { assert!(handle.invalidate().unwrap()); }
                        if effective { revision += 1; cache.clear(); }
                    }
                    4 => {
                        if let Some(handle) = handle.take() { assert!(handle.dispose().unwrap()); revision += 1; cache.clear(); }
                    }
                    5 => {
                        if handle.is_none() { handle = Some(layers.register_async_provider(SkillLayer::default(), "remote", provider.clone()).unwrap()); revision += 1; cache.clear(); }
                    }
                    6..=8 | 14 => {
                        let cached = cache.iter().position(|(key, _)| *key == cwd).map(|index| cache.remove(index).1);
                        let expected = if let Some(value) = cached { Some(value) }
                            else if handle.is_some() { lists += 1; (!fail).then_some(Some((version, private))) }
                            else { Some(None) };
                        if let Some(definition) = expected {
                            if capacity != 0 { cache.push((cwd, definition)); if cache.len() > capacity { cache.remove(0); } }
                            if command != 14 { published[cwd] = Some(Published { revision, definition }); }
                        }
                        if command == 14 {
                            let result = views[cwd].observe_async(CancellationToken::new()).await.unwrap();
                            assert_eq!(result.is_complete(), expected.is_some(), "step {step}");
                            assert_eq!(result.incomplete_providers().is_empty(), expected.is_some(), "step {step}");
                        } else {
                            let result = views[cwd].refresh_async(CancellationToken::new()).await;
                            assert_eq!(outcome(&result), if expected.is_some() { Outcome::Ok } else { Outcome::Transient }, "step {step}");
                        }
                    }
                    9..=12 => {
                        let origin = if command == 9 { SkillOrigin::Model } else { SkillOrigin::User };
                        let selected = published[cwd].and_then(|view| view.definition.map(|definition| (view.revision, definition)));
                        let mut expected = match selected {
                            None => Outcome::Invalid,
                            Some((old, _)) if old != revision => Outcome::Integrity,
                            Some((_, (_, hidden))) if command == 9 && hidden => Outcome::Invalid,
                            Some(_) if command == 12 => Outcome::Integrity,
                            Some(_) => Outcome::Ok,
                        };
                        if expected == Outcome::Ok && command <= 10 {
                            loads += 1;
                            if selected.unwrap().1 != (version, private) { expected = Outcome::Integrity; revision += 1; cache.clear(); }
                        } else if expected == Outcome::Ok { references += 1; }
                        let result = if command <= 10 {
                            views[cwd].activate_for_async("research", origin, CancellationToken::new()).await.map(|loaded| {
                                assert_eq!(loaded.instructions, format!("{} version {version}", contexts[cwd].cwd().display()));
                            })
                        } else {
                            let expected_digest = if command == 12 { digest("wrong") } else { views[cwd].catalog().first().map(|info| info.digest.clone()).unwrap_or_default() };
                            views[cwd].reference_at_async("research", "references/a.md", &expected_digest, CancellationToken::new()).await.map(|content| {
                                assert_eq!(content, format!("{}:references/a.md", contexts[cwd].cwd().display()));
                            })
                        };
                        assert_eq!(outcome(&result), expected, "step {step}, command {command}, cwd {cwd}");
                    }
                    13 => {
                        let cancel = CancellationToken::new(); cancel.cancel();
                        assert_eq!(outcome(&views[cwd].refresh_async(cancel).await), Outcome::Cancelled);
                    }
                    _ => unreachable!(),
                }
                assert_eq!(layers.revision().unwrap(), revision, "step {step}");
                assert_eq!((provider.lists.load(Ordering::SeqCst), provider.loads.load(Ordering::SeqCst), provider.references.load(Ordering::SeqCst)), (lists, loads, references), "step {step}, command {command}");
                for (index, view) in views.iter().enumerate() {
                    let expected = published[index].and_then(|view| view.definition).map(|(v, hidden)| skill(&format!("{} version {v}", contexts[index].cwd().display()), !hidden).info.clone()).into_iter().collect::<Vec<_>>();
                    assert_eq!(view.catalog(), expected, "step {step}, view {index}");
                }
            }
        });
    }
}

#[tokio::test]
async fn async_preflight_checks_all_providers_and_sync_adapters_run_off_the_executor() {
    struct SyncProvider {
        executor: std::thread::ThreadId,
        lists: AtomicUsize,
    }
    impl SkillProvider for SyncProvider {
        fn list(&self) -> Result<SkillObservation> {
            assert_ne!(std::thread::current().id(), self.executor);
            self.lists.fetch_add(1, Ordering::SeqCst);
            SkillObservation::try_new(
                vec![SkillCandidate::try_new(
                    skill("sync", true).info.clone(),
                    "local".into(),
                    0.0,
                    Value::Null,
                )?],
                true,
            )
        }
        fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
            assert_ne!(std::thread::current().id(), self.executor);
            Ok(skill("sync", true))
        }
        fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
            assert_ne!(std::thread::current().id(), self.executor);
            Ok("sync reference".into())
        }
    }
    let layers = SkillLayers::try_new(2).unwrap();
    let sync = Arc::new(SyncProvider {
        executor: std::thread::current().id(),
        lists: 0.into(),
    });
    let _local = layers
        .register_provider(SkillLayer::default(), "local", sync.clone())
        .unwrap();
    let _remote = layers
        .register_async_provider(SkillLayer::default(), "remote", Provider::new())
        .unwrap();
    assert!(matches!(
        layers
            .view(SkillLayer::default())
            .observe_async(CancellationToken::new())
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(sync.lists.load(Ordering::SeqCst), 0);
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let active = view
        .activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(active.instructions, "sync");
    assert_eq!(
        view.reference_at_async(
            "research",
            "references/a.md",
            &active.info.digest,
            CancellationToken::new()
        )
        .await
        .unwrap(),
        "sync reference"
    );
}

#[tokio::test]
async fn delayed_async_collection_retries_and_cannot_overwrite_newer_cached_metadata() {
    // Capture metadata before yielding so the first collection really returns
    // an old observation after a newer one has already committed.
    struct Delayed {
        calls: AtomicUsize,
        started: Notify,
        release: Notify,
    }
    #[async_trait]
    impl AsyncSkillProvider for Delayed {
        async fn list(&self, _: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
            let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
            let selected = skill(if first { "old" } else { "new" }, true).info.clone();
            if first {
                self.started.notify_one();
                self.release.notified().await;
            }
            SkillObservation::try_new(
                vec![SkillCandidate::try_new(
                    selected,
                    "remote".into(),
                    0.0,
                    Value::Null,
                )?],
                true,
            )
        }
        async fn get(
            &self,
            _: &SkillCandidate,
            _: &SkillLookup,
            _: CancellationToken,
        ) -> Result<ActiveSkill> {
            Ok(skill("new", true))
        }
        async fn reference(
            &self,
            _: &SkillCandidate,
            _: &str,
            _: &SkillLookup,
            _: CancellationToken,
        ) -> Result<String> {
            Ok("new".into())
        }
    }
    let layers = SkillLayers::try_new(2).unwrap();
    let provider = Arc::new(Delayed {
        calls: 0.into(),
        started: Notify::new(),
        release: Notify::new(),
    });
    let handle = layers
        .register_async_provider(SkillLayer::default(), "remote", provider.clone())
        .unwrap();
    let old_view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    let fresh_view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    let future = old_view.refresh_async(CancellationToken::new());
    tokio::pin!(future);
    tokio::select! { result = &mut future => panic!("unexpected completion: {result:?}"), _ = provider.started.notified() => {} }
    handle.invalidate().unwrap();
    fresh_view
        .refresh_async(CancellationToken::new())
        .await
        .unwrap();
    provider.release.notify_one();
    future.await.unwrap();
    assert_eq!(old_view.catalog(), fresh_view.catalog());
    assert_eq!(old_view.catalog()[0].digest, digest("new"));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn dropping_a_lookup_future_cancels_its_provider_token_without_cancelling_the_caller() {
    let (layers, provider, _handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
    let cancel = CancellationToken::new();
    provider.block_list.store(true, Ordering::SeqCst);
    {
        let future = view.refresh_async(cancel.clone());
        tokio::pin!(future);
        tokio::select! { result = &mut future => panic!("unexpected completion: {result:?}"), _ = provider.started.notified() => {} }
    }
    assert!(!cancel.is_cancelled());
    assert!(
        provider
            .observed_token
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .is_cancelled()
    );
    assert_eq!(provider.dropped.load(Ordering::SeqCst), 1);
    assert!(view.catalog().is_empty());
    provider.block_list.store(false, Ordering::SeqCst);
    view.refresh_async(cancel).await.unwrap();
    assert_eq!(provider.lists.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn pending_async_body_and_reference_reads_are_cancelled_without_changing_the_view() {
    for reference in [false, true] {
        let (layers, provider, _handle) = registry();
        let view = layers.view_in(SkillLayer::default(), lookup("kirin-a"));
        view.refresh_async(CancellationToken::new()).await.unwrap();
        let old = view.catalog();
        provider.block_load.store(!reference, Ordering::SeqCst);
        provider.block_reference.store(reference, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        let future = async {
            if reference {
                view.reference_at_async(
                    "research",
                    "references/a.md",
                    &old[0].digest,
                    cancel.clone(),
                )
                .await
                .map(|_| ())
            } else {
                view.activate_for_async("research", SkillOrigin::Model, cancel.clone())
                    .await
                    .map(|_| ())
            }
        };
        tokio::pin!(future);
        tokio::select! { result = &mut future => panic!("unexpected completion: {result:?}"), _ = provider.started.notified() => {} }
        cancel.cancel();
        assert!(matches!(future.await, Err(Error::Cancelled)));
        assert!(
            provider
                .observed_token
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .is_cancelled()
        );
        assert_eq!(provider.dropped.load(Ordering::SeqCst), 1);
        assert_eq!(view.catalog(), old);
        assert_eq!(layers.revision().unwrap(), 1);
    }
}

#[tokio::test]
async fn opt_in_revalidation_accepts_only_an_unchanged_selected_candidate() {
    let (layers, provider, handle) = registry();
    assert!(
        layers
            .view_in(SkillLayer::default(), lookup("kirin-a"))
            .try_with_revalidation(0)
            .is_err()
    );
    assert!(
        layers
            .view_in(SkillLayer::default(), lookup("kirin-a"))
            .try_with_revalidation(9)
            .is_err()
    );
    let view = layers
        .view_in(SkillLayer::default(), lookup("kirin-a"))
        .try_with_revalidation(4)
        .unwrap();
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let catalog = view.catalog();
    handle.invalidate().unwrap();
    let active = view
        .activate_for_async("research", SkillOrigin::User, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(active.info, catalog[0]);
    assert_eq!(view.catalog(), catalog);
    provider.changed.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    assert!(matches!(
        view.activate_for_async("research", SkillOrigin::User, CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
    assert_eq!(view.catalog(), catalog);
    provider.changed.store(false, Ordering::SeqCst);
    handle.dispose().unwrap();
    let replacement = layers
        .register_async_provider(SkillLayer::default(), "remote", provider)
        .unwrap();
    assert!(matches!(
        view.activate_for_async("research", SkillOrigin::User, CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
    drop(replacement);
}

#[tokio::test]
async fn opt_in_revalidation_handles_notifications_during_reads_but_rejects_policy_changes() {
    let (layers, provider, handle) = registry();
    let view = layers
        .view_in(SkillLayer::default(), lookup("kirin-a"))
        .try_with_revalidation(4)
        .unwrap();
    view.refresh_async(CancellationToken::new()).await.unwrap();
    provider.block_load.store(true, Ordering::SeqCst);
    let load = view.activate_for_async("research", SkillOrigin::User, CancellationToken::new());
    tokio::pin!(load);
    tokio::select! { result = &mut load => panic!("unexpected completion: {result:?}"), _ = provider.started.notified() => {} }
    handle.invalidate().unwrap();
    provider.release.notify_one();
    let active = load.await.unwrap();
    provider.block_reference.store(true, Ordering::SeqCst);
    let reference = view.reference_at_async(
        "research",
        "references/a.md",
        &active.info.digest,
        CancellationToken::new(),
    );
    tokio::pin!(reference);
    tokio::select! { result = &mut reference => panic!("unexpected completion: {result:?}"), _ = provider.started.notified() => {} }
    handle.invalidate().unwrap();
    provider.release.notify_one();
    assert!(reference.await.unwrap().ends_with(":references/a.md"));
    provider.private.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    assert!(matches!(
        view.activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
            .await,
        Err(Error::Integrity)
    ));
}

#[tokio::test]
async fn opt_in_revalidation_remains_cancellable_and_bounds_revision_churn() {
    let (layers, provider, handle) = registry();
    let view = layers
        .view_in(SkillLayer::default(), lookup("kirin-a"))
        .try_with_revalidation(4)
        .unwrap();
    view.refresh_async(CancellationToken::new()).await.unwrap();
    provider.block_list.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    let cancel = CancellationToken::new();
    let load = view.activate_for_async("research", SkillOrigin::User, cancel.clone());
    tokio::pin!(load);
    tokio::select! { result = &mut load => panic!("unexpected completion: {result:?}"), _ = provider.started.notified() => {} }
    cancel.cancel();
    assert!(matches!(load.await, Err(Error::Cancelled)));
    provider.block_list.store(false, Ordering::SeqCst);
    *provider.registration.lock().unwrap() = Some(handle.clone());
    provider.churn.store(10, Ordering::SeqCst);
    let before = provider.lists.load(Ordering::SeqCst);
    assert!(matches!(
        view.activate_for_async("research", SkillOrigin::User, CancellationToken::new())
            .await,
        Err(Error::Transient)
    ));
    assert_eq!(provider.lists.load(Ordering::SeqCst) - before, 2);
}

#[tokio::test]
async fn opt_in_revalidation_rejects_changed_rank_or_locator_even_with_identical_metadata() {
    struct Relocating(AtomicUsize);
    impl SkillProvider for Relocating {
        fn list(&self) -> Result<SkillObservation> {
            let version = self.0.load(Ordering::SeqCst);
            SkillObservation::try_new(
                vec![SkillCandidate::try_new(
                    skill("unchanged body", true).info.clone(),
                    "local".into(),
                    if version == 1 { 2.0 } else { 1.0 },
                    if version == 2 {
                        Value::String("other-source".into())
                    } else {
                        Value::Null
                    },
                )?],
                true,
            )
        }
        fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
            Ok(skill("unchanged body", true))
        }
        fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
            Ok("reference".into())
        }
    }
    let layers = SkillLayers::try_new(0).unwrap();
    let provider = Arc::new(Relocating(0.into()));
    let registration = layers
        .register_provider(SkillLayer::default(), "local", provider.clone())
        .unwrap();
    let view = layers
        .view(SkillLayer::default())
        .try_with_revalidation(4)
        .unwrap();
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let catalog = view.catalog();
    for version in [1, 2] {
        provider.0.store(version, Ordering::SeqCst);
        registration.invalidate().unwrap();
        assert!(matches!(
            view.activate_for_async("research", SkillOrigin::User, CancellationToken::new())
                .await,
            Err(Error::Integrity)
        ));
        assert!(matches!(
            view.reference_at_async(
                "research",
                "references/a.md",
                &catalog[0].digest,
                CancellationToken::new()
            )
            .await,
            Err(Error::Integrity)
        ));
        assert_eq!(view.catalog(), catalog);
    }
}

#[tokio::test]
async fn partial_selection_preserves_publication_and_checks_policy_before_body_access() {
    let (layers, provider, handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-partial-selection"));
    view.refresh_async(CancellationToken::new()).await.unwrap();
    let published = view.catalog();
    provider.changed.store(true, Ordering::SeqCst);
    provider.partial.store(true, Ordering::SeqCst);
    provider.private.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    assert_eq!(
        view.refresh_selection_async(CancellationToken::new())
            .await
            .unwrap(),
        SkillCatalogRefresh::Incomplete
    );
    assert_eq!(view.catalog(), published);
    assert_ne!(view.selection_catalog(), published);
    assert!(view.selection_catalog_for(SkillOrigin::Model).is_empty());
    assert!(matches!(
        view.activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(provider.loads.load(Ordering::SeqCst), 0);
    let loaded = view
        .activate_for_async("research", SkillOrigin::User, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(loaded.info, view.selection_catalog()[0]);
    assert_eq!(view.catalog(), published);
    assert!(matches!(
        view.reference_at_async(
            "research",
            "references/a.md",
            &published[0].digest,
            CancellationToken::new()
        )
        .await,
        Err(Error::Integrity)
    ));
    assert_eq!(provider.references.load(Ordering::SeqCst), 0);
    assert!(
        view.reference_at_async(
            "research",
            "references/a.md",
            &loaded.info.digest,
            CancellationToken::new()
        )
        .await
        .unwrap()
        .ends_with(":references/a.md")
    );
    // A strict refresh rejects partial data without replacing either snapshot.
    assert!(matches!(
        view.refresh_async(CancellationToken::new()).await,
        Err(Error::Transient)
    ));
    assert_eq!(view.selection_catalog()[0], loaded.info);
    provider.fail.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    assert_eq!(
        view.refresh_selection_async(CancellationToken::new())
            .await
            .unwrap(),
        SkillCatalogRefresh::Incomplete
    );
    assert!(view.selection_catalog().is_empty());
    assert!(
        view.activate_for_async("research", SkillOrigin::User, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(provider.loads.load(Ordering::SeqCst), 1);
    assert_eq!(view.catalog(), published);
}

#[tokio::test]
async fn partial_selection_revalidation_accepts_only_stable_identical_candidates() {
    let (layers, provider, handle) = registry();
    let view = layers
        .view_in(SkillLayer::default(), lookup("kirin-partial-revalidation"))
        .try_with_revalidation(2)
        .unwrap();
    provider.partial.store(true, Ordering::SeqCst);
    view.refresh_selection_async(CancellationToken::new())
        .await
        .unwrap();
    handle.invalidate().unwrap();
    let loaded = view
        .activate_for_async("research", SkillOrigin::User, CancellationToken::new())
        .await
        .unwrap();
    assert!(view.catalog().is_empty());
    provider.block_load.store(true, Ordering::SeqCst);
    let load = view.activate_for_async("research", SkillOrigin::User, CancellationToken::new());
    tokio::pin!(load);
    tokio::select! { result=&mut load=>panic!("unexpected completion: {result:?}"),_=provider.started.notified()=>{} }
    provider.changed.store(true, Ordering::SeqCst);
    handle.invalidate().unwrap();
    provider.release.notify_one();
    assert!(matches!(load.await, Err(Error::Integrity)));
    assert_eq!(view.selection_catalog()[0], loaded.info);
    assert!(view.catalog().is_empty());
}

#[tokio::test]
async fn partial_selection_rejects_collection_churn_and_disposed_reads() {
    let (layers, provider, handle) = registry();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-partial-dispose"));
    provider.partial.store(true, Ordering::SeqCst);
    *provider.registration.lock().unwrap() = Some(handle.clone());
    provider.churn.store(2, Ordering::SeqCst);
    assert!(matches!(
        view.refresh_selection_async(CancellationToken::new()).await,
        Err(Error::Transient)
    ));
    assert!(view.selection_catalog().is_empty());
    assert_eq!(provider.loads.load(Ordering::SeqCst), 0);
    view.refresh_selection_async(CancellationToken::new())
        .await
        .unwrap();
    provider.block_load.store(true, Ordering::SeqCst);
    let load = view.activate_for_async("research", SkillOrigin::User, CancellationToken::new());
    tokio::pin!(load);
    tokio::select! { result=&mut load=>panic!("unexpected completion: {result:?}"),_=provider.started.notified()=>{} }
    handle.dispose().unwrap();
    assert!(matches!(load.await, Err(Error::Integrity)));
    assert_eq!(provider.dropped.load(Ordering::SeqCst), 1);
    assert!(view.catalog().is_empty());
}

#[tokio::test]
async fn shared_partial_loading_histories_match_actual_pinned_model_tool() {
    struct FixtureProvider {
        state: Mutex<Value>,
        bodies: AtomicUsize,
    }
    impl FixtureProvider {
        fn definition(&self) -> ActiveSkill {
            let state = self.state.lock().unwrap();
            let body = state["description"].as_str().unwrap();
            let mut data = skill(body, state["model"].as_bool().unwrap()).into_data();
            let mut info = data.info.into_data();
            info.description = body.into();
            data.info = SkillInfo::try_new(info).unwrap();
            ActiveSkill::try_new(data).unwrap()
        }
    }
    #[async_trait]
    impl AsyncSkillProvider for FixtureProvider {
        async fn list(&self, _: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
            let mode = self.state.lock().unwrap()["mode"]
                .as_str()
                .unwrap()
                .to_owned();
            if mode == "failed" {
                return Err(Error::Transient);
            }
            SkillObservation::try_new(
                vec![SkillCandidate::try_new(
                    self.definition().info.clone(),
                    "fixture".into(),
                    0.0,
                    Value::Null,
                )?],
                mode == "complete",
            )
        }
        async fn get(
            &self,
            _: &SkillCandidate,
            _: &SkillLookup,
            _: CancellationToken,
        ) -> Result<ActiveSkill> {
            self.bodies.fetch_add(1, Ordering::SeqCst);
            Ok(self.definition())
        }
        async fn reference(
            &self,
            _: &SkillCandidate,
            _: &str,
            _: &SkillLookup,
            _: CancellationToken,
        ) -> Result<String> {
            panic!("shared loading fixture never requests references")
        }
    }
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_partial_skill_loading.json")).unwrap();
    assert_eq!(
        fixture["reference_commit"],
        "687f282e8625c6b8d11ff58211a90524be2e4317"
    );
    let layers = SkillLayers::try_new(2).unwrap();
    let provider = Arc::new(FixtureProvider {
        state: Mutex::new(Value::Null),
        bodies: 0.into(),
    });
    let handle = layers
        .register_async_provider(SkillLayer::default(), "fixture", provider.clone())
        .unwrap();
    let view = layers.view_in(SkillLayer::default(), lookup("kirin-shared-partial"));
    let mut published = Vec::new();
    for (index, action) in fixture["actions"].as_array().unwrap().iter().enumerate() {
        let label = format!("action {index}: {action}");
        match action["op"].as_str().unwrap() {
            "set" => {
                *provider.state.lock().unwrap() = action.clone();
                handle.invalidate().unwrap();
            }
            "snapshot" => {
                let snapshot = view.observe_async(CancellationToken::new()).await.unwrap();
                assert_eq!(
                    snapshot.is_complete(),
                    action["complete"].as_bool().unwrap(),
                    "{label}"
                );
                let expected: Vec<_> = action["description"].as_str().into_iter().collect();
                assert_eq!(
                    snapshot
                        .catalog()
                        .iter()
                        .map(|i| i.description.as_str())
                        .collect::<Vec<_>>(),
                    expected,
                    "{label}"
                );
            }
            "load" => {
                let status = view
                    .refresh_selection_async(CancellationToken::new())
                    .await
                    .unwrap();
                if status == SkillCatalogRefresh::Complete {
                    published = view.selection_catalog();
                }
                let result = view
                    .activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
                    .await;
                match action["body"].as_str() {
                    Some(body) => assert_eq!(result.unwrap().instructions, body, "{label}"),
                    None => assert!(result.is_err(), "{label}"),
                }
                assert_eq!(
                    provider.bodies.load(Ordering::SeqCst),
                    action["bodies"].as_u64().unwrap() as usize,
                    "{label}"
                );
                assert_eq!(view.catalog(), published, "{label}");
            }
            op => panic!("unknown shared operation {op}"),
        }
    }
}
