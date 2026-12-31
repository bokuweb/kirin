use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, InvocationStreamItem, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Gated {
    entered: Notify,
    release: Notify,
    calls: AtomicUsize,
}
#[async_trait]
impl Model for Gated {
    async fn complete(&self, r: ModelRequest, c: CancellationToken) -> Result<ModelResponse> {
        self.complete_streaming(r, c, &NoModelObserver).await
    }
    async fn complete_streaming(
        &self,
        _: ModelRequest,
        c: CancellationToken,
        o: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        o.emit(ModelDelta::try_new(ModelDeltaData::Reasoning {
            text: "計画\n秘密".into(),
        })?);
        o.emit(ModelDelta::try_new(ModelDeltaData::Text {
            text: "本文\n続き".into(),
        })?);
        self.entered.notify_one();
        tokio::select! { biased; _=c.cancelled()=>Err(Error::Cancelled), _=self.release.notified()=> ModelResponse::try_new(ModelResponseData {text:"answer".into(),..Default::default()}) }
    }
}
fn runtime(model: Arc<dyn Model>, store: Arc<dyn CheckpointStore>) -> Runtime {
    Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        model,
        Arc::new(McpTools::default()),
        store,
        None,
    )
    .unwrap()
}
fn input(session: &str) -> InvocationData {
    InvocationData {
        session: session.into(),
        prompt: Some("hello".into()),
        ..Default::default()
    }
}
async fn deadline<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(10), f)
        .await
        .expect("deadline")
}

#[tokio::test]
async fn scoped_steering_reaches_only_the_selected_invocation() {
    let model = Arc::new(Gated::default());
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model.clone(), store.clone());
    let scope = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "report".into(),
    })
    .unwrap();
    let inbox = Arc::new(Steering::new(scope.clone()).with_batch_interruption());
    inbox.try_submit("Totals only").unwrap();
    assert!(matches!(
        runtime.try_stream_with_steering(input("other"), CancellationToken::new(), inbox.clone()),
        Err(Error::Invalid(_))
    ));
    assert_eq!(inbox.pending().as_deref(), Some("Totals only"));
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);

    model.release.notify_one();
    let result = deadline(runtime.invoke_with_steering(
        input("report"),
        CancellationToken::new(),
        Arc::new(NoEvents),
        inbox.clone(),
    ))
    .await
    .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert!(inbox.pending().is_none());
    deadline(model.entered.notified()).await;

    let mut stream = runtime
        .try_stream_with_steering(input("report"), CancellationToken::new(), inbox.clone())
        .unwrap();
    deadline(model.entered.notified()).await;
    inbox.try_submit("Group by region").unwrap();
    deadline(model.entered.notified()).await;
    model.release.notify_one();
    let mut events = Vec::new();
    loop {
        match deadline(stream.recv()).await.unwrap() {
            InvocationStreamItem::Event { event } => events.push(event.kind.clone()),
            InvocationStreamItem::Result { result } => {
                assert_eq!(result.termination, Termination::FinalResponse);
                break;
            }
            InvocationStreamItem::Error { code } => panic!("unexpected error: {code:?}"),
        }
    }
    assert!(
        events
            .iter()
            .any(|kind| kind == "model_response_superseded")
    );
    assert_eq!(
        events
            .iter()
            .filter(|kind| *kind == "steering_applied")
            .count(),
        1
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 3);
    assert!(inbox.pending().is_none());
    let saved = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
    let users: Vec<_> = saved
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::User { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, ["hello", "Totals only", "hello", "Group by region"]);
}

#[tokio::test]
async fn sdk_delivers_live_ordered_events_and_exactly_one_terminal_result() {
    let model = Arc::new(Gated::default());
    let runtime = runtime(model.clone(), Arc::new(MemoryStore::default()));
    let mut stream = runtime
        .try_stream(input("live"), CancellationToken::new())
        .unwrap();
    deadline(model.entered.notified()).await;
    let mut kinds = vec![];
    let mut previews = vec![];
    while previews.len() < 2 {
        match deadline(stream.recv()).await.unwrap() {
            InvocationStreamItem::Event { event } => {
                kinds.push(event.kind.clone());
                if let Some(delta) = &event.model_delta {
                    previews.push(delta.to_data());
                }
            }
            _ => panic!("premature terminal"),
        }
    }
    assert!(kinds.iter().any(|s| s == "model_attempt_started"));
    assert!(matches!(&previews[0],ModelDeltaData::Reasoning {text} if text=="計画\n秘密"));
    assert!(matches!(&previews[1],ModelDeltaData::Text {text} if text=="本文\n続き"));
    assert!(matches!(
        runtime.try_stream(input("live"), CancellationToken::new()),
        Err(Error::Conflict)
    ));
    model.release.notify_one();
    let mut completed = false;
    loop {
        match deadline(stream.recv()).await.unwrap() {
            InvocationStreamItem::Event { event } => {
                if event.kind == "model_attempt_completed" {
                    completed = true;
                }
            }
            InvocationStreamItem::Result { result } => {
                assert!(completed);
                assert_eq!(result.output, "answer");
                break;
            }
            _ => panic!("unexpected error"),
        }
    }
    assert!(stream.recv().await.is_none());
    assert!(stream.recv().await.is_none());
    assert!(!runtime.cancel("live".into()).unwrap());
}

#[tokio::test]
async fn http_stream_auth_validation_live_frames_conflicts_and_cancellation() {
    let model = Arc::new(Gated::default());
    let runtime = runtime(model.clone(), Arc::new(MemoryStore::default()));
    let app = runtime.clone().router("test-secret".into()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let url = format!("http://{address}/invocations/stream");
    assert_eq!(
        client
            .post(&url)
            .json(&json!({"session":"a","prompt":"x"}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("test-secret")
            .json(&json!({"session":"","prompt":"x"}))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    let mut response = deadline(
        client
            .post(&url)
            .bearer_auth("test-secret")
            .json(&json!({"session":"a","prompt":"x"}))
            .send(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    deadline(model.entered.notified()).await;
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("test-secret")
            .json(&json!({"session":"a","prompt":"x"}))
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    let mut bytes = Vec::new();
    while !String::from_utf8_lossy(&bytes).contains("本文") {
        bytes.extend_from_slice(&deadline(response.chunk()).await.unwrap().unwrap());
    }
    assert!(!String::from_utf8_lossy(&bytes).contains("event: result"));
    let cancelled = client
        .post(format!("http://{address}/cancel"))
        .bearer_auth("test-secret")
        .json(&json!({"session":"a"}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(cancelled, json!({"cancelled":true}));
    while let Some(chunk) = deadline(response.chunk()).await.unwrap() {
        bytes.extend_from_slice(&chunk);
    }
    let wire = String::from_utf8(bytes).unwrap();
    let mut terminal = 0;
    for frame in wire.split("\n\n").filter(|s| !s.trim().is_empty()) {
        let name = frame
            .lines()
            .find_map(|l| l.strip_prefix("event: "))
            .unwrap();
        let data = frame
            .lines()
            .find_map(|l| l.strip_prefix("data: "))
            .unwrap();
        let value: Value = serde_json::from_str(data).unwrap();
        assert!(["runtime_event", "result", "error"].contains(&name));
        if name == "result" {
            terminal += 1;
            assert_eq!(value["termination"], "cancelled");
        }
        assert!(!data.contains('\n'));
    }
    assert_eq!(terminal, 1);
    task.abort();
}

struct Burst {
    count: usize,
    size: usize,
    entered: Notify,
    release: Notify,
}
#[async_trait]
impl Model for Burst {
    async fn complete(&self, r: ModelRequest, c: CancellationToken) -> Result<ModelResponse> {
        self.complete_streaming(r, c, &NoModelObserver).await
    }
    async fn complete_streaming(
        &self,
        _: ModelRequest,
        _: CancellationToken,
        o: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        for _ in 0..self.count {
            o.emit(ModelDelta::try_new(ModelDeltaData::Text {
                text: "x".repeat(self.size),
            })?);
        }
        self.entered.notify_one();
        self.release.notified().await;
        ModelResponse::try_new(ModelResponseData {
            text: "answer".into(),
            ..Default::default()
        })
    }
}
#[tokio::test]
async fn bounded_delivery_reports_count_and_byte_overflow_without_cancelling_the_run() {
    use kirin_cli::InvocationStreamError;
    for (count, size) in [(65, 1), (2, 600_000), (1, 1_048_577)] {
        let model = Arc::new(Burst {
            count,
            size,
            entered: Notify::new(),
            release: Notify::new(),
        });
        let store = Arc::new(MemoryStore::default());
        let runtime = runtime(model.clone(), store.clone());
        let mut stream = runtime
            .try_stream(input("overflow"), CancellationToken::new())
            .unwrap();
        deadline(model.entered.notified()).await;
        // Must report overflow while the run is still blocked, without waiting for a result.
        assert!(matches!(
            deadline(stream.recv()).await,
            Some(InvocationStreamItem::Error {
                code: InvocationStreamError::EventLagged
            })
        ));
        assert!(stream.recv().await.is_none());
        assert!(matches!(
            runtime.try_stream(input("overflow"), CancellationToken::new()),
            Err(Error::Conflict)
        ));
        model.release.notify_one();
        let key = Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: "overflow".into(),
        })
        .unwrap()
        .key()
        .unwrap();
        deadline(async {
            loop {
                let cp = store.load(&key).await.unwrap().unwrap();
                if cp.messages.iter().any(
                    |m| matches!(m.as_ref(), MessageData::Assistant {text,..} if text=="answer"),
                ) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        let cp = store.load(&key).await.unwrap().unwrap();
        assert!(
            cp.messages
                .iter()
                .any(|m| matches!(m.as_ref(),MessageData::Assistant {text,..} if text=="answer"))
        );
    }
}

use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig {cases:32, ..ProptestConfig::default()})]
    #[test]
    fn invocation_histories_preserve_admission_cancellation_and_immutable_snapshots(commands in prop::collection::vec(0u8..7,1..17)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let model=Arc::new(Gated::default());
            let store=Arc::new(MemoryStore::default());
            let runtime=runtime(model.clone(),store.clone());
            let key=Scope::try_new(ScopeData {principal:"alice".into(),tenant:"team".into(),session:"history".into()}).unwrap().key().unwrap();
            let mut stream=None;
            let mut expected:Vec<(String,String)>=vec![];
            let mut snapshots=vec![];
            let mut starts=0;
            for (step,command) in commands.iter().enumerate() {
                let before=store.load(&key).await.unwrap();
                let expected_before=expected.len();
                match command {
                    0|1 => {
                        let next=runtime.try_stream(input("history"),CancellationToken::new());
                        if stream.is_some() {assert!(matches!(next,Err(Error::Conflict)),"step {step}");}
                        else {
                            let mut next=next.unwrap();
                            deadline(model.entered.notified()).await;
                            let mut deltas=0;
                            while deltas<2 {match deadline(next.recv()).await.unwrap() {
                                InvocationStreamItem::Event {event} => {if event.model_delta.is_some() {deltas+=1;}},
                                _=>panic!("premature terminal at {step}"),
                            }}
                            stream=Some(next);
                            starts+=1;
                            expected.push(("user".into(),"hello".into()));
                        }
                    }
                    2|3 => {
                        if let Some(mut active)=stream.take() {
                            let (termination,text)=if *command==3 {
                                assert!(runtime.cancel("history".into()).unwrap());
                                (Termination::Cancelled,"Execution cancelled. Any dispatched mutation remains subject to verification.")
                            } else {model.release.notify_one();(Termination::FinalResponse,"answer")};
                            loop {match deadline(active.recv()).await.unwrap() {
                                InvocationStreamItem::Event {..}=>{},
                                InvocationStreamItem::Result {result}=>{assert_eq!(result.termination,termination);assert_eq!(result.output,text);break;},
                                _=>panic!("unexpected error at {step}"),
                            }}
                            assert!(active.recv().await.is_none());
                            expected.push(("assistant".into(),text.into()));
                        } else {assert!(!runtime.cancel("history".into()).unwrap());}
                    }
                    4 => {
                        if let Some(active)=stream.take() {
                            drop(active);
                            model.release.notify_one();
                            expected.push(("assistant".into(),"answer".into()));
                            deadline(async {loop {
                                let cp=store.load(&key).await.unwrap().unwrap();
                                if cp.messages.len()==expected.len() {break;}
                                tokio::task::yield_now().await;
                            }}).await;
                            // Wait for registration cleanup after the final commit, without cancelling.
                            tokio::task::yield_now().await;
                        }
                    }
                    5 => {if let Some(active)=stream.as_mut() {
                        // Cancellation of a pending read must leave the stream usable.
                        assert!(tokio::time::timeout(std::time::Duration::from_millis(1),active.recv()).await.is_err());
                    }}
                    6 => {assert!(matches!(runtime.try_stream(input(""),CancellationToken::new()),Err(Error::Invalid(_))));}
                    _=>unreachable!(),
                }
                let cp=store.load(&key).await.unwrap();
                if let Some(cp)=&cp {
                    let roundtrip:Checkpoint=serde_json::from_value(serde_json::to_value(cp).unwrap()).unwrap();
                    assert_eq!(&roundtrip,cp);
                    let actual:Vec<_>=cp.messages.iter().map(|m|match m.as_ref() {
                        MessageData::User {text}=>("user".to_string(),text.clone()),
                        MessageData::Assistant {text,reasoning,calls,..}=>{assert!(reasoning.is_none());assert!(calls.is_empty());("assistant".into(),text.clone())},
                        _=>panic!("unexpected history at {step}"),
                    }).collect();
                    assert_eq!(actual,expected,"step {step}, command {command}");
                    assert!(cp.pending.is_empty());
                    snapshots.push((cp.revision,cp.clone()));
                } else {assert!(expected.is_empty());}
                if expected.len()==expected_before {
                    assert_eq!(before,cp,"rejected/observation command changed state at {step}");
                }
                for (revision,snapshot) in &snapshots {assert_eq!(&store.load_revision(&key,*revision).await.unwrap(),snapshot);}
                assert_eq!(model.calls.load(Ordering::SeqCst),starts);
            }
            if let Some(mut stream)=stream {model.release.notify_one();while deadline(stream.recv()).await.is_some() {}}
        });
    }
}

#[test]
fn stream_admission_outside_a_runtime_returns_validation_error() {
    let runtime = runtime(Arc::new(Gated::default()), Arc::new(MemoryStore::default()));
    assert!(matches!(
        runtime.try_stream(input("valid"), CancellationToken::new()),
        Err(Error::Invalid(_))
    ));
    assert!(!runtime.cancel("valid".into()).unwrap());
}

struct FailedStore;
#[async_trait]
impl CheckpointStore for FailedStore {
    async fn acquire(&self, _: &str) -> Result<Box<dyn SessionLease>> {
        Err(Error::Adapter("private-store-details".into()))
    }
    async fn load(&self, _: &str) -> Result<Option<Checkpoint>> {
        panic!("unexpected load")
    }
    async fn save(&self, _: &str, _: u64, _: &Checkpoint) -> Result<u64> {
        panic!("unexpected save")
    }
    async fn load_revision(&self, _: &str, _: u64) -> Result<Checkpoint> {
        panic!("unexpected load revision")
    }
}
#[tokio::test]
async fn failures_after_admission_are_redacted_and_release_the_session() {
    use kirin_cli::InvocationStreamError;
    let model = Arc::new(Gated::default());
    let runtime = runtime(model.clone(), Arc::new(FailedStore));
    for _ in 0..2 {
        let mut stream = runtime
            .try_stream(input("failure"), CancellationToken::new())
            .unwrap();
        let terminal = deadline(stream.recv()).await.unwrap();
        assert!(matches!(
            terminal,
            InvocationStreamItem::Error {
                code: InvocationStreamError::RuntimeError
            }
        ));
        assert!(
            !serde_json::to_string(&terminal)
                .unwrap()
                .contains("private")
        );
        assert!(stream.recv().await.is_none());
        assert!(!runtime.cancel("failure".into()).unwrap());
    }
    assert_eq!(model.calls.load(Ordering::SeqCst), 0);
    let app = runtime.router("test-secret".into()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/invocations/stream",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let response = reqwest::Client::new()
        .post(url)
        .bearer_auth("test-secret")
        .json(&input("failure"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.text().await.unwrap(),
        "event: error\ndata: {\"error\":\"runtime_error\"}\n\n"
    );
    server.abort();
}

#[path = "streaming/headless.rs"]
mod headless;
#[path = "streaming/json_lines.rs"]
mod json_lines;

#[path = "streaming/headless_lifecycle.rs"]
mod headless_lifecycle;
