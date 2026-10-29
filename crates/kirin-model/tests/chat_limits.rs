use async_trait::async_trait;
use axum::{Json, Router, body::Body, response::IntoResponse, routing::post};
use kirin_core::*;
use kirin_model::OpenAiModel;
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

struct Local;
#[async_trait]
impl Toolbox for Local {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut spec = ToolSpec::try_read("read", json!({"type":"object"}))?.into_data();
        spec.local = true;
        Ok(vec![ToolSpec::try_new(spec)?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("a truncated response must never dispatch tools")
    }
}
fn wire(reply: &Value) -> String {
    let mut delta = reply["choices"][0]["message"].clone();
    if let Some(calls) = delta.get_mut("tool_calls").and_then(Value::as_array_mut) {
        for (index, call) in calls.iter_mut().enumerate() {
            call["index"] = json!(index);
        }
    }
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":delta,"finish_reason":reply["choices"][0]["finish_reason"]}]}),
        json!({"choices":[],"usage":reply["usage"]})
    )
}

#[tokio::test]
async fn truncated_chat_saves_safe_output_and_continues_after_file_store_reopen() {
    for streaming in [false, true] {
        // Empty, text+reasoning, and reasoning-only truncation are all explicit
        // unfinished turns. Ordinary reasoning-only completion is a separate policy.
        for content in 0..3 {
            let text = if content == 1 { "途中🌸" } else { "" };
            let reasoning = if content == 0 { "" } else { "計画" };
            let mut first = json!({"content":text,"reasoning_content":reasoning});
            if content != 0 {
                first["tool_calls"] = json!([
                    {"id":"discard-complete","type":"function","function":{"name":"read","arguments":"{}"}},
                    {"id":"discard-partial","type":"function","function":{"name":"read","arguments":"{"}}
                ]);
            }
            let requests = Arc::new(Mutex::new(Vec::<Value>::new()));
            let seen = requests.clone();
            let app = Router::new().route("/", post(move |Json(request): Json<Value>| {
                let mut seen = seen.lock().unwrap();
                assert!(seen.len() < 2, "unexpected retry or finalizer");
                let (message, finish) = if seen.is_empty() {
                    (first.clone(), "length")
                } else {
                    (json!({"content":"resumed"}), "stop")
                };
                seen.push(request);
                let reply = json!({"choices":[{"message":message,"finish_reason":finish}],"usage":{"prompt_tokens":17,"completion_tokens":9}});
                async move {
                    if !streaming { return Json(reply).into_response(); }
                    let bytes = wire(&reply).into_bytes().into_iter().map(|byte| Ok::<_, Infallible>(vec![byte]));
                    ([("content-type","text/event-stream")], Body::from_stream(futures::stream::iter(bytes))).into_response()
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}/", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let model = OpenAiModel::try_new(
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
                session: "chat-limit".into(),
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
                assert_eq!(
                    (result.progress.model_turns, result.progress.tool_calls),
                    (1, 0)
                );
                assert_eq!(
                    result.output,
                    if text.is_empty() {
                        "Model output limit reached. Resume from the saved checkpoint."
                    } else {
                        text
                    }
                );
                assert!(result.pending.is_empty());
                assert_eq!(requests.lock().unwrap().len(), 1);
                let cp = store.load(&key).await.unwrap().unwrap();
                assert_eq!(
                    cp.messages.len(),
                    2,
                    "one saved assistant, without a fabricated fallback"
                );
                assert!(cp.pending.is_empty());
                let MessageData::Assistant {
                    text: saved,
                    reasoning: thoughts,
                    calls,
                    replay,
                } = cp.messages[1].as_ref()
                else {
                    panic!("missing safe assistant")
                };
                assert_eq!(saved, text);
                assert_eq!(
                    thoughts.as_ref().map(|r| r.text.as_str()),
                    if reasoning.is_empty() {
                        None
                    } else {
                        Some(reasoning)
                    }
                );
                assert!(calls.is_empty() && replay.is_none());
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
            let assistant = &seen[1]["messages"][2];
            assert_eq!(assistant["role"], "assistant");
            assert_eq!(assistant["content"], text);
            if !reasoning.is_empty() {
                assert_eq!(assistant["reasoning_content"], reasoning);
            }
            assert!(assistant.get("tool_calls").is_none());
            assert!(!seen[1].to_string().contains("discard"));
            server.abort();
        }
    }
}
