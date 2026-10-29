use axum::{Router, body::Body, http::Response, routing::post};
use futures::stream;
use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};
use std::{
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Observer(Mutex<Vec<ModelDelta>>, tokio::sync::Notify);
impl ModelObserver for Observer {
    fn emit(&self, delta: ModelDelta) {
        self.0.lock().unwrap().push(delta);
        self.1.notify_one();
    }
}
fn request() -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User { text: "hi".into() }).expect("valid message"),
        ],
        tools: vec![],
        max_output_tokens: 100,
    })
    .unwrap()
}
fn chunk(delta: Value, finish: Value) -> String {
    format!(
        "data: {}\r\n\r\n",
        json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    )
}
async fn server(
    bytes: Vec<Vec<u8>>,
    stalled: bool,
    idle: u64,
) -> (OpenAiModel, tokio::task::JoinHandle<()>) {
    let (model, task, _) = tracked_server(bytes, stalled, idle).await;
    (model, task)
}
struct Dropped(Arc<tokio::sync::Notify>);
impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}
async fn tracked_server(
    bytes: Vec<Vec<u8>>,
    stalled: bool,
    idle: u64,
) -> (
    OpenAiModel,
    tokio::task::JoinHandle<()>,
    Arc<tokio::sync::Notify>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let bytes = Arc::new(bytes);
    let dropped = Arc::new(tokio::sync::Notify::new());
    let notification = dropped.clone();
    let app = Router::new().route(
        "/",
        post(move |axum::Json(value): axum::Json<Value>| {
            let bytes = bytes.clone();
            let guard = Dropped(notification.clone());
            async move {
                assert_eq!(value["stream"], true);
                assert_eq!(value["stream_options"]["include_usage"], true);
                let source =
                    stream::unfold((bytes, 0, guard), move |(bytes, i, guard)| async move {
                        if let Some(b) = bytes.get(i) {
                            Some((Ok::<_, Infallible>(b.clone()), (bytes, i + 1, guard)))
                        } else if stalled {
                            std::future::pending::<()>().await;
                            drop(guard);
                            None
                        } else {
                            None
                        }
                    });
                Response::builder()
                    .header("content-type", "text/event-stream; charset=utf-8")
                    .body(Body::from_stream(source))
                    .unwrap()
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = serde_json::from_value(json!({"endpoint":format!("http://{address}/"),"model":"test","stream":true,"stream_idle_timeout_ms":idle})).unwrap();
    (OpenAiModel::try_new(config).unwrap(), task, dropped)
}

#[tokio::test]
async fn byte_split_unicode_and_interleaved_calls_settle_only_after_done() {
    let wire = format!(
        "\u{feff}: keepalive\r\n\r\n{}{}{}{}{}data: {}\n\ndata: [DONE]\n\n",
        chunk(json!({"role":"assistant","content":"調査"}), Value::Null),
        chunk(
            json!({"tool_calls":[{"index":1,"id":"b","type":"function","function":{"name":"second","arguments":"{\"b\":"}},{"index":0,"id":"a","type":"function","function":{"name":"first","arguments":"{"}}]}),
            Value::Null
        ),
        chunk(
            json!({"content":"結果","tool_calls":[{"index":0,"function":{"arguments":"\"a\":1}"}}]}),
            Value::Null
        ),
        chunk(
            json!({"tool_calls":[{"index":1,"function":{"arguments":"2}"}}]}),
            Value::Null
        ),
        chunk(json!({}), json!("tool_calls")),
        json!({"choices":[],"usage":{"prompt_tokens":17,"completion_tokens":9}})
    );
    let (model, task) = server(wire.bytes().map(|b| vec![b]).collect(), true, 1000).await;
    let observer = Observer::default();
    let response = tokio::time::timeout(
        Duration::from_secs(2),
        model.complete_streaming(request(), CancellationToken::new(), &observer),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.text, "調査結果");
    assert_eq!(
        response
            .calls
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(response.calls[0].arguments, json!({"a":1}));
    assert_eq!(response.calls[1].arguments, json!({"b":2}));
    assert_eq!((response.input_tokens, response.output_tokens), (17, 9));
    let events = observer.0.lock().unwrap();
    assert_eq!(events.len(), 7);
    assert!(matches!(
        events.last().unwrap().to_data(),
        ModelDeltaData::Usage {
            input_tokens: 17,
            output_tokens: 9,
            ..
        }
    ));
    task.abort();
}

#[tokio::test]
async fn output_limit_discards_complete_and_incomplete_calls_after_terminal_marker() {
    for empty in [false, true] {
        let mut wire = String::new();
        if !empty {
            wire.push_str(&chunk(
                json!({"content":"途中🌸","reasoning_content":"計画"}),
                Value::Null,
            ));
            wire.push_str(&chunk(
                json!({"tool_calls":[
                    {"index":0,"id":"complete","function":{"name":"read","arguments":"{}"}},
                    {"index":1,"id":"partial","function":{"name":"read","arguments":"{"}},
                    {"index":7,"function":{"arguments":"["}}
                ]}),
                Value::Null,
            ));
        }
        wire.push_str(&chunk(json!({}), json!("length")));
        // Even explicit truncation needs the terminal marker to settle.
        let (model, task) = server(vec![wire.clone().into_bytes()], false, 1000).await;
        assert!(matches!(
            model.complete(request(), CancellationToken::new()).await,
            Err(Error::Transient)
        ));
        task.abort();
        wire.push_str("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":17,\"completion_tokens\":9}}\n\ndata: [DONE]\n\n");
        let (model, task) = server(wire.bytes().map(|b| vec![b]).collect(), true, 1000).await;
        let observer = Observer::default();
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            model.complete_streaming(request(), CancellationToken::new(), &observer),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response.finish, ModelFinish::MaxTokens);
        assert_eq!(response.text, if empty { "" } else { "途中🌸" });
        assert_eq!(
            response.reasoning.as_ref().map(|r| r.text.as_str()),
            if empty { None } else { Some("計画") }
        );
        assert!(response.calls.is_empty());
        assert_eq!((response.input_tokens, response.output_tokens), (17, 9));
        task.abort();
    }
}

#[tokio::test]
async fn incomplete_malformed_or_failed_streams_never_return_a_response() {
    let start = chunk(json!({"content":"partial"}), Value::Null);
    let stop = chunk(json!({}), json!("stop"));
    let done = "data: [DONE]\n\n";
    let cases = vec![
        start.clone(),
        format!("{start}{done}"),
        format!("{start}{stop}"),
        format!("{start}data: {{\n\n{done}"),
        format!("{start}data: {{\"error\":{{\"message\":\"private provider detail\"}}}}\n\n{done}"),
        format!("{start}{}{done}", chunk(json!({}), json!("content_filter"))),
        format!("{start}{}{done}", chunk(json!({}), json!("unexpected"))),
        format!(
            "{start}{}{}{done}",
            chunk(json!({}), json!("length")),
            chunk(json!({"content":"late"}), Value::Null)
        ),
        format!(
            "{start}{stop}{}{done}",
            chunk(json!({"content":"late"}), Value::Null)
        ),
        format!("{}{done}", chunk(json!({}), json!("stop"))),
        format!(
            "{}{}{done}",
            chunk(
                json!({"tool_calls":[{"index":0,"id":"x","function":{"name":"read","arguments":"{"}}]}),
                Value::Null
            ),
            chunk(json!({}), json!("tool_calls"))
        ),
        format!(
            "{}{}{done}",
            chunk(
                json!({"tool_calls":[{"index":1,"id":"x","function":{"name":"read","arguments":"{}"}}]}),
                Value::Null
            ),
            chunk(json!({}), json!("tool_calls"))
        ),
        format!(
            "data: {{\"choices\":[{{\"index\":1,\"delta\":{{\"content\":\"wrong\"}}}}]}}\n\n{done}"
        ),
    ];
    for wire in cases {
        let (model, task) = server(vec![wire.into_bytes()], false, 1000).await;
        let result = model.complete(request(), CancellationToken::new()).await;
        assert!(result.is_err());
        assert!(
            !result
                .unwrap_err()
                .to_string()
                .contains("private provider detail")
        );
        task.abort();
    }
}

#[tokio::test]
async fn cancellation_and_idle_timeout_interrupt_partial_streams() {
    for cancelled in [false, true] {
        let (model, task, dropped) = tracked_server(
            vec![chunk(json!({"content":"partial"}), Value::Null).into_bytes()],
            true,
            if cancelled { 1000 } else { 100 },
        )
        .await;
        let token = CancellationToken::new();
        let observer = Observer::default();
        let future = model.complete_streaming(request(), token.clone(), &observer);
        tokio::pin!(future);
        if cancelled {
            tokio::select! { r=&mut future => panic!("completed early: {r:?}"), _=observer.1.notified()=>{} }
            token.cancel();
        }
        let result = tokio::time::timeout(Duration::from_secs(1), future)
            .await
            .unwrap();
        assert!(matches!(result, Err(Error::Cancelled)) == cancelled);
        if !cancelled {
            assert!(matches!(result, Err(Error::Transient)));
        }
        assert_eq!(observer.0.lock().unwrap().len(), 1);
        tokio::time::timeout(Duration::from_secs(1), dropped.notified())
            .await
            .expect("cancelled or timed-out body must close the connection");
        task.abort();
    }
}

#[tokio::test]
async fn cancellation_from_final_usage_observer_wins_over_ready_response() {
    struct CancelAtUsage(CancellationToken);
    impl ModelObserver for CancelAtUsage {
        fn emit(&self, delta: ModelDelta) {
            if matches!(delta.to_data(), ModelDeltaData::Usage { .. }) {
                self.0.cancel();
            }
        }
    }
    let (model, task) = server(
        vec![
            format!(
                "{}data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":1,\"completion_tokens\":2}}}}\n\ndata: [DONE]\n\n",
                chunk(json!({"content":"answer"}), json!("stop"))
            )
            .into_bytes(),
        ],
        true,
        1000,
    )
    .await;
    let cancel = CancellationToken::new();
    let observer = CancelAtUsage(cancel.clone());
    assert!(matches!(
        model.complete_streaming(request(), cancel, &observer).await,
        Err(Error::Cancelled)
    ));
    task.abort();
}

#[test]
fn streaming_config_and_delta_instances_require_validation() {
    for idle in [0, 3_600_001] {
        let config = serde_json::from_value(json!({"endpoint":"http://localhost/","model":"test","stream":true,"stream_idle_timeout_ms":idle})).unwrap();
        assert!(OpenAiModel::try_new(config).is_err());
    }
    for raw in [
        json!({"type":"text","text":""}),
        json!({"type":"tool_call","index":128,"arguments":"{}"}),
        json!({"type":"tool_call","index":0,"id":"","arguments":"{}"}),
    ] {
        assert!(serde_json::from_value::<ModelDelta>(raw).is_err());
    }
}

#[test]
fn legacy_events_roundtrip_and_stream_event_context_is_validated() {
    let legacy =
        json!({"kind":"run_finished","revision":1,"model_turns":0,"tool_calls":0,"tool":null});
    let event: Event = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(event).unwrap(), legacy);
    for (kind, attempt, delta, turns) in [
        (
            "model_delta",
            Value::Null,
            json!({"type":"text","text":"hello"}),
            1,
        ),
        ("model_delta", json!(0), Value::Null, 1),
        ("model_attempt_started", json!(0), Value::Null, 0),
        ("tool_started", json!(0), Value::Null, 1),
        (
            "model_attempt_completed",
            json!(0),
            json!({"type":"text","text":"hello"}),
            1,
        ),
    ] {
        assert!(serde_json::from_value::<Event>(json!({"kind":kind,"revision":1,"model_turns":turns,"tool_calls":0,"tool":null,"model_attempt":attempt,"model_delta":delta})).is_err());
    }
}

#[tokio::test]
async fn failed_stream_keeps_reported_usage_without_committing_a_response() {
    let wire = format!(
        "{}data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":3,\"completion_tokens\":4,\"total_tokens\":7}}}}\n\n",
        chunk(json!({"content":"preview"}), Value::Null)
    );
    let (model, task) = server(vec![wire.into_bytes()], false, 1000).await;
    let observer = Observer::default();
    assert!(
        model
            .complete_streaming(request(), CancellationToken::new(), &observer)
            .await
            .is_err()
    );
    let events = observer.0.lock().unwrap();
    let report = events.iter().find_map(ModelDelta::usage).unwrap();
    assert_eq!(
        serde_json::to_value(report).unwrap(),
        json!({"inputTokens":3,"outputTokens":4,"totalTokens":7})
    );
    task.abort();
}
#[tokio::test]
async fn successful_stream_without_usage_does_not_manufacture_zero() {
    let wire = format!(
        "{}data: [DONE]\n\n",
        chunk(json!({"content":"answer"}), json!("stop"))
    );
    let (model, task) = server(vec![wire.into_bytes()], false, 1000).await;
    let observer = Observer::default();
    let response = model
        .complete_streaming(request(), CancellationToken::new(), &observer)
        .await
        .unwrap();
    assert!(response.usage.is_none());
    assert!(
        observer
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|d| d.usage().is_none())
    );
    task.abort();
}
