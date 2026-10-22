use kirin_core::{RunResult, Termination};
use std::process::Command;
#[test]
fn offline_demo_runs_the_real_persistent_approval_and_verification_loop() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kirin"))
        .args(["demo", "--state-dir", dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: RunResult = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.output, "Verified value: 42");
    assert!(result.task.as_ref().unwrap().complete());
    assert_eq!(result.extensions["ui"]["value"], 42);
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_some());
}
#[tokio::test]
async fn executable_is_an_mcp_stdio_server_with_host_bound_invocations() {
    use kirin_core::*;
    use kirin_mcp::*;
    use serde_json::json;
    use std::collections::BTreeMap;
    use tokio_util::sync::CancellationToken;
    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post(|| async {
            axum::Json(json!({"choices":[{"message":{"content":"stdio works"}}]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    std::fs::write(&config,serde_json::to_vec(&json!({"host":{"principal":"test","tenant":"local","system":"Help"},"model":{"endpoint":format!("http://{address}/chat"),"model":"test"},"state_dir":dir.path().join("state")})).unwrap()).unwrap();
    let hub = McpTools::connect(vec![Connection::Stdio {
        name: "agent".into(),
        command: env!("CARGO_BIN_EXE_kirin").into(),
        args: vec![
            "mcp".into(),
            "--config".into(),
            config.to_str().unwrap().into(),
        ],
        env: BTreeMap::new(),
        tools: BTreeMap::from([("kirin_run".into(), ToolPolicy::ReadOnly { poll: false })]),
    }])
    .await
    .unwrap();
    let result = hub
        .execute(
            &ToolCall::try_call(
                "run",
                "agent__kirin_run",
                json!({"session":"stdio","prompt":"hello"}),
            )
            .unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let run: RunResult =
        serde_json::from_value(result.structured_content.clone().unwrap()).unwrap();
    assert_eq!(run.output, "stdio works");
    hub.close().await;
    server.abort();
}
