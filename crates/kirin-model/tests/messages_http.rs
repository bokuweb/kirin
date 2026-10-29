use async_trait::async_trait;
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use kirin_core::*;
use kirin_model::*;
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn response(content: Value, stop: &str) -> Value {
    json!({"type":"message","role":"assistant","model":"test","content":content,"stop_reason":stop,"usage":{"input_tokens":5,"output_tokens":9,"cache_read_input_tokens":2,"cache_creation_input_tokens":3}})
}
fn signed(text: &str) -> Value {
    json!([
        {"type":"thinking","thinking":"考える🌸","signature":format!("sig-{text}")},
        {"type":"redacted_thinking","data":"opaque"},
        {"type":"text","text":text}
    ])
}
fn sse(value: Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}
fn wire(reply: &Value) -> String {
    let mut start = reply.clone();
    start["content"] = json!([]);
    start["stop_reason"] = Value::Null;
    start["usage"]["output_tokens"] = json!(0);
    let mut wire = sse(json!({"type":"message_start","message":start}));
    for (index, block) in reply["content"].as_array().unwrap().iter().enumerate() {
        wire.push_str(&sse(
            json!({"type":"content_block_start","index":index,"content_block":block}),
        ));
        wire.push_str(&sse(json!({"type":"content_block_stop","index":index})));
    }
    wire.push_str(&sse(json!({"type":"message_delta","delta":{"stop_reason":reply["stop_reason"]},"usage":{"output_tokens":9}})));
    wire.push_str(&sse(json!({"type":"message_stop"})));
    wire
}
struct Local;
#[async_trait]
impl Toolbox for Local {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut spec = ToolSpec::try_read("read", json!({"type":"object"}))?.into_data();
        spec.local = true;
        Ok(vec![ToolSpec::try_new(spec)?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("local tool was dispatched")
    }
}
struct StateData {
    streaming: bool,
    requests: Mutex<Vec<Value>>,
    replies: Mutex<VecDeque<Value>>,
}
async fn respond(
    State(state): State<Arc<StateData>>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> Response {
    assert_eq!(headers["anthropic-version"], "2023-06-01");
    assert_eq!(headers["anthropic-beta"], "test-2026-01-01");
    assert_eq!(request["thinking"], json!({"type":"enabled"}));
    assert_eq!(request["output_config"], json!({"effort":"high"}));
    assert_eq!(request["stream"], state.streaming);
    assert!(request.get("stream_options").is_none());
    state.requests.lock().unwrap().push(request);
    let reply = state.replies.lock().unwrap().pop_front().unwrap();
    if !state.streaming {
        return Json(reply).into_response();
    }
    let bytes = wire(&reply)
        .into_bytes()
        .into_iter()
        .map(|byte| Ok::<_, Infallible>(vec![byte]));
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(futures::stream::iter(bytes)),
    )
        .into_response()
}
#[tokio::test]
async fn signed_http_replay_survives_local_handoff_reopen_and_new_turn() {
    for (streaming, migrate) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut first = signed("before");
        first.as_array_mut().unwrap().extend([
            json!({"type":"tool_use","id":"c1","name":"read","input":{"path":"a"}}),
            json!({"type":"text","text":"after"}),
        ]);
        let state = Arc::new(StateData {
            streaming,
            requests: Mutex::default(),
            replies: Mutex::new(VecDeque::from([
                response(first.clone(), "tool_use"),
                response(signed("answer-1"), "end_turn"),
                response(signed("answer-2"), "end_turn"),
            ])),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/v1/messages", post(respond))
            .with_state(state.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let model=MessagesModel::try_new(serde_json::from_value(json!({"endpoint":endpoint,"model":"test","stream":streaming,"thinking":{"type":"enabled"},"effort":"high","beta":["test-2026-01-01"]})).unwrap()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let scope = Scope::try_new(ScopeData {
            principal: "u".into(),
            tenant: "t".into(),
            session: "messages".into(),
        })
        .unwrap();
        let key = scope.key().unwrap();
        let store = FileStore::try_new(root.path()).unwrap();
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &Local,
            store: &store,
            skills: None,
            events: &NoEvents,
            system: "system".into(),
            budget: Budget::default(),
        })
        .unwrap();
        let result = engine
            .run(
                RunInput::try_prompt(scope.clone(), "first").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::LocalToolPending);
        let token = match &result.pending[0].state {
            PendingState::Local { token } => token.clone(),
            _ => panic!("not local"),
        };
        let suspended = store.load(&key).await.unwrap().unwrap();
        let revision = suspended.revision;
        assert_eq!(
            serde_json::to_value(&suspended).unwrap()["messages"][1]["replay"]["blocks"][0]["signature"],
            "sig-before"
        );
        drop(engine);
        drop(store);
        let store = FileStore::try_new(root.path()).unwrap();
        let migrated_model = MessagesModel::try_new(
            serde_json::from_value(json!({
                "endpoint":endpoint,"model":"other","stream":streaming,
                "thinking":{"type":"enabled"},"effort":"high","beta":["test-2026-01-01"]
            }))
            .unwrap(),
        )
        .unwrap();
        let engine = Engine::try_new(EngineOptions {
            model: if migrate { &migrated_model } else { &model },
            tools: &Local,
            store: &store,
            skills: None,
            events: &NoEvents,
            system: "system".into(),
            budget: Budget::default(),
        })
        .unwrap();
        let mut data = RunInput::try_prompt(scope.clone(), "unused")
            .unwrap()
            .into_data();
        data.prompt = None;
        data.local_result = Some(
            LocalResult::try_new(LocalResultData {
                call_id: "c1".into(),
                token,
                result: ToolResult::text("result"),
            })
            .unwrap(),
        );
        let result = engine
            .run(RunInput::try_new(data).unwrap(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.output, "answer-1");
        assert_eq!(result.termination, Termination::FinalResponse);
        drop(engine);
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &Local,
            store: &store,
            skills: None,
            events: &NoEvents,
            system: "system".into(),
            budget: Budget::default(),
        })
        .unwrap();
        let result = engine
            .run(
                RunInput::try_prompt(scope, "second").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.output, "answer-2");
        let requests = state.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3);
        let portable = |blocks: &Value| -> Value {
            Value::Array(
                blocks
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|b| b["type"] != "redacted_thinking")
                    .map(|b| {
                        let mut b = b.clone();
                        b.as_object_mut().unwrap().remove("signature");
                        b
                    })
                    .collect(),
            )
        };
        assert_eq!(requests[1]["model"], if migrate { "other" } else { "test" });
        assert_eq!(requests[2]["model"], "test");
        assert_eq!(
            requests[1]["messages"][1]["content"],
            if migrate {
                portable(&first)
            } else {
                first.clone()
            }
        );
        assert_eq!(requests[2]["messages"][1]["content"], first);
        assert_eq!(
            requests[2]["messages"][3]["content"],
            if migrate {
                portable(&signed("answer-1"))
            } else {
                signed("answer-1")
            }
        );
        let saved = serde_json::to_value(store.load(&key).await.unwrap()).unwrap();
        assert_eq!(
            saved["messages"][1]["replay"]["blocks"][0]["signature"],
            "sig-before"
        );
        assert_eq!(
            saved["messages"][3]["replay"]["model"],
            if migrate { "other" } else { "test" }
        );
        assert_eq!(
            saved["messages"][3]["replay"]["blocks"][0]["signature"],
            "sig-answer-1"
        );
        assert_eq!(
            requests[1]["messages"][2]["content"][0]["tool_use_id"],
            "c1"
        );
        assert!(
            requests[1]["messages"][2]["content"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("result")
        );
        assert_eq!(
            serde_json::to_value(store.load_revision(&key, revision).await.unwrap()).unwrap(),
            serde_json::to_value(suspended).unwrap()
        );
        server.abort();
    }
}

fn request() -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User { text: "hi".into() }).expect("valid message"),
        ],
        tools: vec![],
        max_output_tokens: 2048,
    })
    .unwrap()
}
struct CancelOnDelta(CancellationToken);
impl ModelObserver for CancelOnDelta {
    fn emit(&self, _: ModelDelta) {
        self.0.cancel();
    }
}
struct CancelOnFinalUsage(CancellationToken);
impl ModelObserver for CancelOnFinalUsage {
    fn emit(&self, delta: ModelDelta) {
        if matches!(
            &*delta,
            ModelDeltaData::Usage {
                output_tokens: 9,
                ..
            }
        ) {
            self.0.cancel();
        }
    }
}

#[tokio::test]
async fn transport_failures_timeouts_and_cancellation_never_publish_partial_response() {
    let full = wire(&response(signed("answer"), "end_turn"));
    for (body, status, content_type, stall, idle, expected) in [
        (
            full.clone(),
            StatusCode::OK,
            "text/event-stream",
            false,
            5000,
            "cancelled",
        ),
        (
            full.clone(),
            StatusCode::OK,
            "text/event-stream",
            false,
            5000,
            "cancelled_final",
        ),
        (
            full[..full.find("event: message_stop").unwrap()].into(),
            StatusCode::OK,
            "text/event-stream",
            false,
            5000,
            "transient",
        ),
        (
            sse(json!({"type":"ping"})),
            StatusCode::OK,
            "text/event-stream",
            true,
            20,
            "transient",
        ),
        (
            sse(json!({"type":"error","error":{"type":"overloaded_error","message":"PRIVATE"}})),
            StatusCode::OK,
            "text/event-stream",
            false,
            5000,
            "transient",
        ),
        (
            "PRIVATE".into(),
            StatusCode::TOO_MANY_REQUESTS,
            "application/json",
            false,
            5000,
            "transient",
        ),
        (
            "PRIVATE".into(),
            StatusCode::UNAUTHORIZED,
            "application/json",
            false,
            5000,
            "adapter",
        ),
        (
            full,
            StatusCode::OK,
            "application/json",
            false,
            5000,
            "adapter",
        ),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let body = Arc::new(body);
        let app = Router::new().route(
            "/",
            post(move || {
                let body = body.clone();
                async move {
                    let chunks =
                        futures::stream::unfold((body, false), move |(body, sent)| async move {
                            if !sent {
                                Some((Ok::<_, Infallible>(body.as_bytes().to_vec()), (body, true)))
                            } else if stall {
                                std::future::pending().await
                            } else {
                                None
                            }
                        });
                    (
                        status,
                        [("content-type", content_type)],
                        Body::from_stream(chunks),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let model=MessagesModel::try_new(serde_json::from_value(json!({"endpoint":endpoint,"model":"test","stream":true,"stream_idle_timeout_ms":idle})).unwrap()).unwrap();
        let token = CancellationToken::new();
        let observer = CancelOnDelta(token.clone());
        let final_observer = CancelOnFinalUsage(token.clone());
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            model.complete_streaming(
                request(),
                token.clone(),
                if expected == "cancelled" {
                    &observer
                } else if expected == "cancelled_final" {
                    &final_observer
                } else {
                    &NoModelObserver
                },
            ),
        )
        .await
        .unwrap();
        let error = result.unwrap_err();
        assert!(!error.to_string().contains("PRIVATE"));
        assert!(
            match expected {
                "transient" => matches!(error, Error::Transient),
                "cancelled" | "cancelled_final" => matches!(error, Error::Cancelled),
                _ => matches!(error, Error::Adapter(_)),
            },
            "{expected}: {error}"
        );
        server.abort();
    }
}

#[tokio::test]
async fn shared_stream_fixtures_cross_real_http_adapter() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/messages_stream.json")).unwrap();
    for case in cases {
        let wire = case["events"]
            .as_array()
            .unwrap()
            .iter()
            .cloned()
            .map(sse)
            .collect::<String>();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/v1/messages",
            post(move || {
                let wire = wire.clone();
                async move {
                    let chunks = wire
                        .into_bytes()
                        .into_iter()
                        .map(|byte| Ok::<_, Infallible>(vec![byte]));
                    (
                        [("content-type", "text/event-stream")],
                        Body::from_stream(futures::stream::iter(chunks)),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let model = MessagesModel::try_new(
            serde_json::from_value(json!({
                "endpoint":endpoint,"model":"test","stream":true
            }))
            .unwrap(),
        )
        .unwrap();
        let result = model.complete(request(), CancellationToken::new()).await;
        server.abort();
        let label = &case["name"];
        if let Some(code) = case["error"].as_str() {
            assert!(
                matches!(
                    (&result, code),
                    (Err(Error::Transient), "EMPTY_RESPONSE" | "STREAM_CLOSED")
                        | (Err(Error::Adapter(_)), "MALFORMED_RESPONSE")
                ),
                "{label}: {result:?}"
            );
        } else {
            let response = result.unwrap_or_else(|error| panic!("{label}: {error}"));
            assert_eq!(
                response.finish == ModelFinish::MaxTokens,
                case["finish"] == "max_tokens",
                "{label}"
            );
            assert_eq!(
                serde_json::to_value(response.replay.as_ref().map_or(&[][..], |r| &r.blocks))
                    .unwrap(),
                case["expected"]["blocks"],
                "{label}"
            );
            let usage = response.usage.as_ref().unwrap();
            assert_eq!(
                json!({"input_tokens":usage.input_tokens,"output_tokens":usage.output_tokens,
                "cache_read_tokens":usage.cache_read_tokens,"cache_write_tokens":usage.cache_write_tokens}),
                case["expected"]["usage"],
                "{label}"
            );
        }
    }
}

#[tokio::test]
async fn output_limit_saves_safe_blocks_without_dispatch_and_replays_after_reopen() {
    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/messages_stream.json")).unwrap();
    for streaming in [false, true] {
        for empty in [false, true] {
            let fixture = fixtures
                .iter()
                .find(|case| {
                    case["name"]
                        == if empty {
                            "max_tokens_without_content_is_explicit_limit"
                        } else {
                            "max_tokens_prunes_malformed_tool_and_replay"
                        }
                })
                .unwrap();
            let retained = if empty {
                json!([])
            } else {
                json!([
                    {"type":"text","text":"日本🌸"},
                    {"type":"thinking","thinking":"reason","signature":"sig"},
                    {"type":"text","text":"tail"}
                ])
            };
            let mut content = retained.clone();
            if !empty {
                content.as_array_mut().unwrap().insert(
                    2,
                    json!({"type":"tool_use","id":"discard","name":"read","input":"{\"path\":"}),
                );
            }
            let first = if streaming {
                fixture["events"].clone()
            } else {
                response(content, "max_tokens")
            };
            let replies = Arc::new(Mutex::new(VecDeque::from([
                first,
                response(signed("resumed"), "end_turn"),
            ])));
            let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
            let seen = requests.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/", listener.local_addr().unwrap());
            let app = Router::new().route(
                "/",
                post(move |Json(request): Json<Value>| {
                    seen.lock().unwrap().push(request);
                    let reply = replies
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("no finalizer or retry expected");
                    async move {
                        if !streaming {
                            return Json(reply).into_response();
                        }
                        let body = if let Some(events) = reply.as_array() {
                            events.iter().cloned().map(sse).collect::<String>()
                        } else {
                            wire(&reply)
                        };
                        let bytes = body
                            .into_bytes()
                            .into_iter()
                            .map(|byte| Ok::<_, Infallible>(vec![byte]));
                        (
                            [("content-type", "text/event-stream")],
                            Body::from_stream(futures::stream::iter(bytes)),
                        )
                            .into_response()
                    }
                }),
            );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let model = MessagesModel::try_new(
                serde_json::from_value(
                    json!({"endpoint":endpoint,"model":"test","stream":streaming}),
                )
                .unwrap(),
            )
            .unwrap();
            let root = tempfile::tempdir().unwrap();
            let scope = Scope::try_new(ScopeData {
                principal: "u".into(),
                tenant: "t".into(),
                session: "output-limit".into(),
            })
            .unwrap();
            let key = scope.key().unwrap();
            {
                let store = FileStore::try_new(root.path()).unwrap();
                let engine = Engine::try_new(EngineOptions {
                    model: &model,
                    tools: &Local,
                    store: &store,
                    skills: None,
                    events: &NoEvents,
                    system: "system".into(),
                    budget: Budget::default(),
                })
                .unwrap();
                let result = engine
                    .run(
                        RunInput::try_prompt(scope.clone(), "start").unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(result.termination, Termination::ModelOutputLimit);
                assert_eq!(result.progress.model_turns, 1);
                assert_eq!(result.progress.tool_calls, 0);
                assert_eq!(
                    result.output,
                    if empty {
                        "Model output limit reached. Resume from the saved checkpoint."
                    } else {
                        "日本🌸tail"
                    }
                );
                assert!(result.pending.is_empty());
                assert_eq!(requests.lock().unwrap().len(), 1);
                let cp = store.load(&key).await.unwrap().unwrap();
                assert_eq!(
                    cp.messages.len(),
                    2,
                    "save one assistant without a fabricated fallback"
                );
                assert!(cp.pending.is_empty());
                let MessageData::Assistant {
                    text,
                    calls,
                    replay,
                    reasoning,
                } = cp.messages[1].as_ref()
                else {
                    panic!("missing saved assistant")
                };
                assert_eq!(text, if empty { "" } else { "日本🌸tail" });
                assert!(calls.is_empty());
                assert_eq!(
                    reasoning.as_ref().map(|r| r.text.as_str()),
                    if empty { None } else { Some("reason") }
                );
                assert!(
                    replay
                        .as_ref()
                        .map_or(&[][..], |r| &r.blocks)
                        .iter()
                        .all(|b| !matches!(b, ReplayBlockData::ToolCall { .. }))
                );
            }
            let store = FileStore::try_new(root.path()).unwrap();
            let engine = Engine::try_new(EngineOptions {
                model: &model,
                tools: &Local,
                store: &store,
                skills: None,
                events: &NoEvents,
                system: "system".into(),
                budget: Budget::default(),
            })
            .unwrap();
            let result = engine
                .run(
                    RunInput::try_prompt(scope, "continue").unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.output, "resumed");
            let seen = requests.lock().unwrap();
            assert_eq!(seen.len(), 2);
            if !empty {
                assert_eq!(seen[1]["messages"][1]["content"], retained);
            }
            assert!(!seen[1].to_string().contains("discard"));
            server.abort();
        }
    }
}
