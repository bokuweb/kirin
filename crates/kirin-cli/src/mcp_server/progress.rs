//! Request-scoped, coalesced MCP progress. Observation never owns the run.
use crate::{InvocationData, Runtime};
use kirin_core::{Event, EventSink, Result, RunResult};
use rmcp::{RoleServer, model::*, service::RequestContext};
use std::{io::Write, sync::Arc, time::Duration};
use tokio::{sync::watch, time::Instant};

const EVENT_KEY: &str = "io.github.bokuweb/kirin/event";
const OMITTED_KEY: &str = "io.github.bokuweb/kirin/eventOmitted";
const MAX_EVENT_BYTES: usize = 65_536;
// Every value is exactly representable by the MCP SDK's f64 progress field.
const MAX_SEQUENCE: u64 = (1 << 53) - 1;
const INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone)]
struct Snapshot {
    sequence: u64,
    event: Option<Arc<Event>>,
}
impl Snapshot {
    fn try_new(sequence: u64, event: Event) -> Option<Self> {
        if !(1..=MAX_SEQUENCE).contains(&sequence) {
            return None;
        }
        // Count through a bounded writer before allocating a JSON value or retaining
        // the event. Oversized fragments still advance progress, without their body.
        let fits = serde_json::to_writer(
            Limit {
                remaining: MAX_EVENT_BYTES,
            },
            &event,
        )
        .is_ok();
        Some(Self {
            sequence,
            event: fits.then(|| Arc::new(event)),
        })
    }
    fn notification(&self, token: &ProgressToken) -> ProgressNotificationParam {
        let message = match self.event.as_deref().map(|e| e.kind.as_str()) {
            Some("model_started" | "model_attempt_started") => "Generating a response",
            Some("model_delta") => "Receiving a response",
            Some("model_attempt_completed") => "Response received",
            Some("model_attempt_failed") => "Response attempt failed",
            Some("model_attempt_cancelled") => "Response attempt cancelled",
            Some("tool_started") => "Running a tool",
            Some("tool_completed") => "Tool completed",
            Some("checkpoint_committed") => "Checkpoint saved",
            Some("run_finished") => "Execution finished",
            _ => "Agent execution is progressing",
        };
        let mut notification = ProgressNotificationParam::new(token.clone(), self.sequence as f64)
            .with_message(message);
        let mut meta = NotificationMetaObject::new();
        if let Some(event) = &self.event {
            meta.insert(
                EVENT_KEY.into(),
                serde_json::to_value(event).expect("validated event serializes"),
            );
        } else {
            meta.insert(OMITTED_KEY.into(), true.into());
        }
        notification.meta = Some(meta);
        notification
    }
}
struct Limit {
    remaining: usize,
}
impl Write for Limit {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.remaining = self
            .remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("progress event limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
struct ProgressSink {
    tx: watch::Sender<Option<Snapshot>>,
}
impl EventSink for ProgressSink {
    fn emit(&self, event: Event) {
        if self.tx.is_closed() {
            return;
        }
        // The watch write lock serializes numbering and publication even if an
        // adapter emits concurrently. One latest snapshot replaces older ones.
        self.tx.send_if_modified(|state| {
            let next = state.as_ref().map_or(1, |s| s.sequence + 1);
            if let Some(snapshot) = Snapshot::try_new(next, event) {
                *state = Some(snapshot);
                true
            } else {
                false
            }
        });
    }
}

pub(super) async fn invoke(
    runtime: &Runtime,
    input: InvocationData,
    context: RequestContext<RoleServer>,
) -> Result<RunResult> {
    let Some(token) = context.meta.get_progress_token() else {
        return runtime.invoke(input, context.ct).await;
    };
    let (tx, mut rx) = watch::channel(None);
    let run = runtime.invoke_with_events(input, context.ct.clone(), Arc::new(ProgressSink { tx }));
    tokio::pin!(run);
    let mut next = Instant::now();
    loop {
        tokio::select! {
            biased;
            result = &mut run => return result,
            _ = context.ct.cancelled() => return run.await,
            changed = rx.changed() => { if changed.is_err() { return run.await; } }
        }
        tokio::select! {
            biased;
            result = &mut run => return result,
            _ = context.ct.cancelled() => return run.await,
            _ = tokio::time::sleep_until(next) => {}
        }
        // Copy after the throttle wait to publish the most recent observation.
        let snapshot = rx.borrow_and_update().clone().expect("changed snapshot");
        // Once queued in the SDK, a notification cannot be retracted. Finish its
        // send before returning the response: abandoning that future could let
        // the response overtake it in the SDK's separate outgoing channels.
        // The detached runtime keeps executing and committing while this awaits.
        if context
            .peer
            .notify_progress(snapshot.notification(&token))
            .await
            .is_err()
        {
            return run.await;
        }
        next = Instant::now() + INTERVAL;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirin_core::{EventData, ModelDelta, ModelDeltaData};

    fn event(text: String) -> Event {
        Event::try_new(EventData {
            lifecycle: None,
            kind: "model_delta".into(),
            revision: 1,
            model_turns: 1,
            tool_calls: 0,
            tool: None,
            model_attempt: Some(1),
            model_delta: Some(ModelDelta::try_new(ModelDeltaData::Text { text }).unwrap()),
        })
        .unwrap()
    }
    #[test]
    fn event_byte_boundary_counts_json_escaping_and_utf8() {
        let overhead = serde_json::to_vec(&event("x".into())).unwrap().len() - 1;
        for (text, fits) in [
            ("x".repeat(MAX_EVENT_BYTES - overhead), true),
            ("x".repeat(MAX_EVENT_BYTES - overhead + 1), false),
            ("\n".repeat((MAX_EVENT_BYTES - overhead) / 2 + 1), false),
            ("語".repeat((MAX_EVENT_BYTES - overhead) / 3 + 1), false),
        ] {
            let snapshot = Snapshot::try_new(1, event(text)).unwrap();
            assert_eq!(snapshot.event.is_some(), fits);
            let value = serde_json::to_value(
                snapshot.notification(&ProgressToken(NumberOrString::Number(7))),
            )
            .unwrap();
            assert_eq!(value["_meta"].get(EVENT_KEY).is_some(), fits);
            assert_eq!(value["_meta"].get(OMITTED_KEY).is_some(), !fits);
        }
    }
    #[test]
    fn progress_counter_cannot_repeat_after_float_precision_boundary() {
        assert!(Snapshot::try_new(0, event("x".into())).is_none());
        let snapshot = Snapshot::try_new(MAX_SEQUENCE, event("x".into())).unwrap();
        let (tx, rx) = watch::channel(Some(snapshot));
        let sink = ProgressSink { tx };
        sink.emit(event("discarded".into()));
        assert_eq!(rx.borrow().as_ref().unwrap().sequence, MAX_SEQUENCE);
        assert!(Snapshot::try_new(MAX_SEQUENCE + 1, event("x".into())).is_none());
    }
    #[test]
    fn concurrent_publication_coalesces_into_one_monotonically_numbered_slot() {
        let (tx, rx) = watch::channel(None);
        let sink = Arc::new(ProgressSink { tx });
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let sink = sink.clone();
                scope.spawn(move || {
                    for i in 0..100 {
                        sink.emit(event(i.to_string()));
                    }
                });
            }
        });
        assert_eq!(rx.borrow().as_ref().unwrap().sequence, 400);
        drop(rx);
        // A detached observer does not serialize or retain further fragments.
        sink.emit(event("x".repeat(100_000)));
        assert_eq!(sink.tx.borrow().as_ref().unwrap().sequence, 400);
    }
}
