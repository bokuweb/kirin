use async_trait::async_trait;
use axum::{Json, Router, body::Body, response::IntoResponse, routing::post};
use kirin_core::*;
use kirin_model::ConfiguredModel;
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

struct NoTools;
#[async_trait]
impl Toolbox for NoTools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("reasoning cannot dispatch tools")
    }
}

fn wire(reply: &Value, messages: bool) -> String {
    let events = if messages {
        let mut start = reply.clone();
        start["content"] = json!([]);
        start["stop_reason"] = Value::Null;
        let mut events = vec![json!({"type":"message_start","message":start})];
        for (index, block) in reply["content"].as_array().unwrap().iter().enumerate() {
            events.push(json!({"type":"content_block_start","index":index,"content_block":block}));
            events.push(json!({"type":"content_block_stop","index":index}));
        }
        events.extend([
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":reply["usage"]}),
            json!({"type":"message_stop"}),
        ]);
        events
    } else {
        vec![
            json!({"choices":[{"index":0,"delta":reply["choices"][0]["message"],"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":reply["usage"]}),
        ]
    };
    let mut wire: String = events
        .iter()
        .map(|event| {
            if messages {
                format!(
                    "event: {}\ndata: {event}\n\n",
                    event["type"].as_str().unwrap()
                )
            } else {
                format!("data: {event}\n\n")
            }
        })
        .collect();
    if !messages {
        wire.push_str("data: [DONE]\n\n");
    }
    wire
}

// Exercise the adapter, engine, checked persistence and next-turn wire replay.
// Signed/empty signed/redacted Messages content also has no public answer text.
#[tokio::test]
async fn reasoning_only_completion_survives_reopen_without_retry_or_fabricated_answer() {
    exercise_reasoning_completion(false).await;
}

#[tokio::test]
async fn recovery_requests_an_answer_without_replaying_reasoning() {
    exercise_reasoning_completion(true).await;
}

async fn exercise_reasoning_completion(recover: bool) {
    for streaming in [false, true] {
        for kind in 0..4 {
            let messages = kind != 0;
            let block = match kind {
                1 => json!({"type":"thinking","thinking":"PRIVATE🌸","signature":"signature"}),
                2 => json!({"type":"redacted_thinking","data":"OPAQUE"}),
                3 => json!({"type":"thinking","thinking":"","signature":"signature"}),
                _ => Value::Null,
            };
            let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
            let seen = requests.clone();
            let native = block.clone();
            let app = Router::new().route("/", post(move |Json(request): Json<Value>| {
                let mut seen = seen.lock().unwrap();
                assert!(seen.len() < 2, "unexpected model retry or finalizer");
                let first = seen.is_empty();
                seen.push(request);
                let reply = if messages {
                    json!({"type":"message","role":"assistant","content":if first {json!([native.clone()])} else {json!([{"type":"text","text":"resumed"}])},"stop_reason":"end_turn","usage":{"input_tokens":17,"output_tokens":9}})
                } else {
                    json!({"choices":[{"message":if first {json!({"content":"","reasoning_content":"PRIVATE🌸"})} else {json!({"content":"resumed"})},"finish_reason":"stop"}],"usage":{"prompt_tokens":17,"completion_tokens":9}})
                };
                async move {
                    if !streaming { return Json(reply).into_response(); }
                    let bytes = wire(&reply, messages).into_bytes().into_iter().map(|byte|Ok::<_,Infallible>(vec![byte]));
                    ([("content-type","text/event-stream")],Body::from_stream(futures::stream::iter(bytes))).into_response()
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let model = ConfiguredModel::try_new(serde_json::from_value(json!({"endpoint":endpoint,"model":"test","protocol":if messages {"messages"} else {"chat_completions"},"stream":streaming})).unwrap()).unwrap();
            let root = tempfile::tempdir().unwrap();
            let scope = Scope::try_new(ScopeData {
                principal: "u".into(),
                tenant: "t".into(),
                session: "reasoning-completion".into(),
            })
            .unwrap();
            let key = scope.key().unwrap();
            if recover {
                let store = FileStore::try_new(root.path()).unwrap();
                let result = engine(&model, &store)
                    .with_empty_answer_recovery()
                    .run(
                        RunInput::try_prompt(scope, "start").unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(result.termination, Termination::FinalResponse);
                assert_eq!(result.output, "resumed");
                assert_eq!(
                    (result.progress.model_turns, result.progress.retries),
                    (2, 0)
                );
                let cp = store.load(&key).await.unwrap().unwrap();
                let history = serde_json::to_string(&cp.messages).unwrap();
                assert_eq!(cp.messages.len(), 2);
                assert!(!history.contains("public answer"));
                let seen = requests.lock().unwrap();
                assert_eq!(seen.len(), 2);
                let retry = &seen[1]["messages"];
                assert!(
                    retry
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|m| m["role"] != "assistant")
                );
                let request = retry.to_string();
                assert!(request.contains("public answer"));
                for marker in ["PRIVATE🌸", "OPAQUE", "signature"] {
                    assert!(!request.contains(marker) && !history.contains(marker));
                }
                server.abort();
                continue;
            }
            let saved;
            let revision;
            {
                let store = FileStore::try_new(root.path()).unwrap();
                let result = engine(&model, &store)
                    .run(
                        RunInput::try_prompt(scope.clone(), "start").unwrap(),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    result.termination,
                    Termination::FinalResponse,
                    "kind {kind}, stream {streaming}"
                );
                assert!(
                    result.output.is_empty(),
                    "never invent answer text or expose reasoning"
                );
                assert_eq!(
                    (
                        result.progress.model_turns,
                        result.progress.tool_calls,
                        result.progress.retries
                    ),
                    (1, 0, 0)
                );
                assert_eq!(requests.lock().unwrap().len(), 1);
                let cp = store.load(&key).await.unwrap().unwrap();
                assert_eq!(cp.messages.len(), 2);
                let MessageData::Assistant {
                    text,
                    reasoning,
                    calls,
                    replay,
                } = cp.messages[1].as_ref()
                else {
                    panic!("missing assistant")
                };
                assert!(text.is_empty() && calls.is_empty());
                assert_eq!(
                    reasoning.as_ref().map(|r| r.text.as_str()),
                    if kind <= 1 { Some("PRIVATE🌸") } else { None }
                );
                if messages {
                    assert_eq!(replay.as_ref().unwrap().blocks.len(), 1);
                    match &replay.as_ref().unwrap().blocks[0] {
                        ReplayBlockData::Reasoning { text, signature } => {
                            assert_eq!(text, if kind == 1 { "PRIVATE🌸" } else { "" });
                            assert_eq!(signature.as_deref(), Some("signature"));
                        }
                        ReplayBlockData::RedactedReasoning { data } => assert_eq!(data, "OPAQUE"),
                        _ => panic!("unexpected replay block"),
                    }
                } else {
                    assert!(replay.is_none());
                }
                saved = serde_json::to_value(&cp.messages).unwrap();
                revision = cp.revision;
            }
            let store = FileStore::try_new(root.path()).unwrap();
            let cp = store.load(&key).await.unwrap().unwrap();
            assert_eq!(serde_json::to_value(&cp.messages).unwrap(), saved);
            let result = engine(&model, &store)
                .run(
                    RunInput::try_prompt(scope, "continue").unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.output, "resumed");
            assert_eq!(
                serde_json::to_value(&store.load_revision(&key, revision).await.unwrap().messages)
                    .unwrap(),
                saved
            );
            let seen = requests.lock().unwrap();
            assert_eq!(seen.len(), 2);
            let assistant = seen[1]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["role"] == "assistant")
                .unwrap();
            if messages {
                assert_eq!(assistant["content"], json!([block]));
            } else {
                assert_eq!(assistant["reasoning_content"], "PRIVATE🌸");
                assert_eq!(assistant["content"], "");
            }
            server.abort();
        }
    }
}

fn engine<'a>(model: &'a dyn Model, store: &'a dyn CheckpointStore) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model,
        store,
        tools: &NoTools,
        skills: None,
        events: &NoEvents,
        system: "system".into(),
        budget: Budget::default(),
    })
    .unwrap()
}
