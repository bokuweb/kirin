use async_trait::async_trait;
use kirin_core::*;
use kirin_skills::*;
use serde_json::Value;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

const PRIVATE: &str = "private adapter payload: secret-token /private/path";

#[derive(Default)]
struct Reports(Mutex<Vec<SkillProviderDiagnostic>>);
impl SkillDiagnosticSink for Reports {
    fn report(&self, diagnostic: &SkillProviderDiagnostic) {
        self.0.lock().unwrap().push(diagnostic.clone());
    }
}

#[tokio::test]
async fn host_receives_each_failed_or_partial_attempt_including_refresh() {
    for asynchronous in [false, true] {
        let reports = Arc::new(Reports::default());
        assert!(matches!(
            SkillLayers::try_with_diagnostics(1025, reports.clone()),
            Err(Error::Invalid(_))
        ));
        let registry = SkillLayers::try_with_diagnostics(1, reports.clone()).unwrap();
        let provider = Provider::new();
        let registration = if asynchronous {
            registry.register_async_provider(SkillLayer::default(), "remote", provider.clone())
        } else {
            registry.register_provider(SkillLayer::default(), "remote", provider.clone())
        }
        .unwrap();
        let view = registry.view_in(
            SkillLayer::default(),
            SkillLookup::try_new("/tmp".into()).unwrap(),
        );
        view.refresh_async(CancellationToken::new()).await.unwrap();
        view.refresh_async(CancellationToken::new()).await.unwrap();
        assert!(reports.0.lock().unwrap().is_empty());
        assert_eq!(provider.lists.load(Ordering::SeqCst), 1);
        for mode in [1, 8, 8, 0] {
            provider.mode.store(mode, Ordering::SeqCst);
            registration.invalidate().unwrap();
            reports.0.lock().unwrap().clear();
            let result = view.refresh_async(CancellationToken::new()).await;
            if mode == 0 {
                result.unwrap();
                assert!(reports.0.lock().unwrap().is_empty());
            } else {
                assert!(matches!(result, Err(Error::Transient)));
                let issues = reports.0.lock().unwrap().clone();
                assert_eq!(issues.len(), 1);
                let snapshot = view.observe_async(CancellationToken::new()).await.unwrap();
                assert_eq!(snapshot.diagnostics(), issues);
                assert_eq!(
                    reports.0.lock().unwrap().as_slice(),
                    [issues.clone(), issues].concat()
                );
                // A failed refresh retains the previous complete catalog.
                assert_eq!(view.catalog().len(), 1);
            }
        }
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            view.observe_async(cancelled).await,
            Err(Error::Cancelled)
        ));
        assert!(reports.0.lock().unwrap().is_empty());
    }
}

#[test]
fn diagnostic_callbacks_can_dispose_the_registration_without_registry_locks() {
    #[derive(Default)]
    struct DisposeOnReport {
        handle: Mutex<Option<SkillRegistration>>,
        reports: Reports,
    }
    impl SkillDiagnosticSink for DisposeOnReport {
        fn report(&self, diagnostic: &SkillProviderDiagnostic) {
            self.reports.report(diagnostic);
            if let Some(handle) = self.handle.lock().unwrap().take() {
                assert!(handle.dispose().unwrap());
            }
        }
    }
    let sink = Arc::new(DisposeOnReport::default());
    let topology = ScopeTopology::try_new(1).unwrap();
    let registry =
        SkillLayers::try_with_topology_and_diagnostics(1, topology.clone(), sink.clone()).unwrap();
    let provider = Provider::new();
    provider.mode.store(8, Ordering::SeqCst);
    *sink.handle.lock().unwrap() = Some(
        registry
            .register_provider(SkillLayer::default(), "remote", provider.clone())
            .unwrap(),
    );
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        send.send(registry.view(SkillLayer::default()).observe())
            .unwrap()
    });
    let snapshot = receive
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("diagnostic callback must not deadlock")
        .unwrap();
    // The callback's disposal invalidates attempt one; the retry sees no provider.
    assert!(snapshot.is_complete());
    assert!(snapshot.catalog().is_empty());
    assert!(snapshot.diagnostics().is_empty());
    assert_eq!(sink.reports.0.lock().unwrap().len(), 1);
    assert_eq!(provider.lists.load(Ordering::SeqCst), 1);
    assert_eq!(topology.revision().unwrap(), 2);
}

#[tokio::test]
async fn earlier_attempt_reports_survive_cancellation_without_publishing_a_snapshot() {
    struct CancelOnReport {
        cancel: CancellationToken,
        reports: Reports,
    }
    impl SkillDiagnosticSink for CancelOnReport {
        fn report(&self, diagnostic: &SkillProviderDiagnostic) {
            self.reports.report(diagnostic);
            self.cancel.cancel();
        }
    }
    let sink = Arc::new(CancelOnReport {
        cancel: CancellationToken::new(),
        reports: Reports::default(),
    });
    let registry = SkillLayers::try_with_diagnostics(0, sink.clone()).unwrap();
    let provider = Provider::new();
    provider.mode.store(8, Ordering::SeqCst);
    let _registration = registry
        .register_async_provider(SkillLayer::default(), "remote", provider.clone())
        .unwrap();
    let view = registry.view_in(
        SkillLayer::default(),
        SkillLookup::try_new("/tmp".into()).unwrap(),
    );
    assert!(matches!(
        view.refresh_async(sink.cancel.clone()).await,
        Err(Error::Cancelled)
    ));
    let issues = sink.reports.0.lock().unwrap();
    assert_eq!(issues.len(), 1);
    assert_eq!(
        issues[0].kind(),
        SkillProviderDiagnosticKind::Failed(SkillProviderFailure::Transient)
    );
    assert!(view.catalog().is_empty());
    assert_eq!(provider.lists.load(Ordering::SeqCst), 1);
}
struct Provider {
    mode: AtomicU8,
    lists: AtomicUsize,
}
impl Provider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            mode: 0.into(),
            lists: 0.into(),
        })
    }
    fn observe(&self) -> Result<SkillObservation> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        let mode = self.mode.load(Ordering::SeqCst);
        let error = match mode {
            2 => Some(Error::Invalid(PRIVATE.into())),
            3 => Some(Error::Conflict),
            4 => Some(Error::Integrity),
            5 => Some(Error::Io(std::io::Error::other(PRIVATE))),
            6 => Some(Error::Json(serde_json::from_str::<Value>("{").unwrap_err())),
            7 => Some(Error::Adapter(PRIVATE.into())),
            8 => Some(Error::Transient),
            9 => Some(Error::Cancelled),
            10 => Some(Error::ToolDefinitionChanged),
            11 => Some(Error::ToolDenied(kirin_core::ToolDenial::try_new(PRIVATE)?)),
            _ => None,
        };
        if let Some(error) = error {
            return Err(error);
        }
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                SkillInfo::try_new(SkillInfoData {
                    name: "research".into(),
                    display_name: None,
                    description: "Research".into(),
                    digest: digest("body"),
                    model_invocable: true,
                    user_invocable: true,
                })?,
                "remote".into(),
                1.0,
                Value::Null,
            )?],
            mode == 0,
        )
    }
}
impl SkillProvider for Provider {
    fn list(&self) -> Result<SkillObservation> {
        self.observe()
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        unreachable!()
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        unreachable!()
    }
}
#[async_trait]
impl AsyncSkillProvider for Provider {
    async fn list(&self, _: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
        self.observe()
    }
    async fn get(
        &self,
        _: &SkillCandidate,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<ActiveSkill> {
        unreachable!()
    }
    async fn reference(
        &self,
        _: &SkillCandidate,
        _: &str,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<String> {
        unreachable!()
    }
}

#[tokio::test]
async fn failed_and_partial_providers_have_bounded_diagnostics_without_private_payloads() {
    use SkillProviderDiagnosticKind::{Failed, Incomplete};
    use SkillProviderFailure::*;
    let expected = [
        Incomplete,
        Failed(Invalid),
        Failed(Conflict),
        Failed(Integrity),
        Failed(Io),
        Failed(Json),
        Failed(Adapter),
        Failed(Transient),
        Failed(Cancelled),
        Failed(ToolDefinitionChanged),
        Failed(ToolDenied),
    ];
    for asynchronous in [false, true] {
        let reports = Arc::new(Reports::default());
        let registry = SkillLayers::try_with_diagnostics(1, reports.clone()).unwrap();
        let provider = Provider::new();
        let registration = if asynchronous {
            registry.register_async_provider(SkillLayer::default(), "remote", provider.clone())
        } else {
            registry.register_provider(SkillLayer::default(), "remote", provider.clone())
        }
        .unwrap();
        let view = registry.view_in(
            SkillLayer::default(),
            SkillLookup::try_new(std::env::temp_dir()).unwrap(),
        );
        let old = view.observe_async(CancellationToken::new()).await.unwrap();
        assert!(old.diagnostics().is_empty());
        assert!(reports.0.lock().unwrap().is_empty());
        for (index, kind) in expected.iter().enumerate() {
            provider.mode.store((index + 1) as u8, Ordering::SeqCst);
            registration.invalidate().unwrap();
            let result = if asynchronous {
                view.observe_async(CancellationToken::new()).await
            } else {
                view.observe()
            };
            // Caller/async operation cancellation remains a terminal error.
            if asynchronous && *kind == Failed(Cancelled) {
                assert!(matches!(result, Err(Error::Cancelled)));
                assert!(reports.0.lock().unwrap().is_empty());
                continue;
            }
            let snapshot = result.unwrap();
            assert_eq!(
                std::mem::take(&mut *reports.0.lock().unwrap()),
                snapshot.diagnostics()
            );
            assert!(!snapshot.is_complete());
            assert_eq!(snapshot.incomplete_providers(), &["remote"]);
            assert_eq!(snapshot.diagnostics().len(), 1);
            let issue = &snapshot.diagnostics()[0];
            assert_eq!(issue.provider(), "remote");
            assert_eq!(issue.layer(), &SkillLayer::default());
            assert!(issue.registration_id() > 0);
            assert_eq!(issue.kind(), *kind);
            assert!(!format!("{issue:?}").contains(PRIVATE));
            assert_eq!(snapshot.catalog().len(), usize::from(*kind == Incomplete));
        }
        assert!(
            old.diagnostics().is_empty(),
            "retained snapshots are immutable"
        );
    }
}

#[test]
fn diagnostics_follow_scope_registration_disposal_and_cache_invalidation() {
    let registry = SkillLayers::try_new(2).unwrap();
    let global = Provider::new();
    let child = Provider::new();
    let sibling = Provider::new();
    let branch = SkillLayer::try_new(vec!["agent".into()]).unwrap();
    let global_registration = registry
        .register_provider(SkillLayer::default(), "remote", global.clone())
        .unwrap();
    let child_registration = registry
        .register_provider(branch.clone(), "remote", child.clone())
        .unwrap();
    let _sibling = registry
        .register_provider(
            SkillLayer::try_new(vec!["sibling".into()]).unwrap(),
            "remote",
            sibling.clone(),
        )
        .unwrap();
    let view = registry.view(branch.clone());
    view.refresh().unwrap();
    let last_good = view.catalog();
    global.mode.store(1, Ordering::SeqCst);
    child.mode.store(8, Ordering::SeqCst);
    sibling.mode.store(7, Ordering::SeqCst);
    assert!(
        view.observe().unwrap().diagnostics().is_empty(),
        "completed cache is unchanged until invalidation"
    );
    global_registration.invalidate().unwrap();
    let first = view.observe().unwrap();
    let issues = first.diagnostics();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].layer(), &SkillLayer::default());
    assert_eq!(issues[0].kind(), SkillProviderDiagnosticKind::Incomplete);
    assert_eq!(issues[1].layer(), &branch);
    assert_eq!(
        issues[1].kind(),
        SkillProviderDiagnosticKind::Failed(SkillProviderFailure::Transient)
    );
    assert_ne!(issues[0].registration_id(), issues[1].registration_id());
    let before = global.lists.load(Ordering::SeqCst);
    assert!(view.refresh().is_err());
    assert_eq!(view.catalog(), last_good);
    assert!(
        global.lists.load(Ordering::SeqCst) > before,
        "partial diagnostics cannot enter the cache"
    );
    assert_eq!(sibling.lists.load(Ordering::SeqCst), 0);
    child_registration.dispose().unwrap();
    let replacement = registry
        .register_provider(branch.clone(), "remote", child.clone())
        .unwrap();
    let next = view.observe().unwrap();
    assert_ne!(
        issues[1].registration_id(),
        next.diagnostics()[1].registration_id()
    );
    assert_eq!(
        issues[1].layer(),
        &branch,
        "retained diagnostics still identify the old registration"
    );
    global.mode.store(0, Ordering::SeqCst);
    child.mode.store(0, Ordering::SeqCst);
    replacement.invalidate().unwrap();
    view.refresh().unwrap();
    assert!(view.observe().unwrap().diagnostics().is_empty());
    let before = global.lists.load(Ordering::SeqCst);
    view.observe().unwrap();
    assert_eq!(global.lists.load(Ordering::SeqCst), before);
}

#[test]
fn diagnostic_count_is_bounded_by_the_registration_limit() {
    let registry = SkillLayers::try_new(0).unwrap();
    let provider = Provider::new();
    provider.mode.store(8, Ordering::SeqCst);
    let registrations: Vec<_> = (0..1024)
        .map(|index| {
            registry
                .register_provider(
                    SkillLayer::default(),
                    &format!("remote-{index}"),
                    provider.clone(),
                )
                .unwrap()
        })
        .collect();
    assert!(matches!(
        registry.register_provider(SkillLayer::default(), "overflow", provider),
        Err(Error::Invalid(_))
    ));
    let view = registry.view(SkillLayer::default());
    let snapshot = view.observe().unwrap();
    assert!(!snapshot.is_complete());
    assert_eq!(snapshot.diagnostics().len(), 1024);
    assert_eq!(snapshot.incomplete_providers().len(), 1024);
    let mut identities = std::collections::BTreeSet::new();
    for (index, issue) in snapshot.diagnostics().iter().enumerate() {
        assert_eq!(issue.provider(), format!("remote-{index}"));
        assert!(issue.registration_id() > 0);
        assert!(identities.insert(issue.registration_id()));
        assert_eq!(issue.layer(), &SkillLayer::default());
        assert_eq!(
            issue.kind(),
            SkillProviderDiagnosticKind::Failed(SkillProviderFailure::Transient)
        );
    }
    drop(registrations);
    let empty = view.observe().unwrap();
    assert!(empty.is_complete());
    assert!(empty.diagnostics().is_empty());
    assert_eq!(snapshot.diagnostics().len(), 1024);
}
