use kirin_core::{RunResult, Termination};
use serde_json::{Value, json};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::Notify,
};

async fn recv(reader: &mut BufReader<tokio::process::ChildStdout>) -> Value {
    let mut line = String::new();
    assert!(
        tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
            .await
            .expect("stdio deadline")
            .unwrap()
            > 0
    );
    serde_json::from_str(&line).expect("stdout must contain only MCP JSON")
}
async fn send(writer: &mut tokio::process::ChildStdin, value: Value) {
    writer
        .write_all(format!("{value}\n").as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn executable_mcp_delivers_requested_progress_before_final_structured_result() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post({
            let entered = entered.clone();
            let release = release.clone();
            move || {
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    entered.notify_one();
                    release.notified().await;
                    axum::Json(json!({"choices":[{"message":{"content":"stdio progress works"}}]}))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config.json");
    std::fs::write(&config,serde_json::to_vec(&json!({"host":{"principal":"test","tenant":"local","system":"Help"},"model":{"endpoint":format!("http://{address}/chat"),"model":"test"},"state_dir":temp.path().join("state"),"include_default_skill_roots":false})).unwrap()).unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
        .args(["mcp", "--config"])
        .arg(config)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    send(&mut writer,json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"stdio-test","version":"1"}}})).await;
    assert!(recv(&mut reader).await.get("result").is_some());
    send(
        &mut writer,
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await;
    send(&mut writer,json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"kirin_run","arguments":{"session":"live","prompt":"hello"},"_meta":{"progressToken":"stdio-token"}}})).await;
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    let value = recv(&mut reader).await;
    assert_eq!(value["method"], "notifications/progress");
    assert_eq!(value["params"]["progressToken"], "stdio-token");
    let mut last = value["params"]["progress"].as_f64().unwrap();
    assert!(last > 0.);
    release.notify_one();
    loop {
        let value = recv(&mut reader).await;
        if value.get("id").is_some() {
            assert_eq!(value["id"], 1);
            let result: RunResult =
                serde_json::from_value(value["result"]["structuredContent"].clone()).unwrap();
            assert_eq!(result.termination, Termination::FinalResponse);
            assert_eq!(result.output, "stdio progress works");
            break;
        }
        assert_eq!(value["params"]["progressToken"], "stdio-token");
        let n = value["params"]["progress"].as_f64().unwrap();
        assert!(n > last);
        last = n;
    }
    send(&mut writer, json!({"jsonrpc":"2.0","id":2,"method":"ping"})).await;
    assert_eq!(recv(&mut reader).await["id"], 2);
    drop(writer);
    drop(reader);
    tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .unwrap()
        .unwrap();
    server.abort();
}
