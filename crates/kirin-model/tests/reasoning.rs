use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};

#[test]
fn reasoning_is_durable_and_replayed_without_becoming_answer_text() {
    let response = decode_response(json!({"choices":[{"finish_reason":"tool_calls","message":{
        "content":null,"reasoning_content":"確認してから回答する。",
        "tool_calls":[{"id":"read-1","type":"function","function":{"name":"read","arguments":"{}"}}]
    }}]}))
    .unwrap();
    let serialized = serde_json::to_value(&response).unwrap();
    assert_eq!(serialized["reasoning"]["text"], "確認してから回答する。");
    assert_eq!(response.text, "");
    let assistant: Message =
        serde_json::from_value(json!({"role":"assistant","text":"","calls":response.calls,
        "reasoning":serialized["reasoning"]}))
        .unwrap();
    let request = ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            assistant,
            Message::try_new(MessageData::Tool {
                call_id: "read-1".into(),
                result: ToolResult::text("result"),
                read_only: true,
            })
            .expect("valid message"),
        ],
        tools: vec![ToolSpec::try_read("read", json!({"type":"object"})).unwrap()],
        max_output_tokens: 100,
    })
    .unwrap();
    let encoded = encode_request("test", request).unwrap();
    assert_eq!(
        encoded["messages"][1]["reasoning_content"],
        "確認してから回答する。"
    );
    assert_eq!(encoded["messages"][1]["content"], "");
}

#[test]
fn malformed_or_unsupported_reasoning_is_never_silently_dropped() {
    for reasoning in [
        json!({"secret":"private"}),
        json!(["private"]),
        json!(5),
        json!(true),
        json!("x".repeat(4_000_001)),
    ] {
        let response = decode_response(
            json!({"choices":[{"message":{"content":"answer","reasoning_content":reasoning}}]}),
        );
        assert!(response.is_err());
        assert!(!response.unwrap_err().to_string().contains("private"));
    }
    for field in ["reasoning", "refusal", "audio"] {
        let mut message = json!({"content":"answer"});
        message[field] = json!("private");
        assert!(
            decode_response(json!({"choices":[{"message":message}]})).is_err(),
            "{field}"
        );
    }
    for value in [Value::Null, json!("")] {
        let response = decode_response(
            json!({"choices":[{"message":{"content":"answer","reasoning_content":value}}]}),
        )
        .unwrap();
        assert!(
            serde_json::to_value(response)
                .unwrap()
                .get("reasoning")
                .is_none()
        );
    }
}

#[test]
fn thinking_configuration_and_validated_reasoning_boundaries() {
    let config: OpenAiConfig=serde_json::from_value(json!({"endpoint":"http://localhost/","model":"test","thinking":{"type":"enabled"},"reasoning_effort":"high"})).unwrap();
    OpenAiModel::try_new(config).unwrap();
    for fields in [
        json!({"thinking":{"type":"unknown"}}),
        json!({"thinking":{"type":"enabled","budget":3}}),
        json!({"reasoning_effort":"unknown"}),
    ] {
        let mut config = json!({"endpoint":"http://localhost/","model":"test"});
        config
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        assert!(serde_json::from_value::<OpenAiConfig>(config).is_err());
    }
    for text in ["".to_string(), "x".repeat(4_000_001)] {
        let response = json!({"text":"answer","calls":[],"input_tokens":0,"output_tokens":0,"reasoning":{"text":text}});
        assert!(serde_json::from_value::<ModelResponse>(response.clone()).is_err());
        assert!(
            serde_json::from_value::<Message>(
                json!({"role":"assistant","text":"answer","reasoning":response["reasoning"]})
            )
            .is_err()
        );
    }
    let boundary = ModelReasoning::try_new(ModelReasoningData {
        text: "x".repeat(4_000_000),
    })
    .unwrap();
    assert_eq!(boundary.text.len(), 4_000_000);
    assert!(
        serde_json::from_value::<ModelReasoning>(json!({"text":"valid","extra":"unsupported"}))
            .is_err()
    );
    let old = json!({"role":"assistant","text":"answer","calls":[]});
    let message: Message = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(serde_json::to_value(message).unwrap(), old);
}

use async_trait::async_trait;
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use kirin_store::FileStore;
use std::{
    collections::VecDeque,
    convert::Infallible,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

struct LocalTool;
#[async_trait]
impl Toolbox for LocalTool {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut spec = ToolSpec::try_read("read", json!({"type":"object"}))?.into_data();
        spec.local = true;
        Ok(vec![ToolSpec::try_new(spec)?])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("a local call must be handed to the host");
    }
}
#[derive(Default)]
struct Events(Mutex<Vec<Event>>);
impl EventSink for Events {
    fn emit(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}
struct Wire {
    streaming: bool,
    requests: Mutex<Vec<Value>>,
    replies: Mutex<VecDeque<Value>>,
}
async fn respond(State(state): State<Arc<Wire>>, Json(request): Json<Value>) -> Response {
    assert_eq!(request["thinking"], json!({"type":"enabled"}));
    assert_eq!(request["reasoning_effort"], "high");
    assert_eq!(request["stream"], state.streaming);
    state.requests.lock().unwrap().push(request);
    let reply = state
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .expect("unexpected request");
    if !state.streaming {
        return Json(reply).into_response();
    }
    let message = &reply["choices"][0]["message"];
    let mut wire = String::new();
    // Reasoning may span JSON events and arbitrary UTF-8 transport boundaries.
    for ch in message["reasoning_content"].as_str().unwrap().chars() {
        wire.push_str(&format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":{"reasoning_content":ch.to_string()},"finish_reason":null}]})));
    }
    let mut delta = json!({"content":message["content"]});
    if let Some(calls) = message["tool_calls"].as_array() {
        delta["tool_calls"] = json!(
            calls
                .iter()
                .enumerate()
                .map(|(i, call)| {
                    let mut call = call.clone();
                    call["index"] = json!(i);
                    call
                })
                .collect::<Vec<_>>()
        );
    }
    wire.push_str(&format!("data: {}\n\ndata: [DONE]\n\n",json!({"choices":[{"index":0,"delta":delta,"finish_reason":reply["choices"][0]["finish_reason"]}]})));
    let chunks = wire
        .into_bytes()
        .into_iter()
        .map(|b| Ok::<_, Infallible>(vec![b]));
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(futures::stream::iter(chunks)),
    )
        .into_response()
}

#[tokio::test]
async fn http_reasoning_survives_local_suspension_store_reopen_and_new_user_turn() {
    for streaming in [false, true] {
        let wire = Arc::new(Wire {
            streaming,
            requests: Mutex::default(),
            replies: Mutex::new(VecDeque::from([
                json!({"choices":[{"finish_reason":"tool_calls","message":{"content":null,"reasoning_content":"根拠を読む。","tool_calls":[{"id":"read-1","type":"function","function":{"name":"read","arguments":"{}"}}]}}]}),
                json!({"choices":[{"finish_reason":"stop","message":{"content":"answer-1","reasoning_content":"根拠を確認した。"}}]}),
                json!({"choices":[{"finish_reason":"stop","message":{"content":"answer-2","reasoning_content":"前の回答を再確認した。"}}]}),
            ])),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/", post(respond))
            .with_state(wire.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let model=OpenAiModel::try_new(serde_json::from_value(json!({"endpoint":endpoint,"model":"test","stream":streaming,"thinking":{"type":"enabled"},"reasoning_effort":"high"})).unwrap()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let scope = Scope::try_new(ScopeData {
            principal: "u".into(),
            tenant: "t".into(),
            session: "reasoning".into(),
        })
        .unwrap();
        let key = scope.key().unwrap();
        let events = Events::default();
        let store = FileStore::try_new(root.path()).unwrap();
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &LocalTool,
            store: &store,
            skills: None,
            events: &events,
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
            _ => panic!("local token"),
        };
        let suspended = store.load(&key).await.unwrap().unwrap();
        assert_eq!(
            serde_json::to_value(&suspended).unwrap()["messages"][1]["reasoning"]["text"],
            "根拠を読む。"
        );
        drop(engine);
        drop(store);
        // Reconstruct the repository and engine, as a host restart would do.
        let reopened = FileStore::try_new(root.path()).unwrap();
        let engine = Engine::try_new(EngineOptions {
            model: &model,
            tools: &LocalTool,
            store: &reopened,
            skills: None,
            events: &events,
            system: "system".into(),
            budget: Budget::default(),
        })
        .unwrap();
        let mut resume = RunInput::try_prompt(scope.clone(), "unused")
            .unwrap()
            .into_data();
        resume.prompt = None;
        resume.local_result = Some(
            LocalResult::try_new(LocalResultData {
                call_id: "read-1".into(),
                token,
                result: ToolResult::text("local-result"),
            })
            .unwrap(),
        );
        let result = engine
            .run(RunInput::try_new(resume).unwrap(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.output, "answer-1");
        let result = engine
            .run(
                RunInput::try_prompt(scope, "second").unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.output, "answer-2");
        let requests = wire.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests[1]["messages"][2]["reasoning_content"],
            "根拠を読む。"
        );
        assert_eq!(
            serde_json::from_str::<Value>(requests[1]["messages"][3]["content"].as_str().unwrap())
                .unwrap(),
            json!({"content":[{"type":"text","text":"local-result"}],"isError":false})
        );
        assert_eq!(
            requests[2]["messages"][2]["reasoning_content"],
            "根拠を読む。"
        );
        assert_eq!(
            requests[2]["messages"][4]["reasoning_content"],
            "根拠を確認した。"
        );
        assert_eq!(requests[2]["messages"][5]["content"], "second");
        assert!(wire.replies.lock().unwrap().is_empty());
        let final_cp = reopened.load(&key).await.unwrap().unwrap();
        let reasoning: Vec<_> = final_cp
            .messages
            .iter()
            .filter_map(|m| match m.as_ref() {
                MessageData::Assistant {
                    reasoning: Some(r), ..
                } => Some(r.text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning,
            vec!["根拠を読む。", "根拠を確認した。", "前の回答を再確認した。"]
        );
        assert_eq!(
            reopened
                .load_revision(&key, suspended.revision)
                .await
                .unwrap(),
            suspended
        );
        let previews: String = events
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| event.model_delta.as_ref())
            .filter_map(|d| match d.to_data() {
                ModelDeltaData::Reasoning { text } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            previews,
            if streaming {
                "根拠を読む。根拠を確認した。前の回答を再確認した。"
            } else {
                ""
            }
        );
        server.abort();
    }
}
