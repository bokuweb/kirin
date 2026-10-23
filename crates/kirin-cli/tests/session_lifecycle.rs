use async_trait::async_trait;
use futures::FutureExt;
use kirin_cli::{
    HostData, InvocationData, Runtime, SessionLifecycle, SessionLifecycleEvent,
    SessionLifecycleKind as Kind, SessionStartSource as Source,
};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("lifecycle deadline")
}
fn runtime(store: Arc<dyn CheckpointStore>) -> Runtime {
    Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        3,
    )
    .unwrap()
}
fn input(session: &str) -> InvocationData {
    InvocationData {
        session: session.into(),
        prompt: Some("hello".into()),
        ..Default::default()
    }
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

struct Observer {
    host: Runtime,
    log: Arc<Mutex<Vec<String>>>,
    references: Mutex<Vec<kirin_cli::SessionRef>>,
    pause: Option<Kind>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
    fail: Option<Kind>,
    panic: bool,
}
#[async_trait]
impl SessionLifecycle for Observer {
    async fn on_event(
        &self,
        event: SessionLifecycleEvent,
        cancel: CancellationToken,
    ) -> Result<()> {
        assert_eq!(event.scope().principal, "alice");
        assert_eq!(event.scope().tenant, "team");
        assert_eq!(event.scope(), event.session().scope());
        assert_eq!(event.source(), Source::Prepared);
        self.log.lock().unwrap().push(format!("{:?}", event.kind()));
        self.references
            .lock()
            .unwrap()
            .push(event.session().clone());
        // All user code, including callback factories, must run outside host locks.
        assert!(!self.host.cancel(event.scope().session.clone())?);
        if matches!(event.kind(), Kind::SessionCreated | Kind::AgentCreated) {
            assert!(!cancel.is_cancelled());
            assert!(matches!(
                self.host
                    .invoke(input(&event.scope().session), CancellationToken::new())
                    .await,
                Err(Error::Conflict)
            ));
        } else {
            assert!(cancel.is_cancelled());
        }
        if self.pause == Some(event.kind()) {
            self.entered.notify_one();
            deadline(self.release.notified()).await;
        }
        if self.fail == Some(event.kind()) {
            assert!(!self.panic, "lifecycle observer panic");
            return Err(Error::Adapter("lifecycle observer failed".into()));
        }
        Ok(())
    }
}
fn observer(host: &Runtime, pause: Option<Kind>, fail: Option<Kind>, panic: bool) -> Arc<Observer> {
    Arc::new(Observer {
        host: host.clone(),
        log: Arc::new(Mutex::new(vec![])),
        references: Mutex::new(vec![]),
        pause,
        entered: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        fail,
        panic,
    })
}

#[derive(Default)]
struct PausedLoadStore {
    store: MemoryStore,
    entered: Notify,
    release: Notify,
}
#[async_trait]
impl CheckpointStore for PausedLoadStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.store.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.entered.notify_one();
        deadline(self.release.notified()).await;
        self.store.load(key).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        self.store.save(key, expected, checkpoint).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.store.load_revision(key, revision).await
    }
}

#[tokio::test]
async fn disposal_notifications_join_accepted_invocation_io_before_scope_cleanup() {
    let store = Arc::new(PausedLoadStore::default());
    let host = runtime(store.clone());
    let observer = observer(&host, None, None, false);
    let preparation = host
        .try_prepare_session("one".into(), {
            let observer = observer.clone();
            move |setup| async move {
                let log = observer.log.clone();
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            log.lock().unwrap().push("cleanup".into());
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_lifecycle(observer)
            }
        })
        .unwrap();
    deadline(preparation.ready()).await.unwrap();
    let invocation = tokio::spawn({
        let host = host.clone();
        async move { host.invoke(input("one"), CancellationToken::new()).await }
    });
    deadline(store.entered.notified()).await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(25), preparation.dispose())
            .await
            .is_err()
    );
    assert!(!invocation.is_finished());
    assert_eq!(
        *observer.log.lock().unwrap(),
        ["SessionCreated", "AgentCreated"]
    );
    store.release.notify_one();
    assert_eq!(
        deadline(invocation).await.unwrap().unwrap().termination,
        Termination::Cancelled
    );
    deadline(preparation.dispose()).await.unwrap();
    assert_eq!(
        *observer.log.lock().unwrap(),
        [
            "SessionCreated",
            "AgentCreated",
            "cleanup",
            "AgentDisposed",
            "SessionDisposed"
        ]
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn announcements_gate_ready_and_runs_and_disposal_follows_scope_cleanup() {
    let host = runtime(Arc::new(MemoryStore::default()));
    let observer = observer(&host, Some(Kind::AgentCreated), None, false);
    let preparation = host
        .try_prepare_session("one".into(), {
            let observer = observer.clone();
            move |setup| async move {
                let log = observer.log.clone();
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            log.lock().unwrap().push("cleanup".into());
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_lifecycle(observer)
            }
        })
        .unwrap();
    deadline(observer.entered.notified()).await;
    assert!(preparation.ready().now_or_never().is_none());
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Conflict)
    ));
    observer.release.notify_one();
    deadline(preparation.ready()).await.unwrap();
    assert_eq!(
        host.invoke(input("one"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    deadline(preparation.dispose()).await.unwrap();
    preparation.dispose().await.unwrap();
    assert_eq!(
        *observer.log.lock().unwrap(),
        [
            "SessionCreated",
            "AgentCreated",
            "cleanup",
            "AgentDisposed",
            "SessionDisposed"
        ]
    );
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn every_started_announcement_is_paired_after_error_or_panic() {
    for panic in [false, true] {
        for fail in [
            Kind::SessionCreated,
            Kind::AgentCreated,
            Kind::AgentDisposed,
            Kind::SessionDisposed,
        ] {
            let host = runtime(Arc::new(MemoryStore::default()));
            let observer = observer(&host, None, Some(fail), panic);
            let preparation = host
                .try_prepare_session("one".into(), {
                    let observer = observer.clone();
                    move |setup| async move {
                        setup
                            .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                            .try_with_lifecycle(observer)
                    }
                })
                .unwrap();
            let creation_failed = matches!(fail, Kind::SessionCreated | Kind::AgentCreated);
            assert_eq!(
                deadline(preparation.ready()).await.is_err(),
                creation_failed
            );
            for _ in 0..2 {
                assert_eq!(
                    deadline(preparation.dispose()).await.is_err(),
                    !creation_failed
                );
            }
            assert_eq!(host.shutdown().await.is_err(), !creation_failed);
            let expected = if fail == Kind::SessionCreated {
                vec!["SessionCreated", "SessionDisposed"]
            } else {
                vec![
                    "SessionCreated",
                    "AgentCreated",
                    "AgentDisposed",
                    "SessionDisposed",
                ]
            };
            assert_eq!(*observer.log.lock().unwrap(), expected);
            let references = observer.references.lock().unwrap();
            assert_eq!(references.len(), expected.len());
            assert!(
                references
                    .iter()
                    .all(|reference| reference == &references[0])
            );
        }
    }
}

#[tokio::test]
async fn parent_closure_joins_an_accepted_announcement_before_rollback() {
    for pause in [Kind::SessionCreated, Kind::AgentCreated] {
        let host = runtime(Arc::new(MemoryStore::default()));
        let parent = kirin_runtime::ScopedRuntime::try_new(4, 0)
            .unwrap()
            .try_scope(Default::default(), 1)
            .unwrap();
        let observer = observer(&host, Some(pause), None, false);
        let preparation = host
            .try_prepare_session_in(&parent, "one".into(), {
                let observer = observer.clone();
                move |setup| async move {
                    setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_lifecycle(observer)
                }
            })
            .unwrap();
        deadline(observer.entered.notified()).await;
        let closing = tokio::spawn({
            let parent = parent.clone();
            async move { parent.dispose().await }
        });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), preparation.dispose())
                .await
                .is_err()
        );
        assert!(!closing.is_finished());
        assert_eq!(
            observer.log.lock().unwrap().len(),
            if pause == Kind::SessionCreated { 1 } else { 2 }
        );
        observer.release.notify_one();
        deadline(closing).await.unwrap().unwrap();
        assert!(matches!(preparation.ready().await, Err(Error::Cancelled)));
        preparation.dispose().await.unwrap();
        let expected = if pause == Kind::SessionCreated {
            vec!["SessionCreated", "SessionDisposed"]
        } else {
            vec![
                "SessionCreated",
                "AgentCreated",
                "AgentDisposed",
                "SessionDisposed",
            ]
        };
        assert_eq!(*observer.log.lock().unwrap(), expected);
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn cancelled_waiters_and_last_handle_drop_do_not_abandon_disposal_events() {
    let host = runtime(Arc::new(MemoryStore::default()));
    let observer = observer(&host, Some(Kind::AgentDisposed), None, false);
    let preparation = host
        .try_prepare_session("one".into(), {
            let observer = observer.clone();
            move |setup| async move {
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_lifecycle(observer)
            }
        })
        .unwrap();
    preparation.ready().await.unwrap();
    drop(preparation);
    deadline(observer.entered.notified()).await;
    assert!(matches!(
        host.try_prepare_session("one".into(), |_| async { panic!("reserved") }),
        Err(Error::Conflict)
    ));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(25), host.shutdown())
            .await
            .is_err()
    );
    assert_eq!(
        *observer.log.lock().unwrap(),
        ["SessionCreated", "AgentCreated", "AgentDisposed"]
    );
    observer.release.notify_one();
    deadline(host.shutdown()).await.unwrap();
    assert_eq!(
        *observer.log.lock().unwrap(),
        [
            "SessionCreated",
            "AgentCreated",
            "AgentDisposed",
            "SessionDisposed"
        ]
    );
}

#[tokio::test]
async fn duplicate_observer_and_failed_commit_never_announce() {
    for duplicate in [false, true] {
        let host = runtime(Arc::new(MemoryStore::default()));
        let observer = observer(&host, None, None, false);
        let preparation = host
            .try_prepare_session("one".into(), {
                let observer = observer.clone();
                move |setup| async move {
                    let prepared = setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_lifecycle(observer.clone())?;
                    if duplicate {
                        prepared.try_with_lifecycle(observer)
                    } else {
                        prepared.try_with_commit(|| Err(Error::Adapter("commit failed".into())))
                    }
                }
            })
            .unwrap();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Integrity)
        ));
        preparation.dispose().await.unwrap();
        assert!(observer.log.lock().unwrap().is_empty());
        host.shutdown().await.unwrap();
    }
}

struct DurableObserver {
    store: Arc<kirin_store::FileStore>,
    source: Source,
    log: Arc<Mutex<Vec<Kind>>>,
    references: Arc<Mutex<Vec<kirin_cli::SessionRef>>>,
}
#[async_trait]
impl SessionLifecycle for DurableObserver {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        assert_eq!(event.source(), self.source);
        let key = event.scope().key()?;
        let checkpoint = self
            .store
            .load(&key)
            .await?
            .expect("committed before creation");
        assert_eq!(checkpoint.revision, 1);
        let lease = self.store.acquire(&key).await;
        if matches!(event.kind(), Kind::SessionCreated | Kind::AgentCreated) {
            assert!(matches!(lease, Err(Error::Conflict)));
        } else {
            drop(lease.expect("physical backing lease released before disposal events"));
        }
        self.log.lock().unwrap().push(event.kind());
        self.references
            .lock()
            .unwrap()
            .push(event.session().clone());
        Ok(())
    }
}
#[tokio::test]
async fn durable_creation_and_adoption_announce_after_persistence_and_dispose_after_lease_release()
{
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(kirin_store::FileStore::try_new(directory.path()).unwrap());
    let competing = Arc::new(kirin_store::FileStore::try_new(directory.path()).unwrap());
    let host = runtime(store);
    let references = Arc::new(Mutex::new(vec![]));
    for (mode, source) in [
        (SessionMode::Create, Source::Created),
        (SessionMode::Adopt, Source::Resumed),
    ] {
        let log = Arc::new(Mutex::new(vec![]));
        let observer = Arc::new(DurableObserver {
            store: competing.clone(),
            source,
            log: log.clone(),
            references: references.clone(),
        });
        let preparation = host
            .try_prepare_durable_session(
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
                    setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_lifecycle(observer)
                },
            )
            .unwrap();
        deadline(preparation.ready()).await.unwrap();
        let current = host.get_session("one").unwrap().unwrap();
        deadline(preparation.dispose()).await.unwrap();
        let issued = references.lock().unwrap();
        assert!(
            issued[issued.len() - 4..]
                .iter()
                .all(|reference| reference == &current)
        );
        if mode == SessionMode::Adopt {
            assert_ne!(issued[0], current);
        }
        assert_eq!(
            *log.lock().unwrap(),
            [
                Kind::SessionCreated,
                Kind::AgentCreated,
                Kind::AgentDisposed,
                Kind::SessionDisposed
            ]
        );
    }
    host.shutdown().await.unwrap();
}

struct PanickingFactory {
    fail: Kind,
    log: Arc<Mutex<Vec<Kind>>>,
}
// Implement the expanded async-trait signature to panic before returning a
// future, rather than merely panicking when that future is first polled.
impl SessionLifecycle for PanickingFactory {
    fn on_event<'life0, 'async_trait>(
        &'life0 self,
        event: SessionLifecycleEvent,
        _: CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.log.lock().unwrap().push(event.kind());
        assert_ne!(event.kind(), self.fail, "callback factory panic");
        Box::pin(async { Ok(()) })
    }
}
#[tokio::test]
async fn callback_factory_panics_are_contained_without_skipping_paired_disposal() {
    for fail in [
        Kind::SessionCreated,
        Kind::AgentCreated,
        Kind::AgentDisposed,
        Kind::SessionDisposed,
    ] {
        let host = runtime(Arc::new(MemoryStore::default()));
        let log = Arc::new(Mutex::new(vec![]));
        let observer = Arc::new(PanickingFactory {
            fail,
            log: log.clone(),
        });
        let preparation = host
            .try_prepare_session("one".into(), move |setup| async move {
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_lifecycle(observer)
            })
            .unwrap();
        let creation_failed = matches!(fail, Kind::SessionCreated | Kind::AgentCreated);
        assert_eq!(
            deadline(preparation.ready()).await.is_err(),
            creation_failed
        );
        assert_eq!(
            deadline(preparation.dispose()).await.is_err(),
            !creation_failed
        );
        assert_eq!(host.shutdown().await.is_err(), !creation_failed);
        let expected = if fail == Kind::SessionCreated {
            vec![Kind::SessionCreated, Kind::SessionDisposed]
        } else {
            vec![
                Kind::SessionCreated,
                Kind::AgentCreated,
                Kind::AgentDisposed,
                Kind::SessionDisposed,
            ]
        };
        assert_eq!(*log.lock().unwrap(), expected);
    }
}

struct PanickingDrop(Arc<Mutex<Vec<Kind>>>);
#[async_trait]
impl SessionLifecycle for PanickingDrop {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        self.0.lock().unwrap().push(event.kind());
        Ok(())
    }
}
impl Drop for PanickingDrop {
    fn drop(&mut self) {
        panic!("observer destructor failed");
    }
}
#[tokio::test]
async fn observer_destructor_failure_is_joined_and_does_not_strand_parent_or_host_slots() {
    let host = runtime(Arc::new(MemoryStore::default()));
    let parent = kirin_runtime::ScopedRuntime::try_new(4, 0)
        .unwrap()
        .try_scope(Default::default(), 1)
        .unwrap();
    let log = Arc::new(Mutex::new(vec![]));
    let observer = Arc::new(PanickingDrop(log.clone()));
    let preparation = host
        .try_prepare_session_in(&parent, "one".into(), move |setup| async move {
            setup
                .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                .try_with_lifecycle(observer)
        })
        .unwrap();
    preparation.ready().await.unwrap();
    for _ in 0..2 {
        assert!(matches!(
            deadline(preparation.dispose()).await,
            Err(Error::Integrity)
        ));
    }
    assert_eq!(
        *log.lock().unwrap(),
        [
            Kind::SessionCreated,
            Kind::AgentCreated,
            Kind::AgentDisposed,
            Kind::SessionDisposed
        ]
    );
    // Failed ownership must release its admission budget before disposal returns.
    let effect = parent.try_effect(|_| async { Ok(()) }).unwrap();
    effect.dispose().await.unwrap();
    let replacement = host
        .try_prepare_session("one".into(), |setup| async move {
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    replacement.ready().await.unwrap();
    preparation.dispose().await.unwrap_err();
    assert_eq!(
        host.invoke(input("one"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    replacement.dispose().await.unwrap();
    assert!(matches!(parent.dispose().await, Err(Error::Integrity)));
    assert!(matches!(host.shutdown().await, Err(Error::Integrity)));
}

#[tokio::test]
async fn scope_cleanup_failure_still_delivers_both_disposal_notifications() {
    let host = runtime(Arc::new(MemoryStore::default()));
    let observer = observer(&host, None, None, false);
    let preparation = host
        .try_prepare_session("one".into(), {
            let observer = observer.clone();
            move |setup| async move {
                setup
                    .scope()
                    .try_effect(|effect| async move {
                        effect.defer(|| async { Err(Error::Adapter("cleanup failed".into())) })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_lifecycle(observer)
            }
        })
        .unwrap();
    preparation.ready().await.unwrap();
    assert!(matches!(
        deadline(preparation.dispose()).await,
        Err(Error::Integrity)
    ));
    assert_eq!(
        *observer.log.lock().unwrap(),
        [
            "SessionCreated",
            "AgentCreated",
            "AgentDisposed",
            "SessionDisposed"
        ]
    );
    assert!(matches!(host.shutdown().await, Err(Error::Integrity)));
}
