//! Async setup and ordered cleanup owned by a runtime scope.
use super::*;
use futures::{FutureExt, future::BoxFuture, task::noop_waker_ref};
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    task::{Context, Poll},
};
use tokio::runtime::Handle;

pub(super) type Cleanup = Box<dyn FnOnce() -> BoxFuture<'static, Result<()>> + Send>;

/// A capability minted for one admitted setup. Up to 256 cleanup callbacks can
/// be collected, including while an owner is waiting for this setup to finish.
/// Calls after setup completion are rejected without running the callback.
pub struct EffectSetup(Arc<Effect>);
impl EffectSetup {
    pub fn defer<F, Fut>(&self, cleanup: F) -> Result<()>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let cleanup: Cleanup = Box::new(move || cleanup().boxed());
        let mut state = self.0.state.lock().map_err(|_| Error::Integrity)?;
        if !matches!(state.phase, EffectPhase::SettingUp) {
            return Err(Error::Cancelled);
        }
        if state.cleanups.len() == 256 {
            return Err(Error::Invalid("effect cleanup capacity exceeded".into()));
        }
        state.cleanups.push(cleanup);
        Ok(())
    }
}

/// Exact shared completion for one effect. Dropping this handle leaves its
/// effect owned by the scope. Repeated disposal joins the same terminal result.
#[derive(Clone)]
pub struct ScopeEffect(Arc<Effect>);
impl ScopeEffect {
    /// Await setup, retaining its original result even after cleanup. Setup
    /// errors, panics and executor shutdown are reported as `Error::Integrity`.
    pub async fn ready(&self) -> Result<()> {
        self.0.wait(false).await
    }
    /// Request cleanup and await setup plus all collected callbacks. Cancelling
    /// this waiter cannot cancel accepted setup or cleanup. One failed callback
    /// does not prevent the remaining callbacks from running.
    pub async fn dispose(&self) -> Result<()> {
        self.0.close(None)?;
        self.0.wait(true).await
    }
}

impl RuntimeScope {
    /// Admit an effect before invoking any user code. Requires a live Tokio
    /// executor, spends one scope slot, and retains that slot through cleanup.
    /// Setup may collect several async cleanups with `EffectSetup::defer`.
    /// They run sequentially in reverse collection order. Separate effects may
    /// finish concurrently; ready callbacks begin in reverse registration order.
    ///
    /// Scope closure joins accepted setup, rollback and cleanup, including work
    /// individually claimed before ancestor closure. Final owner drop requests
    /// the same cleanup. Keep the executor alive until explicit disposal finishes;
    /// shutdown interrupts pending work and records failure instead of success.
    pub fn try_effect<F, Fut>(&self, setup: F) -> Result<ScopeEffect>
    where
        F: FnOnce(EffectSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let ticket = self.0.reserve()?;
        let runtime = Handle::try_current()
            .map_err(|_| Error::Invalid("effect requires a Tokio executor".into()))?;
        let effect = Arc::new(Effect {
            owner: Arc::downgrade(&self.0),
            id: ticket.id,
            runtime,
            changes: watch::channel(()).0,
            state: Mutex::new(EffectState {
                phase: EffectPhase::SettingUp,
                setup: None,
                requested: false,
                failed: false,
                cleanups: vec![],
                join: None,
            }),
        });
        ticket.publish(Entry::Effect(effect.clone()))?;
        effect.start(setup);
        Ok(ScopeEffect(effect))
    }
}

enum EffectPhase {
    SettingUp,
    Ready,
    Cleaning,
    Closed(bool),
}
struct EffectState {
    phase: EffectPhase,
    setup: Option<bool>,
    requested: bool,
    failed: bool,
    cleanups: Vec<Cleanup>,
    join: Option<Ticket>,
}
pub(super) struct Effect {
    owner: Weak<Owner>,
    id: u64,
    runtime: Handle,
    state: Mutex<EffectState>,
    // Wakeups carry no snapshot: a late setup wake cannot overwrite completion.
    changes: watch::Sender<()>,
}
impl Effect {
    fn start<F, Fut>(self: &Arc<Self>, setup: F)
    where
        F: FnOnce(EffectSetup) -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let mut guard = CompletionGuard(Some(self.clone()));
        let _entered = self.runtime.enter();
        let future = catch_unwind(AssertUnwindSafe(|| setup(EffectSetup(self.clone()))));
        let Ok(future) = future else {
            self.setup_finished(false);
            guard.disarm();
            return;
        };
        let mut future = protected(future);
        if let Poll::Ready(result) = poll_once(&mut future) {
            self.setup_finished(result.is_ok());
            guard.disarm();
        } else {
            self.runtime.spawn(async move {
                let success = future.await.is_ok();
                if let Some(effect) = &guard.0 {
                    effect.setup_finished(success);
                }
                guard.disarm();
            });
        }
    }
    fn setup_finished(self: &Arc<Self>, success: bool) {
        let cleanups = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !matches!(state.phase, EffectPhase::SettingUp) {
                return;
            }
            state.setup = Some(success);
            state.failed |= !success;
            state.requested |= !success;
            state.phase = EffectPhase::Ready;
            Self::take_cleanup(&mut state)
        };
        self.changes.send_replace(());
        if let Some(cleanups) = cleanups {
            self.clean(cleanups);
        }
    }
    fn take_cleanup(state: &mut EffectState) -> Option<Vec<Cleanup>> {
        if state.requested && matches!(state.phase, EffectPhase::Ready) {
            state.phase = EffectPhase::Cleaning;
            Some(std::mem::take(&mut state.cleanups))
        } else {
            None
        }
    }
    pub(super) fn close(self: &Arc<Self>, mut join: Option<Ticket>) -> Result<()> {
        let cleanups = {
            let mut state = self.state.lock().map_err(|_| Error::Integrity)?;
            if let EffectPhase::Closed(failed) = state.phase {
                if let Some(join) = &mut join {
                    join.failed |= failed;
                }
                drop(state);
                drop(join);
                return Ok(());
            }
            if join.is_some() {
                if state.join.is_some() {
                    drop(state);
                    if let Some(join) = &mut join {
                        join.failed = true;
                    }
                    return Err(Error::Integrity);
                }
                state.join = join;
            }
            state.requested = true;
            Self::take_cleanup(&mut state)
        };
        if let Some(cleanups) = cleanups {
            self.clean(cleanups);
        }
        Ok(())
    }
    fn clean(self: &Arc<Self>, mut cleanups: Vec<Cleanup>) {
        let _entered = self.runtime.enter();
        let mut success = true;
        while let Some(cleanup) = cleanups.pop() {
            let mut future = invoke(cleanup);
            match poll_once(&mut future) {
                Poll::Ready(result) => success &= result.is_ok(),
                Poll::Pending => {
                    let mut guard = CompletionGuard(Some(self.clone()));
                    self.runtime.spawn(async move {
                        success &= future.await.is_ok();
                        while let Some(cleanup) = cleanups.pop() {
                            success &= invoke(cleanup).await.is_ok();
                        }
                        if let Some(effect) = &guard.0 {
                            effect.finish(success);
                        }
                        guard.disarm();
                    });
                    return;
                }
            }
        }
        self.finish(success);
    }
    fn finish(&self, success: bool) {
        let (failed, mut join, abandoned) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(state.phase, EffectPhase::Closed(_)) {
                return;
            }
            state.failed |= !success;
            let failed = state.failed;
            state.setup.get_or_insert(false);
            state.phase = EffectPhase::Closed(failed);
            (
                failed,
                state.join.take(),
                std::mem::take(&mut state.cleanups),
            )
        };
        // Remove the exact ownership record before freeing its budget. A scope
        // close already holding that record attaches/joins the terminal state.
        if let Some(owner) = self.owner.upgrade() {
            let entry = {
                let mut state = owner
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.failed |= failed;
                state.records.remove(&self.id)
            };
            drop(entry);
        }
        drop(abandoned);
        self.changes.send_replace(());
        if let Some(join) = &mut join {
            join.failed |= failed;
        }
        drop(join);
    }
    async fn wait(&self, completion: bool) -> Result<()> {
        let mut changes = self.changes.subscribe();
        loop {
            changes.borrow_and_update();
            let result = {
                let state = self.state.lock().map_err(|_| Error::Integrity)?;
                if completion {
                    match state.phase {
                        EffectPhase::Closed(failed) => Some(!failed),
                        _ => None,
                    }
                } else {
                    state.setup
                }
            };
            if let Some(success) = result {
                return if success {
                    Ok(())
                } else {
                    Err(Error::Integrity)
                };
            }
            changes.changed().await.map_err(|_| Error::Integrity)?;
        }
    }
}
struct CompletionGuard(Option<Arc<Effect>>);
impl CompletionGuard {
    fn disarm(&mut self) {
        self.0.take();
    }
}
impl Drop for CompletionGuard {
    fn drop(&mut self) {
        if let Some(effect) = &self.0 {
            effect.finish(false);
        }
    }
}
fn protected(
    future: impl Future<Output = Result<()>> + Send + 'static,
) -> BoxFuture<'static, Result<()>> {
    AssertUnwindSafe(future)
        .catch_unwind()
        .map(|r| r.unwrap_or(Err(Error::Integrity)))
        .boxed()
}
pub(super) fn invoke(cleanup: Cleanup) -> BoxFuture<'static, Result<()>> {
    match catch_unwind(AssertUnwindSafe(cleanup)) {
        Ok(future) => protected(future),
        Err(_) => async { Err(Error::Integrity) }.boxed(),
    }
}
pub(super) fn poll_once(future: &mut BoxFuture<'static, Result<()>>) -> Poll<Result<()>> {
    future
        .as_mut()
        .poll(&mut Context::from_waker(noop_waker_ref()))
}
