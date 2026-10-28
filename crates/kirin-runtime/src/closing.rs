//! Joined barriers between owner admission closure and registration teardown.
use super::*;
use effects::{Cleanup, invoke, poll_once};
use futures::FutureExt;
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    task::Poll,
};
use tokio::runtime::Handle;

pub(super) struct Hook {
    executor: Handle,
    callback: Cleanup,
}
impl RuntimeScope {
    /// Register a barrier which runs after admission closes and before any of
    /// this owner's registrations are removed. Hooks run once, sequentially in
    /// registration order, outside owner locks. Requires a Tokio executor
    /// and spends one owner slot until closure; hooks cannot be unregistered.
    ///
    /// The synchronous factory begins during closure. Its future is owned by the
    /// admitted executor even when disposal waiters disappear. Error/panic records
    /// failure but still runs remaining hooks and teardown. Executor shutdown
    /// records failure and removes registrations. Keep the executor alive through
    /// disposal. A hook must not await this same owner's disposal, and retaining
    /// the owner in a hook requires explicit disposal to break that ownership cycle.
    pub fn try_before_close<F, Fut>(&self, callback: F) -> Result<()>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let mut ticket = self.0.reserve()?;
        let executor = Handle::try_current()
            .map_err(|_| Error::Invalid("before-close hook requires a Tokio executor".into()))?;
        let hook = Hook {
            executor,
            callback: Box::new(move || callback().boxed()),
        };
        {
            let mut state = self.0.state.lock().map_err(|_| Error::Integrity)?;
            if matches!(state.phase, Phase::Open) {
                state.before_close.push(hook);
                state.pending -= 1;
                ticket.published = true;
                return Ok(());
            }
        }
        drop(ticket);
        Err(Error::Cancelled)
    }
}

pub(super) fn start(records: BTreeMap<u64, Entry>, mut hooks: Vec<Hook>, join: Option<Ticket>) {
    // Lifetime barriers installed before exposing a scope run before user hooks.
    hooks.reverse();
    Drain {
        records,
        hooks,
        join,
        failed: false,
        finished: false,
    }
    .run();
}
struct Drain {
    records: BTreeMap<u64, Entry>,
    hooks: Vec<Hook>,
    join: Option<Ticket>,
    failed: bool,
    finished: bool,
}
impl Drain {
    fn run(mut self) {
        while let Some(hook) = self.hooks.pop() {
            let _entered = hook.executor.enter();
            let mut future = invoke(hook.callback);
            // Combinators may destroy their inner future during polling, outside
            // that inner future's panic guard. Protect the complete outer poll.
            match catch_unwind(AssertUnwindSafe(|| poll_once(&mut future)))
                .unwrap_or(Poll::Ready(Err(Error::Integrity)))
            {
                Poll::Ready(result) => {
                    self.failed |= result.is_err();
                    self.failed |= catch_unwind(AssertUnwindSafe(|| drop(future))).is_err();
                }
                Poll::Pending => {
                    hook.executor.spawn(async move {
                        self.failed |= AssertUnwindSafe(future.as_mut())
                            .catch_unwind()
                            .await
                            .map_or(true, |result| result.is_err());
                        // Future destructors are host code too. A completed hook's
                        // destructor must not skip later barriers or escape disposal.
                        self.failed |= catch_unwind(AssertUnwindSafe(|| drop(future))).is_err();
                        self.run();
                    });
                    return;
                }
            }
        }
        self.finish();
    }
    fn finish(&mut self) {
        while let Some((_, entry)) = self.records.pop_last() {
            // Include adapter destruction in the protected region; a failed
            // provider must not prevent remaining registrations from closing.
            self.failed |= catch_unwind(AssertUnwindSafe(|| {
                let result = match (&entry, &self.join) {
                    (Entry::Child(child), Some(join)) => join.owner.close_child(child),
                    (Entry::Effect(effect), Some(join)) => join.owner.close_effect(effect),
                    _ => entry.dispose().map(|_| ()),
                };
                drop(entry);
                result
            }))
            .map_or(true, |result| result.is_err());
        }
        self.finished = true;
        if let Some(mut join) = self.join.take() {
            join.failed |= self.failed;
            drop(join);
        }
    }
}
impl Drop for Drain {
    fn drop(&mut self) {
        if !self.finished {
            self.failed = true;
            // Interrupted executor work cannot report successful quiescence.
            self.finish();
        }
    }
}
