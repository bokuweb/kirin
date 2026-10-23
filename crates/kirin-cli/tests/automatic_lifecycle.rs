use async_trait::async_trait;
use kirin_cli::{
    HostData, Runtime, SessionLifecycle, SessionLifecycleEvent, SessionLifecycleKind as Kind,
    SessionLifecycleRegistry, SessionRef, SessionStartSource,
};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

type Log = Arc<Mutex<Vec<(usize, SessionLifecycleEvent)>>>;
struct Listener {
    id: usize,
    log: Log,
    pause: Option<(Arc<Notify>, Arc<Notify>)>,
}
#[async_trait]
impl SessionLifecycle for Listener {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        let kind = event.kind();
        self.log.lock().unwrap().push((self.id, event));
        if kind == Kind::SessionCreated
            && let Some((entered, release)) = &self.pause
        {
            entered.notify_one();
            deadline(release.notified()).await;
        }
        Ok(())
    }
}
fn listener(id: usize, log: &Log) -> Arc<Listener> {
    Arc::new(Listener {
        id,
        log: log.clone(),
        pause: None,
    })
}
fn host(registry: SessionLifecycleRegistry, store: Arc<dyn CheckpointStore>) -> Runtime {
    Runtime::try_new_scoped_with_lifecycle(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        3,
        registry,
    )
    .unwrap()
}
struct Answer;
#[async_trait]
impl Model for Answer {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: "ready".into(),
            ..Default::default()
        })
    }
}
async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("automatic lifecycle deadline")
}
fn observed(log: &Log, id: usize, session: &SessionRef) -> Vec<Kind> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|(listener, event)| *listener == id && event.session() == session)
        .map(|(_, event)| event.kind())
        .collect()
}

#[tokio::test]
async fn automatic_subjects_isolate_siblings_hosts_and_replacements_and_release_local_listeners() {
    let registry = SessionLifecycleRegistry::try_new(8).unwrap();
    let log = Log::default();
    let global = registry.try_listen(listener(0, &log)).unwrap();
    let first = host(registry.clone(), Arc::new(MemoryStore::default()));
    let second = host(registry, Arc::new(MemoryStore::default()));
    let mut references = vec![];
    let mut preparations = vec![];
    let mut locals = vec![];
    for (index, (host, name)) in [(&first, "one"), (&first, "two"), (&second, "one")]
        .into_iter()
        .enumerate()
    {
        let observer = listener(index + 1, &log);
        locals.push(Arc::downgrade(&observer));
        let preparation = host
            .try_prepare_session(name.into(), move |setup| async move {
                setup.try_listen_lifecycle(observer)?;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            })
            .unwrap();
        deadline(preparation.ready()).await.unwrap();
        references.push(host.get_session(name).unwrap().unwrap());
        preparations.push(preparation);
    }
    for preparation in &preparations {
        deadline(preparation.dispose()).await.unwrap();
    }
    assert!(locals.iter().all(|observer| observer.upgrade().is_none()));
    for (index, reference) in references.iter().enumerate() {
        assert_eq!(
            observed(&log, 0, reference),
            [
                Kind::SessionCreated,
                Kind::AgentCreated,
                Kind::AgentDisposed,
                Kind::SessionDisposed
            ]
        );
        for local in 1..=3 {
            let expected = if local == index + 1 {
                vec![Kind::SessionCreated, Kind::AgentCreated]
            } else {
                vec![]
            };
            assert_eq!(observed(&log, local, reference), expected);
        }
    }
    let replacement = first
        .try_prepare_session("one".into(), |setup| async move {
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    deadline(replacement.ready()).await.unwrap();
    let new = first.get_session("one").unwrap().unwrap();
    assert!(!references.contains(&new));
    assert_eq!(observed(&log, 1, &new), []);
    assert!(global.dispose().unwrap());
    deadline(replacement.dispose()).await.unwrap();
    assert_eq!(
        observed(&log, 0, &new),
        [Kind::SessionCreated, Kind::AgentCreated]
    );
    first.shutdown().await.unwrap();
    second.shutdown().await.unwrap();
}

#[tokio::test]
async fn automatic_dispatch_joins_accepted_snapshot_when_the_session_scope_closes() {
    let registry = SessionLifecycleRegistry::try_new(4).unwrap();
    let log = Log::default();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    registry
        .try_listen(Arc::new(Listener {
            id: 0,
            log: log.clone(),
            pause: Some((entered.clone(), release.clone())),
        }))
        .unwrap();
    let host = host(registry, Arc::new(MemoryStore::default()));
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let observer = listener(1, &log);
    let weak = Arc::downgrade(&observer);
    let preparation = host
        .try_prepare_session("one".into(), move |setup| async move {
            setup.try_listen_lifecycle(observer)?;
            assert!(sender.send(setup.scope().clone()).is_ok());
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    let scope = deadline(receiver).await.unwrap();
    deadline(entered.notified()).await;
    let reference = host.get_session("one").unwrap().unwrap();
    scope.request_close().unwrap();
    assert!(
        weak.upgrade().is_some(),
        "accepted snapshot retains listener"
    );
    assert_eq!(observed(&log, 1, &reference), []);
    release.notify_one();
    assert!(deadline(preparation.ready()).await.is_err());
    deadline(preparation.dispose()).await.unwrap();
    assert_eq!(
        observed(&log, 0, &reference),
        [Kind::SessionCreated, Kind::SessionDisposed]
    );
    assert_eq!(observed(&log, 1, &reference), [Kind::SessionCreated]);
    assert!(weak.upgrade().is_none());
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn durable_create_and_adopt_are_automatically_bound_to_fresh_subjects() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(kirin_store::FileStore::try_new(directory.path()).unwrap());
    let registry = SessionLifecycleRegistry::try_new(4).unwrap();
    let log = Log::default();
    registry.try_listen(listener(0, &log)).unwrap();
    let host = host(registry, store.clone());
    let mut previous = None;
    let mut original = None;
    for (mode, source) in [
        (SessionMode::Create, SessionStartSource::Created),
        (SessionMode::Adopt, SessionStartSource::Resumed),
    ] {
        let local = listener(1, &log);
        let parent = kirin_runtime::ScopedRuntime::try_new(4, 0)
            .unwrap()
            .try_scope(kirin_skills::SkillLayer::default(), 1)
            .unwrap();
        let preparation = host
            .try_prepare_durable_session_in(
                &parent,
                "one".into(),
                SessionAdmission::try_new(SessionAdmissionData {
                    mode,
                    binding: SessionBinding::try_new(SessionBindingData {
                        cwd: "/work".into(),
                        profile: digest("profile"),
                    })
                    .unwrap(),
                })
                .unwrap(),
                move |setup| async move {
                    setup.try_listen_lifecycle(local)?;
                    setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                },
            )
            .unwrap();
        deadline(preparation.ready()).await.unwrap();
        let reference = host.get_session("one").unwrap().unwrap();
        assert_ne!(previous.as_ref(), Some(&reference));
        deadline(preparation.dispose()).await.unwrap();
        assert_eq!(
            observed(&log, 0, &reference),
            [
                Kind::SessionCreated,
                Kind::AgentCreated,
                Kind::AgentDisposed,
                Kind::SessionDisposed
            ]
        );
        assert_eq!(
            observed(&log, 1, &reference),
            [Kind::SessionCreated, Kind::AgentCreated]
        );
        assert!(
            log.lock()
                .unwrap()
                .iter()
                .filter(|(_, event)| event.session() == &reference)
                .all(|(_, event)| event.source() == source)
        );
        let checkpoint = store.load(&reference.scope().key().unwrap()).await.unwrap();
        if mode == SessionMode::Create {
            original = checkpoint;
        } else {
            assert_eq!(checkpoint, original);
        }
        previous = Some(reference);
        deadline(parent.dispose()).await.unwrap();
    }
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn validation_and_failed_setup_reclaim_capacity_without_lifecycle_override() {
    for capacity in [0, 257, usize::MAX] {
        assert!(matches!(
            SessionLifecycleRegistry::try_new(capacity),
            Err(Error::Invalid(_))
        ));
    }
    let registry = SessionLifecycleRegistry::try_new(2).unwrap();
    let log = Log::default();
    registry.try_listen(listener(0, &log)).unwrap();
    let host = host(registry, Arc::new(MemoryStore::default()));
    let weak = Arc::new(Mutex::new(None));
    let destination = weak.clone();
    let failed = host
        .try_prepare_session("one".into(), move |setup| async move {
            let local = listener(1, &Log::default());
            *destination.lock().unwrap() = Some(Arc::downgrade(&local));
            setup.try_listen_lifecycle(local)?;
            assert!(
                setup
                    .try_listen_lifecycle(listener(2, &Log::default()))
                    .is_err()
            );
            assert!(
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_lifecycle(listener(3, &Log::default()))
                    .is_err()
            );
            Err(Error::Adapter("setup failed".into()))
        })
        .unwrap();
    assert!(deadline(failed.ready()).await.is_err());
    deadline(failed.dispose()).await.unwrap();
    assert!(weak.lock().unwrap().as_ref().unwrap().upgrade().is_none());
    assert!(log.lock().unwrap().is_empty());
    let mut stale = None;
    // Exceed topology binding capacity: fresh subjects must not accumulate bindings.
    for _ in 0..260 {
        let previous = stale.take();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let preparation = host
            .try_prepare_session("one".into(), move |setup| async move {
                let receipt = setup.try_listen_lifecycle(listener(1, &Log::default()))?;
                if let Some(previous) = previous {
                    let previous: kirin_runtime::ScopeRegistration = previous;
                    assert!(!previous.dispose()?);
                }
                assert!(sender.send(receipt).is_ok());
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            })
            .unwrap();
        stale = Some(deadline(receiver).await.unwrap());
        deadline(preparation.ready()).await.unwrap();
        deadline(preparation.dispose()).await.unwrap();
    }
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn unconfigured_host_rejects_automatic_listener_registration() {
    let host = Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        Arc::new(MemoryStore::default()),
        1,
    )
    .unwrap();
    let preparation = host
        .try_prepare_session("one".into(), |setup| async move {
            assert!(matches!(
                setup.try_listen_lifecycle(listener(0, &Log::default())),
                Err(Error::Invalid(_))
            ));
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    deadline(preparation.ready()).await.unwrap();
    deadline(preparation.dispose()).await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn lifetime_parent_closes_automatic_sessions_without_selecting_their_subjects() {
    let registry = SessionLifecycleRegistry::try_new(4).unwrap();
    let log = Log::default();
    registry.try_listen(listener(0, &log)).unwrap();
    let host = host(registry, Arc::new(MemoryStore::default()));
    let parent = kirin_runtime::ScopedRuntime::try_new(4, 0)
        .unwrap()
        .try_scope(
            kirin_skills::SkillLayer::try_new(vec!["unrelated-parent".into()]).unwrap(),
            1,
        )
        .unwrap();
    let local = listener(1, &log);
    let preparation = host
        .try_prepare_session_in(&parent, "one".into(), move |setup| async move {
            assert_ne!(
                setup.scope().layer().path(),
                &["unrelated-parent".to_owned()]
            );
            setup.try_listen_lifecycle(local)?;
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    deadline(preparation.ready()).await.unwrap();
    let reference = host.get_session("one").unwrap().unwrap();
    deadline(parent.dispose()).await.unwrap();
    deadline(preparation.dispose()).await.unwrap();
    assert!(host.sessions().unwrap().is_empty());
    assert_eq!(
        observed(&log, 0, &reference),
        [
            Kind::SessionCreated,
            Kind::AgentCreated,
            Kind::AgentDisposed,
            Kind::SessionDisposed
        ]
    );
    assert_eq!(
        observed(&log, 1, &reference),
        [Kind::SessionCreated, Kind::AgentCreated]
    );
    host.shutdown().await.unwrap();
}

struct RejectCreation(Arc<Listener>);
#[async_trait]
impl SessionLifecycle for RejectCreation {
    async fn on_event(
        &self,
        event: SessionLifecycleEvent,
        cancel: CancellationToken,
    ) -> Result<()> {
        let kind = event.kind();
        self.0.on_event(event, cancel).await?;
        if kind == Kind::SessionCreated {
            Err(Error::Adapter("creation rejected".into()))
        } else {
            Ok(())
        }
    }
}
#[tokio::test]
async fn automatic_listener_failure_rolls_back_and_disposes_through_global_listeners() {
    let registry = SessionLifecycleRegistry::try_new(3).unwrap();
    let log = Log::default();
    registry.try_listen(listener(0, &log)).unwrap();
    let host = host(registry, Arc::new(MemoryStore::default()));
    let local = listener(1, &log);
    let weak = Arc::downgrade(&local);
    let preparation = host
        .try_prepare_session("one".into(), move |setup| async move {
            setup.try_listen_lifecycle(Arc::new(RejectCreation(local)))?;
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    assert!(deadline(preparation.ready()).await.is_err());
    deadline(preparation.dispose()).await.unwrap();
    let reference = log.lock().unwrap()[0].1.session().clone();
    assert_eq!(
        observed(&log, 0, &reference),
        [Kind::SessionCreated, Kind::SessionDisposed]
    );
    assert_eq!(observed(&log, 1, &reference), [Kind::SessionCreated]);
    assert!(weak.upgrade().is_none());
    assert!(host.sessions().unwrap().is_empty());
    host.shutdown().await.unwrap();
}

#[test]
fn automatic_host_rejects_invalid_identity_and_capacity() {
    let registry = SessionLifecycleRegistry::try_new(1).unwrap();
    for (principal, capacity) in [("alice", 0), ("alice", 4097), ("", 1)] {
        assert!(matches!(
            Runtime::try_new_scoped_with_lifecycle(
                HostData {
                    principal: principal.into(),
                    tenant: "team".into(),
                    system: "Help".into(),
                    budget: Budget::default(),
                },
                Arc::new(MemoryStore::default()),
                capacity,
                registry.clone()
            ),
            Err(Error::Invalid(_))
        ));
    }
}
