//! Completion ownership for admitted filesystem work, including detached reads.
use kirin_core::{Error, Result};
use std::sync::{Arc, Mutex};
use tokio::{sync::watch, task::JoinHandle};

#[derive(Default)]
struct State {
    closed: bool,
    pending: usize,
    failed: bool,
}
struct Inner {
    state: Mutex<State>,
    changed: watch::Sender<()>,
}
#[derive(Clone)]
pub(super) struct WorkSet(Arc<Inner>);
impl Default for WorkSet {
    fn default() -> Self {
        Self(Arc::new(Inner {
            state: Mutex::new(State::default()),
            changed: watch::channel(()).0,
        }))
    }
}
impl WorkSet {
    pub(super) fn admit(&self) -> Result<Work> {
        let mut state = self.0.state.lock().map_err(|_| Error::Integrity)?;
        if state.closed {
            return Err(Error::Cancelled);
        }
        state.pending = state.pending.checked_add(1).ok_or(Error::Integrity)?;
        Ok(Work(self.0.clone(), false))
    }
    pub(super) fn close(&self) -> Result<()> {
        self.0.state.lock().map_err(|_| Error::Integrity)?.closed = true;
        Ok(())
    }
    pub(super) async fn wait(&self) -> Result<()> {
        let mut changed = self.0.changed.subscribe();
        loop {
            changed.borrow_and_update();
            {
                let state = self.0.state.lock().map_err(|_| Error::Integrity)?;
                if !state.closed {
                    return Err(Error::Invalid("filesystem work is still open".into()));
                }
                if state.pending == 0 {
                    return if state.failed {
                        Err(Error::Integrity)
                    } else {
                        Ok(())
                    };
                }
            }
            changed.changed().await.map_err(|_| Error::Integrity)?;
        }
    }
    pub(super) fn spawn_blocking<T, F>(&self, function: F) -> Result<JoinHandle<T>>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let executor = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("filesystem work requires Tokio".into()))?;
        let work = self.admit()?;
        Ok(executor.spawn_blocking(move || {
            let result = function();
            work.complete(true);
            result
        }))
    }
}
/// Never clone a receipt: one admitted operation completes exactly once.
pub(super) struct Work(Arc<Inner>, bool);
impl Work {
    /// Children may start after close while this accepted parent still owns work.
    /// Holding the parent prevents a waiter from observing a false empty set.
    pub(super) fn try_child(&self) -> Result<Self> {
        let mut state = self.0.state.lock().map_err(|_| Error::Integrity)?;
        state.pending = state.pending.checked_add(1).ok_or(Error::Integrity)?;
        Ok(Self(self.0.clone(), false))
    }
    pub(super) fn complete(mut self, success: bool) {
        self.1 = success;
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        {
            let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            state.failed |= !self.1;
            state.pending -= 1;
        }
        self.0.changed.send_replace(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn closed_parent_can_retain_cleanup_children_without_false_completion() {
        let set = WorkSet::default();
        let parent = set.admit().unwrap();
        set.close().unwrap();
        assert!(matches!(set.admit(), Err(Error::Cancelled)));
        let child = parent.try_child().unwrap();
        parent.complete(true);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), set.wait())
                .await
                .is_err()
        );
        child.complete(true);
        let (a, b) = tokio::join!(set.wait(), set.wait());
        a.unwrap();
        b.unwrap();
    }

    #[tokio::test]
    async fn failed_work_still_joins_siblings_after_a_waiter_is_cancelled() {
        let set = WorkSet::default();
        let failed = set.admit().unwrap();
        let sibling = set.admit().unwrap();
        set.close().unwrap();
        drop(failed);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), set.wait())
                .await
                .is_err()
        );
        sibling.complete(true);
        for _ in 0..2 {
            assert!(matches!(set.wait().await, Err(Error::Integrity)));
        }
    }

    #[tokio::test]
    async fn normal_read_errors_do_not_fail_teardown_but_panics_do() {
        let set = WorkSet::default();
        assert!(
            set.spawn_blocking(|| Err::<(), _>(Error::Integrity))
                .unwrap()
                .await
                .unwrap()
                .is_err()
        );
        set.close().unwrap();
        set.wait().await.unwrap();
        let set = WorkSet::default();
        assert!(
            set.spawn_blocking(|| panic!("controlled worker panic"))
                .unwrap()
                .await
                .is_err()
        );
        set.close().unwrap();
        assert!(matches!(set.wait().await, Err(Error::Integrity)));
    }

    #[test]
    fn executor_stopped_before_first_poll_records_stable_failure() {
        let set = WorkSet::default();
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let work = set.admit().unwrap();
        executor.spawn(async move {
            work.complete(true);
        });
        set.close().unwrap();
        drop(executor);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                for _ in 0..2 {
                    assert!(matches!(set.wait().await, Err(Error::Integrity)));
                }
            });
    }
}
