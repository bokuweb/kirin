use axum::{Json, Router, body::Body, http::HeaderMap, response::IntoResponse, routing::post};
use kirin_core::*;
use kirin_model::*;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn config() -> Value {
    json!({"endpoint":"http://127.0.0.1:1/","model":"test"})
}

#[test]
fn invalid_model_identifiers_are_rejected_before_client_construction() {
    for model in [
        "".into(),
        " \t".into(),
        "bad\nmodel".into(),
        "bad\u{7f}model".into(),
        "x".repeat(257),
    ] {
        for protocol in ["chat_completions", "messages"] {
            let mut value = config();
            value["protocol"] = json!(protocol);
            value["model"] = json!(model);
            let parsed: ModelConfig = serde_json::from_value(value).unwrap();
            assert!(
                matches!(ConfiguredModel::try_new(parsed), Err(Error::Invalid(_))),
                "{protocol}"
            );
        }
    }
    for model in [
        "gemma-4-31b".into(),
        "deepseek-flash".into(),
        "x".repeat(256),
    ] {
        let mut value = config();
        value["model"] = json!(model);
        assert!(ConfiguredModel::try_new(serde_json::from_value(value).unwrap()).is_ok());
    }
}

async fn server() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route("/", post(|headers: HeaderMap, Json(body): Json<Value>| async move {
        if body["model"] == "auth-fixture" {
            assert_eq!(headers["authorization"], "Bearer fixture-token");
        } else {
            assert!(!headers.contains_key("authorization"));
            let expected = if body["model"] == "none-fixture" { Some(json!("none")) } else { None };
            assert_eq!(body.get("reasoning_effort"), expected.as_ref());
        }
        if body["stream"] == true {
            ([("content-type", "text/event-stream")], Body::from("data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")).into_response()
        } else {
            Json(json!({"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]})).into_response()
        }
    }));
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/"), task)
}

fn request() -> ModelRequest {
    ModelRequest::try_new(ModelRequestData {
        system: "system".into(),
        messages: vec![
            Message::try_new(MessageData::User { text: "hi".into() }).expect("valid message"),
        ],
        tools: vec![],
        max_output_tokens: 32,
    })
    .unwrap()
}

#[tokio::test]
async fn explicit_none_effort_is_distinct_from_missing_or_null_on_both_http_paths() {
    let (endpoint, task) = server().await;
    for effort in [None, Some(Value::Null), Some(json!("none"))] {
        for stream in [false, true] {
            let mut value = json!({"endpoint":endpoint,"model":if effort == Some(json!("none")) { "none-fixture" } else { "unset-fixture" },"stream":stream});
            if let Some(effort) = &effort {
                value["reasoning_effort"] = effort.clone();
            }
            let parsed: ModelConfig = serde_json::from_value(value).unwrap();
            let serialized = serde_json::to_value(&parsed).unwrap();
            assert_eq!(
                serialized.get("reasoning_effort"),
                effort.as_ref().filter(|v| !v.is_null())
            );
            let model =
                ConfiguredModel::try_new(serde_json::from_value(serialized).unwrap()).unwrap();
            assert_eq!(
                model
                    .complete(request(), CancellationToken::new())
                    .await
                    .unwrap()
                    .text,
                "ok"
            );
        }
    }
    task.abort();
}

// Environment mutation happens only at child creation, never in the concurrent
// test process. The child exercises public constructors and real HTTP requests.
#[test]
fn credentials_are_admitted_before_any_request() {
    for key in [
        None,
        Some(""),
        Some(" \t "),
        Some("fixture\r\ninjected"),
        Some("fixture\n"),
        Some("fixture\u{7f}"),
        Some("fixture-token"),
    ] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "credentials_child", "--nocapture"])
            .env(
                "KIRIN_ADMISSION_CHILD",
                if key == Some("fixture-token") {
                    "valid"
                } else {
                    "invalid"
                },
            );
        if let Some(key) = key {
            child.env("KIRIN_ADMISSION_KEY", key);
        } else {
            child.env_remove("KIRIN_ADMISSION_KEY");
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[tokio::test]
async fn credentials_child() {
    let Ok(mode) = std::env::var("KIRIN_ADMISSION_CHILD") else {
        return;
    };
    let valid = mode == "valid";
    for protocol in ["chat_completions", "messages"] {
        let mut value = config();
        value["protocol"] = json!(protocol);
        value["api_key_env"] = json!("KIRIN_ADMISSION_KEY");
        let result = ConfiguredModel::try_new(serde_json::from_value(value).unwrap());
        if valid {
            assert!(result.is_ok());
        } else {
            let error = result.err().expect("invalid credential admitted");
            assert!(matches!(error, Error::Invalid(_)));
            assert!(!error.to_string().contains("fixture"));
        }
    }
    if valid {
        let (endpoint, task) = server().await;
        for stream in [false, true] {
            let model = ConfiguredModel::try_new(serde_json::from_value(json!({"endpoint":endpoint,"model":"auth-fixture","stream":stream,"api_key_env":"KIRIN_ADMISSION_KEY"})).unwrap()).unwrap();
            assert_eq!(
                model
                    .complete(request(), CancellationToken::new())
                    .await
                    .unwrap()
                    .text,
                "ok"
            );
        }
        task.abort();
    }
}
