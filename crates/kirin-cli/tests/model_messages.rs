use axum::{Json, Router, http::HeaderMap, response::IntoResponse, routing::post};
use kirin_core::{CheckpointStore, RunResult, Scope, ScopeData, Termination};
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

#[tokio::test]
async fn executable_selects_messages_auth_and_persists_native_replay() {
    for (auth, streaming) in [("api_key", false), ("bearer", true)] {
        let seen = Arc::new(Mutex::new(vec![]));
        let captured = seen.clone();
        let app = Router::new().route("/messages", post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let captured = captured.clone();
            async move {
                assert_eq!(headers["anthropic-version"], "2023-06-01");
                assert_eq!(headers[if auth == "api_key" { "x-api-key" } else { "authorization" }],
                    if auth == "api_key" { "fixture-key" } else { "Bearer fixture-key" });
                assert!(headers.get(if auth == "api_key" { "authorization" } else { "x-api-key" }).is_none());
                assert_eq!(body["stream"], streaming);
                assert_eq!(body["model"], "test");
                captured.lock().unwrap().push(body);
                let content = json!([
                    {"type":"thinking","thinking":"private thought","signature":"opaque-sig"},
                    {"type":"text","text":"回答🌸"}
                ]);
                let message = json!({"type":"message","role":"assistant","content":content,"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":8}});
                if !streaming { return Json(message).into_response(); }
                let event = |value: Value| format!("event: {}\ndata: {value}\n\n", value["type"].as_str().unwrap());
                let mut wire = event(json!({"type":"message_start","message":{"type":"message","role":"assistant","content":[],"stop_reason":null,"usage":{"input_tokens":5,"output_tokens":0}}}));
                for (index, block) in content.as_array().unwrap().iter().enumerate() {
                    wire.push_str(&event(json!({"type":"content_block_start","index":index,"content_block":block})));
                    wire.push_str(&event(json!({"type":"content_block_stop","index":index})));
                }
                wire.push_str(&event(json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":8}})));
                wire.push_str(&event(json!({"type":"message_stop"})));
                ([("content-type", "text/event-stream")], wire).into_response()
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/messages", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.json");
        let state = temp.path().join("state");
        std::fs::write(&config, serde_json::to_vec(&json!({
            "host":{"principal":"test","tenant":"local","system":"Help"},
            "model":{"protocol":"messages","endpoint":endpoint,"model":"test","auth":auth,"api_key_env":"KIRIN_MESSAGES_CHILD_TEST_KEY","stream":streaming},
            "state_dir":state,"include_default_skill_roots":false
        })).unwrap()).unwrap();
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["run", "--config"])
            .arg(config)
            .arg("--stream")
            .env("KIRIN_MESSAGES_CHILD_TEST_KEY", "fixture-key")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(br#"{"session":"messages","prompt":"hello"}"#)
            .await
            .unwrap();
        drop(stdin);
        let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let records: Vec<Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let result: RunResult =
            serde_json::from_value(records.last().unwrap()["result"].clone()).unwrap();
        assert_eq!(result.output, "回答🌸");
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(seen.lock().unwrap().len(), 1);
        let key = Scope::try_new(ScopeData {
            principal: "test".into(),
            tenant: "local".into(),
            session: "messages".into(),
        })
        .unwrap()
        .key()
        .unwrap();
        let store = FileStore::try_new(state).unwrap();
        let checkpoint = serde_json::to_value(store.load(&key).await.unwrap().unwrap()).unwrap();
        assert_eq!(
            checkpoint["messages"][1]["replay"]["blocks"][0]["signature"],
            "opaque-sig"
        );
        assert!(
            !serde_json::to_string(&checkpoint)
                .unwrap()
                .contains("fixture-key")
        );
        server.abort();
    }
}
