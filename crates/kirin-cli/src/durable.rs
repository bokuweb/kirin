//! A durable session holds the backing lease through setup, runs and cleanup.
use async_trait::async_trait;
use kirin_core::*;
use std::sync::Arc;
use tokio::sync::{Mutex, OwnedMutexGuard};

pub(super) struct ClaimedStore {
    store: Arc<dyn CheckpointStore>,
    key: String,
    lease: std::sync::Mutex<Option<Box<dyn SessionLease>>>,
    runs: Arc<Mutex<()>>,
    admission: SessionAdmission,
}
impl ClaimedStore {
    pub async fn try_new(
        store: Arc<dyn CheckpointStore>,
        key: String,
        admission: SessionAdmission,
    ) -> Result<Arc<Self>> {
        let admission = SessionAdmission::try_new(SessionAdmissionData {
            mode: SessionMode::Adopt,
            binding: admission.binding.clone(),
        })?;
        let lease = store.acquire(&key).await?;
        Ok(Arc::new(Self {
            store,
            key,
            lease: std::sync::Mutex::new(Some(lease)),
            runs: Arc::new(Mutex::new(())),
            admission,
        }))
    }
    pub fn close(&self) {
        let lease = self
            .lease
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        drop(lease);
    }
    pub fn admission(&self) -> SessionAdmission {
        self.admission.clone()
    }
    fn check_key(&self, key: &str) -> Result<()> {
        if key == self.key {
            Ok(())
        } else {
            Err(Error::Invalid("foreign durable session".into()))
        }
    }
}
struct RunLease {
    _guard: OwnedMutexGuard<()>,
}
impl SessionLease for RunLease {}

#[async_trait]
impl CheckpointStore for ClaimedStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.check_key(key)?;
        if self.lease.lock().map_err(|_| Error::Integrity)?.is_none() {
            return Err(Error::Cancelled);
        }
        let lease = self
            .runs
            .clone()
            .try_lock_owned()
            .map_err(|_| Error::Conflict)?;
        Ok(Box::new(RunLease { _guard: lease }))
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.check_key(key)?;
        self.store.load(key).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        self.check_key(key)?;
        self.store.save(key, expected, checkpoint).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.check_key(key)?;
        self.store.load_revision(key, revision).await
    }
}
