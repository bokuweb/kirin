use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[tokio::test]
async fn admission_failure_never_calls_setup_or_changes_history() {
    let store = Arc::new(MemoryStore::default());
    let host = runtime(store.clone());
    // Missing, legacy-unbound, cwd mismatch, profile mismatch, duplicate create.
    for mode in 0..5 {
        let session = format!("s{mode}");
        let initial = if mode == 0 {
            None
        } else {
            let mut data = super::durable_repair::interrupted_checkpoint().into_data();
            if mode == 1 {
                data.session_binding = None;
            }
            let checkpoint = Checkpoint::try_new(data).unwrap();
            store.save(&key(&session), 0, &checkpoint).await.unwrap();
            store.load(&key(&session)).await.unwrap()
        };
        let request = match mode {
            2 => admission(SessionMode::Adopt, "/b"),
            3 => SessionAdmission::try_new(SessionAdmissionData {
                mode: SessionMode::Adopt,
                binding: SessionBinding::try_new(SessionBindingData {
                    cwd: "/a".into(),
                    profile: digest("other-profile"),
                })
                .unwrap(),
            })
            .unwrap(),
            4 => admission(SessionMode::Create, "/a"),
            _ => admission(SessionMode::Adopt, "/a"),
        };
        let called = Arc::new(AtomicBool::new(false));
        let preparation = host
            .try_prepare_durable_session(session.clone(), request, {
                let called = called.clone();
                move |setup| async move {
                    called.store(true, Ordering::SeqCst);
                    setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                }
            })
            .unwrap();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Integrity)
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(store.load(&key(&session)).await.unwrap(), initial);
        drop(store.acquire(&key(&session)).await.unwrap());
        preparation.dispose().await.unwrap();
    }
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_setup_retains_lease_through_rollback_even_with_retained_setup() {
    let store = Arc::new(MemoryStore::default());
    let host = runtime(store.clone());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
    let preparation = host
        .try_prepare_durable_session("one".into(), admission(SessionMode::Create, "/a"), {
            let entered = entered.clone();
            let release = release.clone();
            move |setup| async move {
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            entered.notify_one();
                            release.notified().await;
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                send.send(setup).unwrap_or_else(|_| panic!("retain setup"));
                Err(Error::Adapter("reject setup".into()))
            }
        })
        .unwrap();
    deadline(entered.notified()).await;
    let retained = receive.recv().await.unwrap();
    assert!(matches!(
        store.acquire(&key("one")).await,
        Err(Error::Conflict)
    ));
    assert!(store.load(&key("one")).await.unwrap().is_none());
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), preparation.ready())
            .await
            .is_err()
    );
    release.notify_one();
    assert!(matches!(
        deadline(preparation.ready()).await,
        Err(Error::Integrity)
    ));
    // A retained trusted capability cannot strand backing ownership after cleanup.
    drop(store.acquire(&key("one")).await.unwrap());
    drop(retained);
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

pub(super) struct BlockingStore {
    pub(super) store: MemoryStore,
    pub(super) entered: Arc<Notify>,
    pub(super) release: Arc<Notify>,
    pub(super) operation: u8,
    pub(super) fail: bool,
}
#[async_trait]
impl CheckpointStore for BlockingStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.store.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        if self.operation == 0 {
            self.entered.notify_one();
            self.release.notified().await;
        }
        self.store.load(key).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        if self.operation == 1 {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if self.fail {
            return Err(Error::Adapter("save rejected".into()));
        }
        self.store.save(key, expected, checkpoint).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.store.load_revision(key, revision).await
    }
}

#[tokio::test]
async fn cancellation_joins_owned_load_and_save_before_cleanup_and_lease_release() {
    for (operation, direct_scope) in [(0, false), (1, false), (1, true)] {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let cleaned = Arc::new(AtomicBool::new(false));
        let called = Arc::new(AtomicBool::new(false));
        let store = Arc::new(BlockingStore {
            store: MemoryStore::default(),
            entered: entered.clone(),
            release: release.clone(),
            operation,
            fail: false,
        });
        let host = runtime(store.clone());
        let (send_scope, mut receive_scope) = tokio::sync::mpsc::unbounded_channel();
        let preparation = host
            .try_prepare_durable_session("one".into(), admission(SessionMode::Create, "/a"), {
                let cleaned = cleaned.clone();
                let called = called.clone();
                move |setup| async move {
                    called.store(true, Ordering::SeqCst);
                    assert!(send_scope.send(setup.scope().clone()).is_ok());
                    setup
                        .scope()
                        .try_effect(move |effect| async move {
                            effect.defer(move || async move {
                                cleaned.store(true, Ordering::SeqCst);
                                Ok(())
                            })?;
                            Ok(())
                        })?
                        .ready()
                        .await?;
                    setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                }
            })
            .unwrap();
        deadline(entered.notified()).await;
        assert!(matches!(
            store.store.acquire(&key("one")).await,
            Err(Error::Conflict)
        ));
        // Dropping a disposal waiter must not cancel the accepted store operation.
        if direct_scope {
            let scope = receive_scope.recv().await.unwrap();
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(10), scope.dispose())
                    .await
                    .is_err()
            );
        } else {
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(10), preparation.dispose())
                    .await
                    .is_err()
            );
        }
        assert!(!cleaned.load(Ordering::SeqCst));
        assert!(matches!(
            host.invoke(input("one"), CancellationToken::new()).await,
            Err(Error::Cancelled)
        ));
        release.notify_one();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Cancelled)
        ));
        preparation.dispose().await.unwrap();
        assert_eq!(called.load(Ordering::SeqCst), operation == 1);
        assert_eq!(cleaned.load(Ordering::SeqCst), operation == 1);
        // A save that crossed the durable boundary survives cancelled publication.
        let committed = store.store.load(&key("one")).await.unwrap();
        assert_eq!(committed.is_some(), operation == 1);
        if let Some(committed) = committed {
            assert_eq!(committed.turn, 0);
        }
        drop(store.store.acquire(&key("one")).await.unwrap());
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn cancelled_adoption_skips_repair_after_load_but_joins_an_accepted_repair_save() {
    for operation in [0, 1] {
        let store = Arc::new(BlockingStore {
            store: MemoryStore::default(),
            entered: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
            operation,
            fail: false,
        });
        store
            .store
            .save(
                &key("one"),
                0,
                &super::durable_repair::interrupted_checkpoint(),
            )
            .await
            .unwrap();
        let before = store.store.load(&key("one")).await.unwrap().unwrap();
        let host = runtime(store.clone());
        let called = Arc::new(AtomicBool::new(false));
        let preparation = host
            .try_prepare_durable_session("one".into(), admission(SessionMode::Adopt, "/a"), {
                let called = called.clone();
                move |setup| async move {
                    called.store(true, Ordering::SeqCst);
                    setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                }
            })
            .unwrap();
        deadline(store.entered.notified()).await;
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), preparation.dispose())
                .await
                .is_err()
        );
        assert!(matches!(
            store.store.acquire(&key("one")).await,
            Err(Error::Conflict)
        ));
        assert_eq!(
            store.store.load(&key("one")).await.unwrap(),
            Some(before.clone())
        );
        store.release.notify_one();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Cancelled)
        ));
        preparation.dispose().await.unwrap();
        assert!(!called.load(Ordering::SeqCst));
        let after = store.store.load(&key("one")).await.unwrap().unwrap();
        if operation == 0 {
            assert_eq!(after, before);
        } else {
            super::durable_repair::assert_repaired(&before, &after);
        }
        drop(store.store.acquire(&key("one")).await.unwrap());
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn failed_repair_save_preserves_history_and_never_calls_setup() {
    let store = Arc::new(BlockingStore {
        store: MemoryStore::default(),
        entered: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        operation: 2,
        fail: true,
    });
    store
        .store
        .save(
            &key("one"),
            0,
            &super::durable_repair::interrupted_checkpoint(),
        )
        .await
        .unwrap();
    let before = store.store.load(&key("one")).await.unwrap().unwrap();
    let host = runtime(store.clone());
    let called = Arc::new(AtomicBool::new(false));
    let preparation = host
        .try_prepare_durable_session("one".into(), admission(SessionMode::Adopt, "/a"), {
            let called = called.clone();
            move |setup| async move {
                called.store(true, Ordering::SeqCst);
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    assert!(matches!(
        deadline(preparation.ready()).await,
        Err(Error::Integrity)
    ));
    assert!(!called.load(Ordering::SeqCst));
    assert_eq!(store.store.load(&key("one")).await.unwrap(), Some(before));
    drop(store.store.acquire(&key("one")).await.unwrap());
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn save_failure_rolls_back_without_publishing_or_holding_the_lease() {
    let store = Arc::new(BlockingStore {
        store: MemoryStore::default(),
        entered: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        operation: 2,
        fail: true,
    });
    let host = runtime(store.clone());
    let preparation = host
        .try_prepare_durable_session(
            "one".into(),
            admission(SessionMode::Create, "/a"),
            |setup| async move {
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            },
        )
        .unwrap();
    assert!(matches!(
        deadline(preparation.ready()).await,
        Err(Error::Integrity)
    ));
    assert!(store.store.load(&key("one")).await.unwrap().is_none());
    drop(store.store.acquire(&key("one")).await.unwrap());
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn separate_hosts_racing_to_create_have_one_owner_and_one_durable_head() {
    let directory = tempfile::tempdir().unwrap();
    let first_store = Arc::new(FileStore::try_new(directory.path()).unwrap());
    let second_store = Arc::new(FileStore::try_new(directory.path()).unwrap());
    let first = runtime(first_store.clone());
    let second = runtime(second_store.clone());
    let prepare = |host: &Runtime| {
        host.try_prepare_durable_session(
            "one".into(),
            admission(SessionMode::Create, "/a"),
            |setup| async move {
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            },
        )
        .unwrap()
    };
    let a = prepare(&first);
    let b = prepare(&second);
    let (a_ready, b_ready) = tokio::join!(a.ready(), b.ready());
    assert_ne!(a_ready.is_ok(), b_ready.is_ok());
    assert!(matches!(
        if a_ready.is_err() { a_ready } else { b_ready },
        Err(Error::Integrity)
    ));
    let cp = first_store.load(&key("one")).await.unwrap().unwrap();
    assert_eq!((cp.revision, cp.turn), (1, 0));
    assert!(matches!(
        second_store.acquire(&key("one")).await,
        Err(Error::Conflict)
    ));
    a.dispose().await.unwrap();
    b.dispose().await.unwrap();
    drop(second_store.acquire(&key("one")).await.unwrap());
    first.shutdown().await.unwrap();
    second.shutdown().await.unwrap();
}

#[tokio::test]
async fn cleanup_failure_still_releases_durable_ownership_and_preserves_history() {
    let store = Arc::new(MemoryStore::default());
    let host = runtime(store.clone());
    let preparation = host
        .try_prepare_durable_session(
            "one".into(),
            admission(SessionMode::Create, "/a"),
            |setup| async move {
                setup
                    .scope()
                    .try_effect(|effect| async move {
                        effect.defer(|| async { Err(Error::Adapter("cleanup failed".into())) })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            },
        )
        .unwrap();
    preparation.ready().await.unwrap();
    let committed = store.load(&key("one")).await.unwrap();
    assert!(matches!(
        deadline(preparation.dispose()).await,
        Err(Error::Integrity)
    ));
    drop(store.acquire(&key("one")).await.unwrap());
    assert_eq!(store.load(&key("one")).await.unwrap(), committed);
    assert!(matches!(host.shutdown().await, Err(Error::Integrity)));
}

struct PanickingLease {
    _owned: Box<dyn SessionLease>,
}
impl SessionLease for PanickingLease {}
impl Drop for PanickingLease {
    fn drop(&mut self) {
        panic!("backing lease release panic");
    }
}
#[derive(Default)]
struct PanickingReleaseStore(MemoryStore);
#[async_trait]
impl CheckpointStore for PanickingReleaseStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        Ok(Box::new(PanickingLease {
            _owned: self.0.acquire(key).await?,
        }))
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.0.load(key).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        self.0.save(key, expected, checkpoint).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.0.load_revision(key, revision).await
    }
}

#[tokio::test]
async fn rejected_admission_reports_backing_lease_release_panic_to_all_cleanup_waiters() {
    let store = Arc::new(PanickingReleaseStore::default());
    let host = runtime(store.clone());
    let preparation = host
        .try_prepare_durable_session(
            "missing".into(),
            admission(SessionMode::Adopt, "/a"),
            |_| async { panic!("rejected admission must skip setup") },
        )
        .unwrap();
    assert!(matches!(
        deadline(preparation.ready()).await,
        Err(Error::Integrity)
    ));
    assert!(matches!(
        deadline(preparation.dispose()).await,
        Err(Error::Integrity)
    ));
    assert!(matches!(host.shutdown().await, Err(Error::Integrity)));
    assert!(matches!(host.shutdown().await, Err(Error::Integrity)));
    drop(store.0.acquire(&key("missing")).await.unwrap());
}
