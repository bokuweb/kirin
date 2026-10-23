use super::*;
use kirin_runtime::ScopedRuntime;
use std::sync::{Condvar, Mutex};

#[derive(Default)]
struct ReleaseGate {
    entered: Notify,
    released: Mutex<bool>,
    wake: Condvar,
}
impl ReleaseGate {
    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.wake.notify_all();
    }
}
struct PausedLease {
    lease: Option<Box<dyn SessionLease>>,
    gate: Arc<ReleaseGate>,
    fail: bool,
}
impl SessionLease for PausedLease {}
impl Drop for PausedLease {
    fn drop(&mut self) {
        self.gate.entered.notify_one();
        let released = self.gate.released.lock().unwrap();
        let (released, _) = self
            .gate
            .wake
            .wait_timeout_while(released, std::time::Duration::from_secs(10), |released| {
                !*released
            })
            .unwrap();
        let released = *released;
        drop(self.lease.take());
        assert!(released, "lease-release gate deadline");
        assert!(!self.fail, "lease release failed");
    }
}
struct ReleaseStore {
    store: Arc<FileStore>,
    gate: Arc<ReleaseGate>,
    fail: bool,
}
#[async_trait]
impl CheckpointStore for ReleaseStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        Ok(Box::new(PausedLease {
            lease: Some(self.store.acquire(key).await?),
            gate: self.gate.clone(),
            fail: self.fail,
        }))
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.store.load(key).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        self.store.save(key, expected, checkpoint).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.store.load_revision(key, revision).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn parent_joins_physical_lease_release_after_scope_closure_and_retains_failure() {
    for fail in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::try_new(directory.path()).unwrap());
        let other = FileStore::try_new(directory.path()).unwrap();
        let gate = Arc::new(ReleaseGate::default());
        let host = runtime(Arc::new(ReleaseStore {
            store: store.clone(),
            gate: gate.clone(),
            fail,
        }));
        let parent = ScopedRuntime::try_new(4, 0)
            .unwrap()
            .try_scope(Default::default(), 1)
            .unwrap();
        let (send, receive) = tokio::sync::oneshot::channel();
        let preparation = host
            .try_prepare_durable_session_in(
                &parent,
                "one".into(),
                admission(SessionMode::Create, "/a"),
                move |setup| async move {
                    assert!(send.send(setup.scope().clone()).is_ok());
                    setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                },
            )
            .unwrap();
        deadline(preparation.ready()).await.unwrap();
        let reference = host.get_session("one").unwrap().unwrap();
        let scope = deadline(receive).await.unwrap();
        let closing = tokio::spawn({
            let parent = parent.clone();
            async move { parent.dispose().await }
        });
        deadline(gate.entered.notified()).await;
        assert_eq!(host.get_session("one").unwrap(), Some(reference));
        // The isolated scope has already closed. Parent ownership must still join
        // the backing lease and host slot, rather than only this scope's closure.
        deadline(scope.dispose()).await.unwrap();
        let premature = closing.is_finished();
        let excluded = matches!(other.acquire(&key("one")).await, Err(Error::Conflict));
        gate.release();
        assert!(!premature, "parent returned before physical lease release");
        assert!(excluded, "backing write ownership released prematurely");
        let result = deadline(closing).await.unwrap();
        assert_eq!(result.is_err(), fail);
        assert!(host.get_session("one").unwrap().is_none());
        assert_eq!(deadline(preparation.dispose()).await.is_err(), fail);
        assert_eq!(deadline(parent.dispose()).await.is_err(), fail);
        drop(other.acquire(&key("one")).await.unwrap());
        assert_eq!(store.load(&key("one")).await.unwrap().unwrap().revision, 1);
        // Parent completion released the host admission, even after failed Drop.
        let replacement = host
            .try_prepare_session("one".into(), |setup| async move {
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            })
            .unwrap();
        deadline(replacement.ready()).await.unwrap();
        assert_eq!(host.shutdown().await.is_err(), fail);
    }
}

#[tokio::test]
async fn parent_closure_joins_accepted_store_operations_before_releasing_ownership() {
    for operation in [0, 1] {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let store = Arc::new(super::durable_races::BlockingStore {
            store: MemoryStore::default(),
            entered: entered.clone(),
            release: release.clone(),
            operation,
            fail: false,
        });
        let host = runtime(store.clone());
        let parent = ScopedRuntime::try_new(4, 0)
            .unwrap()
            .try_scope(Default::default(), 1)
            .unwrap();
        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let preparation = host
            .try_prepare_durable_session_in(
                &parent,
                "one".into(),
                admission(SessionMode::Create, "/a"),
                {
                    let called = called.clone();
                    move |setup| async move {
                        called.store(true, std::sync::atomic::Ordering::SeqCst);
                        setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                    }
                },
            )
            .unwrap();
        deadline(entered.notified()).await;
        parent.request_close().unwrap();
        assert!(futures::poll!(Box::pin(parent.dispose())).is_pending());
        assert!(matches!(
            store.store.acquire(&key("one")).await,
            Err(Error::Conflict)
        ));
        release.notify_one();
        deadline(parent.dispose()).await.unwrap();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Cancelled)
        ));
        preparation.dispose().await.unwrap();
        assert_eq!(
            called.load(std::sync::atomic::Ordering::SeqCst),
            operation == 1
        );
        assert_eq!(
            store.store.load(&key("one")).await.unwrap().is_some(),
            operation == 1
        );
        drop(store.store.acquire(&key("one")).await.unwrap());
        host.shutdown().await.unwrap();
    }
}
