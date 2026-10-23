//! Shared completion across current, retired and partially initialized transports.
use kirin_core::{Error, Result};
use std::sync::{Arc, Mutex};
use tokio::{runtime::Handle, sync::watch};

#[derive(Default)]
struct State {
    pending: usize,
    failed: bool,
}
struct Inner {
    state: Mutex<State>,
    changed: watch::Sender<()>,
}
#[derive(Clone)]
pub(super) struct Quiescence {
    inner: Arc<Inner>,
    executor: Handle,
}
impl Quiescence {
    pub(super) fn try_new() -> Result<Self> {
        let executor = Handle::try_current()
            .map_err(|_| Error::Invalid("MCP ownership requires a Tokio runtime".into()))?;
        Ok(Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                changed: watch::channel(()).0,
            }),
            executor,
        })
    }
    pub(super) fn executor(&self) -> &Handle {
        &self.executor
    }
    pub(super) fn try_work(&self) -> Result<Work> {
        let mut state = self.inner.state.lock().map_err(|_| Error::Integrity)?;
        state.pending = state.pending.checked_add(1).ok_or(Error::Integrity)?;
        Ok(Work {
            inner: self.inner.clone(),
            completed: false,
        })
    }
    /// Call only after admission/preparation is closed. Children retain their
    /// parent's completion until they have registered their own cleanup.
    pub(super) async fn wait(&self) -> Result<()> {
        let mut changed = self.inner.changed.subscribe();
        loop {
            changed.borrow_and_update();
            {
                let state = self.inner.state.lock().map_err(|_| Error::Integrity)?;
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
}
pub(super) struct Work {
    inner: Arc<Inner>,
    completed: bool,
}
impl Work {
    pub(super) fn complete(mut self, success: bool) {
        self.completed = success;
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        {
            let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state.failed |= !self.completed;
            state.pending -= 1;
        }
        self.inner.changed.send_replace(());
    }
}
