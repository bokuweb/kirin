//! Bounded periodic filesystem observation tied to one exact registration.
//! Polling also follows removal/recreation of roots without native watch handles.
use crate::{SkillLayer, SkillLayers, SkillRegistration, SkillRegistry};
use kirin_core::{Error, Result};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

/// Scan interval in milliseconds, admitted before any registration or task starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillWatchOptions {
    interval_ms: u64,
}
impl SkillWatchOptions {
    pub fn try_new(interval_ms: u64) -> Result<Self> {
        if !(50..=60_000).contains(&interval_ms) {
            return Err(Error::Invalid("skill watch interval".into()));
        }
        Ok(Self { interval_ms })
    }
    pub fn interval_ms(&self) -> u64 {
        self.interval_ms
    }
}
impl Default for SkillWatchOptions {
    fn default() -> Self {
        Self::try_new(500).expect("default watch interval is valid")
    }
}

/// A failed scan retains the registry's last complete snapshot. Recovery is a
/// change even when the repaired package has the same digest as that snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillWatchStatus {
    Healthy { revision: u64 },
    Unavailable,
}

/// Owns both observation and its source registration. Drop cancels observation,
/// disposes that registration even if handles were cloned, and aborts the task.
/// Already-started blocking filesystem I/O may finish after cancellation; it
/// cannot invalidate a replacement registration. `shutdown` awaits task teardown.
pub struct SkillWatch {
    registration: SkillRegistration,
    cancel: CancellationToken,
    requests: mpsc::Sender<oneshot::Sender<SkillWatchStatus>>,
    status: watch::Receiver<SkillWatchStatus>,
    task: Option<JoinHandle<Result<()>>>,
}
impl SkillWatch {
    pub fn registration(&self) -> &SkillRegistration {
        &self.registration
    }
    /// Subscribe to status changes. The channel closes when observation ends.
    pub fn subscribe(&self) -> watch::Receiver<SkillWatchStatus> {
        self.status.clone()
    }
    /// Request and await an immediate scan, for example after a host-owned write.
    /// The bounded queue applies backpressure to concurrent callers.
    pub async fn rescan(&self) -> Result<SkillWatchStatus> {
        let (send, receive) = oneshot::channel();
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Err(Error::Cancelled),
            result = self.requests.send(send) => result.map_err(|_| Error::Cancelled)?,
        }
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(Error::Cancelled),
            result = receive => result.map_err(|_| Error::Cancelled),
        }
    }
    pub async fn shutdown(mut self) -> Result<()> {
        self.cancel.cancel();
        let disposed = self.registration.dispose();
        if let Some(task) = self.task.take() {
            task.await.map_err(|_| Error::Integrity)??;
        }
        disposed.map(|_| ())
    }
}
impl Drop for SkillWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
        let _ = self.registration.dispose();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl SkillRegistry {
    /// Register this filesystem source and periodically reload it on blocking
    /// workers. At most 64 roots may be observed. A Tokio runtime with time
    /// enabled is required. Admission failures occur before registration.
    /// Required roots must exist during discovery; optional roots may be absent.
    /// Observation follows later removal and recreation of either kind.
    pub fn register_watched(
        &self,
        layers: &SkillLayers,
        layer: SkillLayer,
        name: &str,
        rank: f64,
        options: SkillWatchOptions,
    ) -> Result<SkillWatch> {
        if self.roots.len() > 64 {
            return Err(Error::Invalid("skill watch root limit".into()));
        }
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("skill watch requires Tokio".into()))?;
        let initial = SkillWatchStatus::Healthy {
            revision: self.revision()?,
        };
        let registration = layers.register_source(layer, name, rank, Arc::new(self.clone()))?;
        let lifetime = registration.lifetime()?;
        let cancel = CancellationToken::new();
        let (requests, receive) = mpsc::channel(1);
        let (status, subscription) = watch::channel(initial);
        let worker = Observer {
            registry: self.clone(),
            registration: registration.clone(),
            cancel: cancel.clone(),
            lifetime,
            requests: receive,
            status,
            last: initial,
        };
        let task = runtime.spawn(worker.run(options));
        Ok(SkillWatch {
            registration,
            cancel,
            requests,
            status: subscription,
            task: Some(task),
        })
    }
}

struct Observer {
    registry: SkillRegistry,
    registration: SkillRegistration,
    cancel: CancellationToken,
    lifetime: CancellationToken,
    requests: mpsc::Receiver<oneshot::Sender<SkillWatchStatus>>,
    status: watch::Sender<SkillWatchStatus>,
    last: SkillWatchStatus,
}
impl Observer {
    async fn run(mut self, options: SkillWatchOptions) -> Result<()> {
        let interval = Duration::from_millis(options.interval_ms);
        let mut timer = tokio::time::interval_at(Instant::now() + interval, interval);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let reply = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = self.lifetime.cancelled() => return Ok(()),
                request = self.requests.recv() => match request {
                    Some(reply) => Some(reply),
                    None => return Ok(()),
                },
                _ = timer.tick() => None,
            };
            let registry = self.registry.clone();
            let scan = tokio::task::spawn_blocking(move || registry.reload());
            let outcome = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = self.lifetime.cancelled() => return Ok(()),
                result = scan => result,
            };
            let next = match outcome {
                Ok(Ok(revision)) => SkillWatchStatus::Healthy { revision },
                _ => SkillWatchStatus::Unavailable,
            };
            if self.cancel.is_cancelled() || self.lifetime.is_cancelled() {
                return Ok(());
            }
            if next != self.last {
                if !self.registration.invalidate()? {
                    return Ok(());
                }
                self.status.send_replace(next);
                self.last = next;
            }
            if let Some(reply) = reply {
                let _ = reply.send(next);
            }
        }
    }
}
