use async_trait::async_trait;
use axum::{Json, Router, body::Body, routing::post};
use kirin_core::*;
use kirin_model::MessagesModel;
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Arc};
use tokio_util::sync::CancellationToken;

const REASONS: [&str; 4] = ["end_turn", "stop_sequence", "tool_use", "max_tokens"];

fn event(value: Value) -> String {
    format!(
        "event: {}\ndata: {value}\n\n",
        value["type"].as_str().unwrap()
    )
}

fn wire(reasons: &[&str], with_tool: bool) -> String {
    let mut events = vec![json!({"type":"message_start","message":{
        "type":"message","role":"assistant","content":[],"stop_reason":null,
        "usage":{"input_tokens":5,"output_tokens":0}
    }})];
    for (index, block) in [
        Some(json!({"type":"text","text":"tentative🌸"})),
        with_tool
            .then(|| json!({"type":"tool_use","id":"call-1","name":"read","input":{"path":"a"}})),
    ]
    .into_iter()
    .flatten()
    .enumerate()
    {
        events.push(json!({"type":"content_block_start","index":index,"content_block":block}));
        events.push(json!({"type":"content_block_stop","index":index}));
    }
    for reason in reasons {
        events.push(json!({"type":"message_delta","delta":{"stop_reason":reason},"usage":{"output_tokens":7}}));
        // Null/absent reasons and cumulative accounting may follow the terminal reason.
        events.push(json!({"type":"message_delta","delta":{"stop_reason":null}}));
    }
    events.push(json!({"type":"message_delta","delta":{},"usage":{"output_tokens":9}}));
    events.push(json!({"type":"message_stop"}));
    events.into_iter().map(event).collect()
}

async fn server(wire: String, fragmented: bool) -> (MessagesModel, tokio::task::JoinHandle<()>) {
    let chunks: Arc<Vec<Vec<u8>>> = Arc::new(if fragmented {
        wire.into_bytes()
            .into_iter()
            .map(|byte| vec![byte])
            .collect()
    } else {
        vec![wire.into_bytes()]
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/",
        post(move |Json(request): Json<Value>| {
            assert_eq!(request["stream"], true);
            let chunks = chunks.clone();
            async move {
                let stream = futures::stream::unfold((chunks, 0), |(chunks, index)| async move {
                    chunks
                        .get(index)
                        .cloned()
                        .map(|chunk| (Ok::<_, Infallible>(chunk), (chunks, index + 1)))
                });
                (
                    [("content-type", "text/event-stream")],
                    Body::from_stream(stream),
                )
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let model = MessagesModel::try_new(
        serde_json::from_value(json!({
            "endpoint":endpoint,"model":"test","stream":true
        }))
        .unwrap(),
    )
    .unwrap();
    (model, task)
}

fn request() -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User {
                text: "hello".into(),
            })
            .expect("valid message"),
        ],
        tools: vec![ToolSpec::try_read("read", json!({"type":"object"})).unwrap()],
        max_output_tokens: 100,
    })
    .unwrap()
}

#[tokio::test]
async fn conflicting_terminal_reasons_are_rejected_in_either_order() {
    let mut admitted = vec![];
    for first in REASONS {
        for second in REASONS.into_iter().filter(|second| *second != first) {
            for fragmented in [false, true] {
                // Ensure the last reason would otherwise be a valid completion.
                let (model, task) =
                    server(wire(&[first, second], second == "tool_use"), fragmented).await;
                let result = model.complete(request(), CancellationToken::new()).await;
                task.abort();
                if !matches!(result, Err(Error::Adapter(_))) {
                    admitted.push((first, second, fragmented));
                }
            }
        }
    }
    assert!(
        admitted.is_empty(),
        "conflicting reasons admitted: {admitted:?}"
    );
}

#[tokio::test]
async fn identical_terminal_reasons_and_later_usage_remain_compatible() {
    for reason in REASONS {
        for fragmented in [false, true] {
            let (model, task) = server(
                wire(
                    &[reason, reason],
                    matches!(reason, "tool_use" | "max_tokens"),
                ),
                fragmented,
            )
            .await;
            let result = model.complete(request(), CancellationToken::new()).await;
            task.abort();
            let response = result.unwrap();
            assert_eq!(response.text, "tentative🌸");
            assert_eq!(response.output_tokens, 9);
            assert_eq!(response.calls.len(), usize::from(reason == "tool_use"));
            assert_eq!(
                response.finish,
                if reason == "max_tokens" {
                    ModelFinish::MaxTokens
                } else {
                    ModelFinish::Complete
                }
            );
            if reason == "tool_use" {
                assert_eq!(response.calls[0].arguments, json!({"path":"a"}));
            }
        }
    }
}

struct Local;
#[async_trait]
impl Toolbox for Local {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut data = ToolSpec::try_read("read", json!({"type":"object"}))?.into_data();
        data.local = true;
        Ok(vec![ToolSpec::try_new(data)?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("local tools cannot be dispatched on the server")
    }
}

#[tokio::test]
async fn conflicting_terminal_reasons_never_reach_durable_history_or_local_handoff() {
    for reasons in [["max_tokens", "tool_use"], ["tool_use", "max_tokens"]] {
        for fragmented in [false, true] {
            let (model, task) = server(wire(&reasons, true), fragmented).await;
            let root = tempfile::tempdir().unwrap();
            let scope = Scope::try_new(ScopeData {
                principal: "u".into(),
                tenant: "t".into(),
                session: "terminal".into(),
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
                    RunInput::try_prompt(scope, "hello").unwrap(),
                    CancellationToken::new(),
                )
                .await;
            task.abort();
            let result = result.unwrap();
            assert_eq!(
                result.termination,
                Termination::FatalError,
                "{reasons:?}, fragmented={fragmented}"
            );
            assert!(result.pending.is_empty());
            assert_eq!(result.progress.tool_calls, 0);
            assert_eq!(result.progress.retries, 0);
            drop(engine);
            drop(store);
            let reopened = FileStore::try_new(root.path()).unwrap();
            let revision = reopened.load(&key).await.unwrap().unwrap().revision;
            for revision in 1..=revision {
                let checkpoint = reopened.load_revision(&key, revision).await.unwrap();
                assert!(checkpoint.pending.is_empty());
                for message in &checkpoint.messages {
                    if let MessageData::Assistant {
                        text,
                        calls,
                        replay,
                        ..
                    } = message.as_ref()
                    {
                        assert!(!text.contains("tentative"));
                        assert!(calls.is_empty());
                        assert!(replay.is_none());
                    }
                }
            }
        }
    }
}
