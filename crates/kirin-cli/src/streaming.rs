//! Bounded host observations; losing the reader never abandons the run owner.
mod headless;
mod json_lines;
use crate::{InvocationData, Runtime, http_error};
use axum::{
    Json,
    extract::State,
    response::{
        IntoResponse, Response, Sse,
        sse::{Event as SseEvent, KeepAlive},
    },
};
pub use headless::write_headless_error;
use kirin_core::*;
use serde::Serialize;
use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{
    sync::{Notify, mpsc},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

const MAX_EVENTS: usize = 64;
const MAX_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationStreamError {
    EventLagged,
    Cancelled,
    RuntimeError,
}
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InvocationStreamItem {
    Event { event: Event },
    Result { result: RunResult },
    Error { code: InvocationStreamError },
}
struct Queued {
    event: Event,
    bytes: usize,
}
#[derive(Default)]
struct StateData {
    bytes: AtomicUsize,
    lagged: AtomicBool,
    wake: Notify,
}
struct QueueSink {
    tx: mpsc::Sender<Queued>,
    state: Arc<StateData>,
    committed_only: bool,
}
impl QueueSink {
    fn lag(&self) {
        self.state.lagged.store(true, Ordering::Release);
        self.state.wake.notify_one();
    }
}
impl EventSink for QueueSink {
    fn emit(&self, event: Event) {
        if self.committed_only
            && !matches!(
                event.kind.as_str(),
                "checkpoint_committed" | "run_lifecycle"
            )
        {
            return;
        }
        if self.tx.is_closed() || self.state.lagged.load(Ordering::Acquire) {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&event).map(|v| v.len()) else {
            self.lag();
            return;
        };
        if self
            .state
            .bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                current.checked_add(bytes).filter(|n| *n <= MAX_BYTES)
            })
            .is_err()
        {
            self.lag();
            return;
        }
        if let Err(error) = self.tx.try_send(Queued { event, bytes }) {
            self.state.bytes.fetch_sub(bytes, Ordering::AcqRel);
            if matches!(error, mpsc::error::TrySendError::Full(_)) {
                self.lag();
            }
        }
    }
}
/// Created only after complete input validation and session admission by `Runtime::try_stream`.
/// Dropping it detaches observation. The run continues; use `Runtime::cancel` explicitly.
pub struct InvocationStream {
    rx: mpsc::Receiver<Queued>,
    task: JoinHandle<Result<RunResult>>,
    state: Arc<StateData>,
    done: bool,
}
impl Runtime {
    pub fn try_stream(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
    ) -> Result<InvocationStream> {
        self.try_stream_admitted(data, cancel, false, None, None)
    }
    /// Stream a run with a host-owned inbox bound to this session. Dropping
    /// the stream leaves both the run and its inbox active until completion.
    pub fn try_stream_with_steering(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        steering: Arc<Steering>,
    ) -> Result<InvocationStream> {
        self.try_stream_admitted(data, cancel, false, None, Some(steering))
    }
    fn try_stream_admitted(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        committed_only: bool,
        admission: Option<kirin_core::SessionAdmission>,
        steering: Option<Arc<Steering>>,
    ) -> Result<InvocationStream> {
        let (tx, rx) = mpsc::channel(MAX_EVENTS);
        let state = Arc::new(StateData::default());
        let task = self.start_admitted(
            data,
            cancel,
            Arc::new(QueueSink {
                tx,
                state: state.clone(),
                committed_only,
            }),
            admission,
            steering,
        )?;
        Ok(InvocationStream {
            rx,
            task,
            state,
            done: false,
        })
    }
}
impl InvocationStream {
    /// Ordered events followed by one result/error. After overflow, a single
    /// `event_lagged` terminates delivery; it does not imply the run was cancelled.
    pub async fn recv(&mut self) -> Option<InvocationStreamItem> {
        if self.done {
            return None;
        }
        loop {
            if self.state.lagged.load(Ordering::Acquire) {
                self.done = true;
                self.rx.close();
                // Release buffered payloads even if callers retain the exhausted stream.
                while let Ok(queued) = self.rx.try_recv() {
                    self.state.bytes.fetch_sub(queued.bytes, Ordering::AcqRel);
                }
                return Some(InvocationStreamItem::Error {
                    code: InvocationStreamError::EventLagged,
                });
            }
            let queued = tokio::select! {biased; _=self.state.wake.notified()=>continue, queued=self.rx.recv()=>queued};
            if let Some(queued) = queued {
                self.state.bytes.fetch_sub(queued.bytes, Ordering::AcqRel);
                return Some(InvocationStreamItem::Event {
                    event: queued.event,
                });
            }
            if self.state.lagged.load(Ordering::Acquire) {
                continue;
            }
            let outcome = (&mut self.task).await;
            self.done = true;
            return Some(match outcome {
                Ok(Ok(result)) => InvocationStreamItem::Result { result },
                Ok(Err(Error::Cancelled)) => InvocationStreamItem::Error {
                    code: InvocationStreamError::Cancelled,
                },
                _ => InvocationStreamItem::Error {
                    code: InvocationStreamError::RuntimeError,
                },
            });
        }
    }
}
pub(super) async fn invoke(
    State(runtime): State<Runtime>,
    Json(data): Json<InvocationData>,
) -> Response {
    let stream = match runtime.try_stream(data, CancellationToken::new()) {
        Ok(stream) => stream,
        Err(error) => return http_error(error),
    };
    let events = futures::stream::unfold(stream, |mut stream| async move {
        let item = stream.recv().await?;
        // All payloads contain validated domain values or a closed, redacted error code.
        let (name, data) = match item {
            InvocationStreamItem::Event { event } => {
                ("runtime_event", serde_json::to_string(&event))
            }
            InvocationStreamItem::Result { result } => ("result", serde_json::to_string(&result)),
            InvocationStreamItem::Error { code } => (
                "error",
                serde_json::to_string(&serde_json::json!({"error":code})),
            ),
        };
        let event = match data {
            Ok(data) => SseEvent::default().event(name).data(data),
            Err(_) => SseEvent::default()
                .event("error")
                .data("{\"error\":\"runtime_error\"}"),
        };
        Some((Ok::<_, Infallible>(event), stream))
    });
    Sse::new(events)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::VecDeque;
    fn observation(size: usize) -> Event {
        Event::try_new(EventData {
            lifecycle: None,
            kind: "model_delta".into(),
            revision: 0,
            model_turns: 1,
            tool_calls: 0,
            tool: None,
            model_attempt: Some(1),
            model_delta: Some(
                ModelDelta::try_new(ModelDeltaData::Text {
                    text: "x".repeat(size),
                })
                .unwrap(),
            ),
        })
        .unwrap()
    }
    fn wire_size(size: usize) -> usize {
        // Independent wire shape; neither queue code nor its size-accounting helper is used.
        format!("{{\"kind\":\"model_delta\",\"revision\":0,\"model_turns\":1,\"tool_calls\":0,\"tool\":null,\"model_attempt\":1,\"model_delta\":{{\"type\":\"text\",\"text\":\"{}\"}}}}","x".repeat(size)).len()
    }
    #[test]
    fn queue_limits_are_inclusive() {
        for sizes in [vec![1; 64], vec![MAX_BYTES - wire_size(0)]] {
            let (tx, mut rx) = mpsc::channel(MAX_EVENTS);
            let state = Arc::new(StateData::default());
            let sink = QueueSink {
                committed_only: false,
                tx,
                state: state.clone(),
            };
            for size in sizes {
                sink.emit(observation(size));
            }
            assert!(!state.lagged.load(Ordering::Acquire));
            sink.emit(observation(1));
            assert!(state.lagged.load(Ordering::Acquire));
            while let Ok(event) = rx.try_recv() {
                state.bytes.fetch_sub(event.bytes, Ordering::AcqRel);
            }
            assert_eq!(state.bytes.load(Ordering::Acquire), 0);
        }
    }
    #[test]
    fn committed_projection_filters_attempts_before_queue_accounting() {
        let (tx, mut rx) = mpsc::channel(MAX_EVENTS);
        let state = Arc::new(StateData::default());
        let sink = QueueSink {
            tx,
            state: state.clone(),
            committed_only: true,
        };
        for _ in 0..128 {
            sink.emit(observation(100_000));
        }
        assert!(!state.lagged.load(Ordering::Acquire));
        assert_eq!(state.bytes.load(Ordering::Acquire), 0);
        assert!(rx.try_recv().is_err());
        let checkpoint = Event::try_new(EventData {
            lifecycle: None,
            kind: "checkpoint_committed".into(),
            revision: 1,
            model_turns: 0,
            tool_calls: 0,
            tool: None,
            model_attempt: None,
            model_delta: None,
        })
        .unwrap();
        sink.emit(checkpoint);
        assert_eq!(rx.try_recv().unwrap().event.revision, 1);
    }
    proptest! {
        #![proptest_config(ProptestConfig {cases:64,..ProptestConfig::default()})]
        #[test]
        fn queue_histories_match_independent_count_byte_and_overflow_state(commands in prop::collection::vec((0u8..6,prop_oneof![Just(1usize),Just(4096),Just(100_000),Just(1_048_576)]),1..129)) {
            let (tx,mut rx)=mpsc::channel(MAX_EVENTS);
            let state=Arc::new(StateData::default());
            let sink=QueueSink {tx,state:state.clone(),committed_only:false};
            let mut queue=VecDeque::new();
            let mut bytes=0usize;
            let mut lagged=false;
            let mut closed=false;
            for (step,(command,size)) in commands.into_iter().enumerate() {
                match command {
                    0..=2=> {
                        let n=wire_size(size);
                        if !lagged && !closed {
                            if queue.len()==64 || bytes+n>1_048_576 {lagged=true;}
                            else {queue.push_back(size);bytes+=n;}
                        }
                        sink.emit(observation(size));
                    }
                    3|4=> {
                        let actual=rx.try_recv().ok();
                        match queue.pop_front() {
                            Some(expected)=>{let actual=actual.expect("missing event");assert_eq!(actual.bytes,wire_size(expected));assert!(matches!(actual.event.model_delta.as_ref().unwrap().to_data(),ModelDeltaData::Text {text} if text=="x".repeat(expected)));state.bytes.fetch_sub(actual.bytes,Ordering::AcqRel);bytes-=wire_size(expected);},
                            None=>assert!(actual.is_none()),
                        }
                    }
                    5=>{closed=true;rx.close();}
                    _=>unreachable!(),
                }
                prop_assert_eq!(state.bytes.load(Ordering::Acquire),bytes,"step {}",step);
                prop_assert_eq!(state.lagged.load(Ordering::Acquire),lagged,"step {}",step);
                prop_assert_eq!(rx.len(),queue.len(),"step {}",step);
            }
        }
    }
}
