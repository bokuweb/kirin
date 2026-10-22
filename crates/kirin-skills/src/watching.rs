//! Bounded filesystem observation tied to one exact registration.
//! Native hints and periodic reconciliation share complete-snapshot publication.
mod native;
use crate::{SkillLayer, SkillLayers, SkillRegistration, SkillRegistry};
use kirin_core::{Error, Result};
use native::Native;
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

/// Filesystem observation backend. Native mode retains periodic reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillWatchBackend {
    Polling,
    Native,
}

/// Scan interval in milliseconds, admitted before any registration or task starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillWatchOptions {
    interval_ms: u64,
    backend: SkillWatchBackend,
}
impl SkillWatchOptions {
    pub fn try_new(interval_ms: u64) -> Result<Self> {
        if !(50..=60_000).contains(&interval_ms) {
            return Err(Error::Invalid("skill watch interval".into()));
        }
        Ok(Self {
            interval_ms,
            backend: SkillWatchBackend::Polling,
        })
    }
    /// Use native notifications with a bounded 50 ms coalescing window. The
    /// interval still runs full scans and retries missing/failed watch bindings.
    pub fn try_native(interval_ms: u64) -> Result<Self> {
        let mut options = Self::try_new(interval_ms)?;
        options.backend = SkillWatchBackend::Native;
        Ok(options)
    }
    pub fn backend(&self) -> SkillWatchBackend {
        self.backend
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
    /// Register this filesystem source and observe/reload it on blocking
    /// workers. At most 64 roots may be observed. A Tokio runtime with time
    /// enabled is required. Admission failures occur before registration.
    /// Required roots must exist during discovery; optional roots may be absent.
    /// Observation follows later removal and recreation of either kind.
    /// Native watcher creation/initial binding failures reject before registration;
    /// later binding failures retain periodic scans and are retried on each scan.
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
        let (native, events) = match options.backend {
            SkillWatchBackend::Polling => (None, None),
            SkillWatchBackend::Native => {
                let (native, events) = Native::try_new(&self.roots)?;
                (Some(native), Some(events))
            }
        };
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
            native,
            events,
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
    native: Option<Native>,
    events: Option<mpsc::Receiver<()>>,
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
                _ = next_event(&mut self.events) => {
                    // Fixed window from the first event prevents a busy writer
                    // from postponing scans indefinitely. Cancellation stays live.
                    tokio::select! { biased;
                        _ = self.cancel.cancelled() => return Ok(()),
                        _ = self.lifetime.cancelled() => return Ok(()),
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {},
                    }
                    if let Some(events) = &mut self.events {
                        while events.try_recv().is_ok() {}
                    }
                    None
                },
            };
            let registry = self.registry.clone();
            let mut native = self.native.take();
            let scan = tokio::task::spawn_blocking(move || {
                if let Some(native) = &mut native {
                    // A native failure never prevents periodic reconciliation.
                    // Failed attachments remain absent and retry on the next scan.
                    let _ = native.reconcile();
                }
                (native, registry.reload())
            });
            let outcome = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Ok(()),
                _ = self.lifetime.cancelled() => return Ok(()),
                result = scan => result,
            };
            let next = match outcome {
                Ok((native, result)) => {
                    self.native = native;
                    match result {
                        Ok(revision) => SkillWatchStatus::Healthy { revision },
                        Err(_) => SkillWatchStatus::Unavailable,
                    }
                }
                Err(_) => SkillWatchStatus::Unavailable,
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

async fn next_event(events: &mut Option<mpsc::Receiver<()>>) {
    if let Some(events) = events
        && events.recv().await.is_some()
    {
        return;
    }
    // A closed/missing native channel falls back to the periodic timer rather
    // than busy-looping or silently ending the source registration.
    std::future::pending::<()>().await;
}
