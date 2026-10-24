use crate::{Active, Inner, Runtime, SessionRef};
use kirin_core::*;
use std::sync::Arc;

pub(super) struct RunObserver<'a> {
    pub inner: &'a Inner,
    pub key: &'a str,
}
pub(super) struct RunObservation {
    pub owner: Option<SessionRef>,
    pub checkpoint: Option<Arc<Checkpoint>>,
}
impl CheckpointObserver for RunObserver<'_> {
    fn observe(&self, checkpoint: &Checkpoint) {
        // Clone and release checkpoint bodies outside the host admission lock.
        let checkpoint = Arc::new(checkpoint.clone());
        let previous = {
            let mut active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
            let (owner, previous) = match active.observations.get_mut(self.key) {
                Some(slot) => (
                    slot.owner.clone(),
                    slot.checkpoint.replace(checkpoint.clone()),
                ),
                None => (None, None),
            };
            let attached =
                owner.and_then(|owner| active.registry.observe(&owner, checkpoint.clone()));
            (previous, attached)
        };
        drop(previous);
        self.inner.changes.send_replace(());
    }
}
impl Active {
    pub(super) fn observed_checkpoint(&self, key: &str) -> Option<Option<Arc<Checkpoint>>> {
        let attached = self.registry.observation(key);
        match attached {
            Some((_, Some(checkpoint))) => Some(Some(checkpoint)),
            attached => self
                .observations
                .get(key)
                .filter(|run| {
                    attached
                        .as_ref()
                        .is_none_or(|(owner, _)| run.owner.as_ref() == Some(owner))
                })
                .map(|run| run.checkpoint.clone()),
        }
    }
}
impl Runtime {
    /// Read a detached live-preferred checkpoint cut within this host's scope.
    /// Active runs publish the validated initial checkpoint and successful commits;
    /// tentative model fragments and uncommitted transitions are excluded. Before
    /// initialization, reads wait for the run to publish or leave unless the
    /// registered generation already holds a cut. Registered sessions retain their
    /// cut until detachment; uninitialized registrations use the supplied adapter.
    /// Dropping a read neither cancels the run nor retains its adapters or lease.
    pub async fn observe_session(
        &self,
        session: &str,
        reader: &dyn SessionReader,
    ) -> Result<Option<SessionObservation>> {
        let scope = self.scope(session.to_owned())?;
        let key = scope.key()?;
        let query = SessionQuery::try_new(SessionQueryData {
            scope: scope.clone(),
            revision: None,
        })?;
        // Subscribe before observing admission, including the post-cold-read check.
        let mut changes = self.inner.changes.subscribe();
        let mut cold: Option<Result<Option<SessionSnapshot>>> = None;
        loop {
            let live = {
                let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
                active.observed_checkpoint(&key)
            };
            match live {
                Some(Some(checkpoint)) => {
                    return SessionObservation::try_new(SessionObservationData {
                        source: SessionObservationSource::Live,
                        scope,
                        checkpoint: checkpoint.as_ref().clone(),
                    })
                    .map(Some);
                }
                Some(None) => changes.changed().await.map_err(|_| Error::Integrity)?,
                None => {
                    if let Some(result) = cold.take() {
                        return result.and_then(|snapshot| {
                            snapshot
                                .map(|snapshot| {
                                    if snapshot.scope != scope {
                                        return Err(Error::Integrity);
                                    }
                                    SessionObservation::try_new(SessionObservationData {
                                        source: SessionObservationSource::Durable,
                                        scope,
                                        checkpoint: snapshot.checkpoint.clone(),
                                    })
                                })
                                .transpose()
                        });
                    }
                    // Recheck live admission even when the cold read failed or
                    // reported absence; either outcome can race a fresher live cut.
                    cold = Some(reader.read(&query).await);
                }
            }
        }
    }
}
