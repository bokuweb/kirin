use super::*;
use async_trait::async_trait;
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf},
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;

struct Gated {
    release: Semaphore,
    entered: Semaphore,
    preview: Option<String>,
}
#[async_trait]
impl Model for Gated {
    async fn complete(&self, r: ModelRequest, c: CancellationToken) -> Result<ModelResponse> {
        self.complete_streaming(r, c, &NoModelObserver).await
    }
    async fn complete_streaming(
        &self,
        r: ModelRequest,
        c: CancellationToken,
        o: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        let text = r
            .messages
            .iter()
            .find_map(|m| match m.as_ref() {
                MessageData::User { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        o.emit(ModelDelta::try_new(ModelDeltaData::Text {
            text: self.preview.clone().unwrap_or_else(|| text.clone()),
        })?);
        self.entered.add_permits(1);
        tokio::select! {
            biased;
            _ = c.cancelled() => Err(Error::Cancelled),
            permit = self.release.acquire() => {
                permit.unwrap().forget();
                ModelResponse::try_new(ModelResponseData { text, ..Default::default() })
            }
        }
    }
}
struct Wire {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
    server: tokio::task::JoinHandle<()>,
}
impl Wire {
    async fn try_new(runtime: Runtime) -> Self {
        Self::with_sessions(runtime, None).await
    }
    async fn with_sessions(runtime: Runtime, sessions: Option<Arc<dyn McpSessionQueries>>) -> Self {
        let (client, server) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            AgentServer { runtime, sessions }
                .serve(server)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        let (reader, writer) = tokio::io::split(client);
        let mut wire = Self {
            reader: BufReader::new(reader),
            writer,
            server,
        };
        wire.send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"wire-test","version":"1"}}})).await;
        assert!(wire.recv().await.get("result").is_some());
        wire.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        wire
    }
    async fn send(&mut self, value: Value) {
        self.writer
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn recv(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            tokio::time::timeout(Duration::from_secs(3), self.reader.read_line(&mut line))
                .await
                .expect("wire deadline")
                .unwrap()
                > 0
        );
        serde_json::from_str(&line).unwrap()
    }
    async fn call(&mut self, id: u32, session: &str, token: Option<Value>) {
        let mut params =
            json!({"name":"kirin_run","arguments":{"session":session,"prompt":session}});
        if let Some(token) = token {
            params["_meta"] = json!({"progressToken":token});
        }
        self.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params}))
            .await;
    }
}
impl Drop for Wire {
    fn drop(&mut self) {
        self.server.abort();
    }
}
fn setup() -> (Runtime, Arc<Gated>, Arc<MemoryStore>) {
    setup_preview(None)
}
fn setup_preview(preview: Option<String>) -> (Runtime, Arc<Gated>, Arc<MemoryStore>) {
    let model = Arc::new(Gated {
        release: Semaphore::new(0),
        entered: Semaphore::new(0),
        preview,
    });
    let store = Arc::new(MemoryStore::default());
    let runtime = Runtime::try_new(
        crate::HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        model.clone(),
        Arc::new(McpTools::default()),
        store.clone(),
        None,
    )
    .unwrap();
    (runtime, model, store)
}
fn progress(value: &Value, token: &Value, previous: &mut f64) -> Option<Event> {
    assert_eq!(value["method"], "notifications/progress");
    let p = &value["params"];
    assert_eq!(&p["progressToken"], token);
    let n = p["progress"].as_f64().unwrap();
    assert!(n > *previous);
    *previous = n;
    assert!(p["message"].as_str().is_some_and(|s| !s.is_empty()));
    p["_meta"]["io.github.bokuweb/kirin/event"]
        .as_object()
        .map(|_| {
            serde_json::from_value(p["_meta"]["io.github.bokuweb/kirin/event"].clone()).unwrap()
        })
}

#[tokio::test]
async fn session_queries_require_an_explicit_reader_capability() {
    let (runtime, model, store) = setup();
    let mut wire = Wire::try_new(runtime).await;
    wire.send(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
        .await;
    let listed = wire.recv().await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "kirin_run");
    wire.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"kirin_session_list","arguments":{}}})).await;
    assert_eq!(wire.recv().await["error"]["code"], -32602);
    assert_eq!(model.entered.available_permits(), 0);
    assert!(
        store
            .load(
                &Scope::try_new(ScopeData {
                    principal: "alice".into(),
                    tenant: "team".into(),
                    session: "saved".into()
                })
                .unwrap()
                .key()
                .unwrap()
            )
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn progress_preserves_string_and_numeric_tokens_and_stops_before_result() {
    let (runtime, model, _) = setup();
    let mut wire = Wire::try_new(runtime).await;
    for (i, token) in [json!("日本語-token"), json!(42)].into_iter().enumerate() {
        let id = i as u32 + 1;
        wire.call(id, &format!("session-{i}"), Some(token.clone()))
            .await;
        let mut last = 0.;
        loop {
            let event = progress(&wire.recv().await, &token, &mut last);
            if event.is_some_and(|e| e.model_delta.is_some()) {
                break;
            }
        }
        model.release.add_permits(1);
        loop {
            let value = wire.recv().await;
            if value.get("id").is_some() {
                assert_eq!(value["id"], id);
                let run: RunResult =
                    serde_json::from_value(value["result"]["structuredContent"].clone()).unwrap();
                assert_eq!(run.output, format!("session-{i}"));
                break;
            }
            progress(&value, &token, &mut last);
        }
    }
    wire.send(json!({"jsonrpc":"2.0","id":9,"method":"ping"}))
        .await;
    assert_eq!(wire.recv().await["id"], 9);
}

#[tokio::test]
async fn absent_token_is_silent_and_invalid_requests_do_not_emit_progress() {
    let (runtime, model, _) = setup();
    let mut wire = Wire::try_new(runtime).await;
    model.release.add_permits(1);
    wire.call(1, "silent", None).await;
    assert_eq!(wire.recv().await["id"], 1);
    wire.call(2, "", Some(json!("invalid"))).await;
    let error = wire.recv().await;
    assert_eq!(error["id"], 2);
    assert_eq!(error["error"]["code"], -32602);
}

#[tokio::test]
async fn concurrent_request_progress_is_isolated_and_cancellation_persists() {
    let (runtime, model, store) = setup();
    let mut wire = Wire::try_new(runtime.clone()).await;
    wire.call(1, "first", Some(json!("a"))).await;
    wire.call(2, "second", Some(json!("b"))).await;
    let mut seen = [false; 2];
    let mut previous = [0.; 2];
    while !seen.iter().all(|s| *s) {
        let value = wire.recv().await;
        let i = match value["params"]["progressToken"].as_str() {
            Some("a") => 0,
            Some("b") => 1,
            _ => panic!("wrong token: {value}"),
        };
        if let Some(event) = progress(
            &value,
            &json!(if i == 0 { "a" } else { "b" }),
            &mut previous[i],
        ) && let Some(delta) = &event.model_delta
        {
            assert!(
                matches!(delta.to_data(),ModelDeltaData::Text{text} if text == if i==0 {"first"} else {"second"})
            );
            seen[i] = true;
        }
    }
    assert!(runtime.cancel("first".into()).unwrap());
    model.release.add_permits(1);
    let mut finished = [false; 2];
    while !finished.iter().all(|s| *s) {
        let v = wire.recv().await;
        if let Some(id) = v["id"].as_u64() {
            let i = id as usize - 1;
            assert!(!finished[i]);
            finished[i] = true;
            let run: RunResult =
                serde_json::from_value(v["result"]["structuredContent"].clone()).unwrap();
            assert_eq!(
                run.termination,
                if i == 0 {
                    Termination::Cancelled
                } else {
                    Termination::FinalResponse
                }
            );
        } else {
            let i = if v["params"]["progressToken"] == "a" {
                0
            } else {
                1
            };
            assert!(!finished[i], "late progress");
            progress(&v, &json!(if i == 0 { "a" } else { "b" }), &mut previous[i]);
        }
    }
    for session in ["first", "second"] {
        let key = Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: session.into(),
        })
        .unwrap()
        .key()
        .unwrap();
        let checkpoint = store.load(&key).await.unwrap().unwrap();
        let _: Checkpoint =
            serde_json::from_value(serde_json::to_value(checkpoint).unwrap()).unwrap();
    }
}

async fn wait_finished(store: &MemoryStore, key: &str, messages: usize) -> Checkpoint {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(cp) = store.load(key).await.unwrap()
                && cp.messages.len() == messages
            {
                return cp;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("run did not finish")
}
fn session_key(session: &str) -> String {
    Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: session.into(),
    })
    .unwrap()
    .key()
    .unwrap()
}

#[tokio::test]
async fn blocked_reader_does_not_block_run_completion_and_oversized_events_are_explicit() {
    for size in [60_000, 100_000] {
        let (runtime, model, store) = setup_preview(Some("x".repeat(size)));
        let mut wire = Wire::try_new(runtime).await;
        wire.call(1, "bounded", Some(json!("bounded"))).await;
        tokio::time::timeout(Duration::from_secs(3), model.entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
        // A <=64 KiB event exceeds the 4 KiB transport. Deliberately leave it
        // unread while allowing the model and final durable commit to finish.
        tokio::time::sleep(Duration::from_millis(150)).await;
        model.release.add_permits(1);
        let cp = wait_finished(&store, &session_key("bounded"), 2).await;
        assert!(
            matches!(cp.messages[1].as_ref(), MessageData::Assistant{text,..} if text=="bounded")
        );
        let mut last = 0.;
        let mut observed = false;
        loop {
            let value = wire.recv().await;
            if value.get("id").is_some() {
                assert_eq!(value["result"]["structuredContent"]["output"], "bounded");
                break;
            }
            let event = progress(&value, &json!("bounded"), &mut last);
            if event.is_some_and(|e| e.model_delta.is_some()) {
                assert!(size < 65_536);
                observed = true;
            }
            if value["params"]["_meta"]["io.github.bokuweb/kirin/eventOmitted"] == true {
                assert!(size > 65_536);
                observed = true;
            }
            assert!(value.to_string().len() < 66_500);
        }
        assert!(observed);
        wire.send(json!({"jsonrpc":"2.0","id":2,"method":"ping"}))
            .await;
        assert_eq!(
            wire.recv().await["id"],
            2,
            "notification overtook final result"
        );
    }
}

use proptest::prelude::*;
#[derive(Clone, Copy, Debug)]
enum TokenKind {
    Absent,
    String,
    Integer,
}
#[derive(Clone, Copy, Debug)]
enum Command {
    Run { token: TokenKind, cancel: bool },
    InvalidSession,
    UnknownField,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        4 => (prop_oneof![Just(TokenKind::Absent), Just(TokenKind::String), Just(TokenKind::Integer)], any::<bool>())
            .prop_map(|(token,cancel)| Command::Run {token,cancel}),
        1 => Just(Command::InvalidSession),
        1 => Just(Command::UnknownField),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig { cases:32, ..ProptestConfig::default() })]
    #[test]
    fn mcp_request_histories_preserve_notifications_and_durable_state(commands in prop::collection::vec(command(), 1..13)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (runtime, model, store) = setup();
            let mut wire = Wire::try_new(runtime).await;
            let key = session_key("history");
            let mut expected = Vec::<(String,String)>::new();
            let mut snapshots = vec![];
            for (step, command) in commands.iter().enumerate() {
                let before = store.load(&key).await.unwrap();
                let id = step as u32 + 1;
                match command {
                    Command::InvalidSession | Command::UnknownField => {
                        if matches!(command,Command::InvalidSession) {
                            wire.call(id, "", Some(json!(id))).await;
                        } else {
                            wire.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"kirin_run","arguments":{"session":"history","prompt":"history","unexpected":true},"_meta":{"progressToken":id}}})).await;
                        }
                        let error = wire.recv().await;
                        assert_eq!(error["id"], id, "step {step}, command {command:?}");
                        assert_eq!(error["error"]["code"], -32602);
                        assert_eq!(store.load(&key).await.unwrap(), before);
                    }
                    Command::Run { token, cancel } => {
                        let token = match token {
                            TokenKind::Absent => None,
                            TokenKind::String => Some(json!(format!("token-{step}"))),
                            TokenKind::Integer => Some(json!(id)),
                        };
                        wire.call(id, "history", token.clone()).await;
                        tokio::time::timeout(Duration::from_secs(3), model.entered.acquire()).await.unwrap().unwrap().forget();
                        let mut last = 0.;
                        if let Some(token) = &token {
                            loop {
                                if progress(&wire.recv().await, token, &mut last).is_some_and(|e| e.model_delta.is_some()) { break; }
                            }
                        }
                        expected.push(("user".into(),"history".into()));
                        if *cancel {
                            wire.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"reason":"test cancellation"}})).await;
                            expected.push(("assistant".into(),"Execution cancelled. Any dispatched mutation remains subject to verification.".into()));
                            wait_finished(&store, &key, expected.len()).await;
                            // The SDK suppresses a cancelled request's response.
                            // Fence notifications before the next operation.
                            wire.send(json!({"jsonrpc":"2.0","id":1000+id,"method":"ping"})).await;
                            loop {
                                let value = wire.recv().await;
                                if value.get("id").is_some() {
                                    assert_eq!(value["id"],1000+id);
                                    break;
                                }
                                progress(&value, token.as_ref().expect("unsolicited progress"), &mut last);
                            }
                        } else {
                            model.release.add_permits(1);
                            loop {
                                let value = wire.recv().await;
                                if value.get("id").is_some() {
                                    assert_eq!(value["id"],id);
                                    let result:RunResult = serde_json::from_value(value["result"]["structuredContent"].clone()).unwrap();
                                    assert_eq!(result.termination,Termination::FinalResponse);
                                    assert_eq!(result.output,"history");
                                    break;
                                }
                                progress(&value, token.as_ref().expect("unsolicited progress"), &mut last);
                            }
                            expected.push(("assistant".into(),"history".into()));
                        }
                    }
                }
                if let Some(cp) = store.load(&key).await.unwrap() {
                    let actual:Vec<_> = cp.messages.iter().map(|m|match m.as_ref() {
                        MessageData::User{text}=>("user".to_string(),text.clone()),
                        MessageData::Assistant{text,calls,reasoning,..}=>{
                            assert!(calls.is_empty());
                            assert!(reasoning.is_none());
                            ("assistant".into(),text.clone())
                        },
                        _=>panic!("unexpected message at step {step}, command {command:?}"),
                    }).collect();
                    assert_eq!(actual,expected,"step {step}, command {command:?}");
                    let roundtrip:Checkpoint = serde_json::from_value(serde_json::to_value(&cp).unwrap()).unwrap();
                    assert_eq!(roundtrip,cp);
                    assert!(cp.pending.is_empty());
                    snapshots.push((cp.revision,cp));
                } else { assert!(expected.is_empty()); }
                for (revision,snapshot) in &snapshots {
                    assert_eq!(&store.load_revision(&key,*revision).await.unwrap(),snapshot);
                }
            }
            wire.send(json!({"jsonrpc":"2.0","id":9999,"method":"ping"})).await;
            assert_eq!(wire.recv().await["id"],9999,"late notification after completed requests");
        });
    }
}

mod session_cancellation;
