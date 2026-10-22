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

#[tokio::test]
async fn executable_watches_mcp_addition_and_removal_without_restarting_stdio() {
    use kirin_core::*;
    use kirin_mcp::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use tokio_util::sync::CancellationToken;

    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post(|axum::Json(request): axum::Json<Value>| async move {
            let names = request["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|tool| tool["function"]["name"].as_str())
                .filter(|name| name.starts_with("nested__"))
                .collect::<Vec<_>>();
            let content = if names.is_empty() {
                "none".to_owned()
            } else {
                names.join(",")
            };
            axum::Json(json!({"choices":[{"message":{"content":content}}]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    let nested_config = dir.path().join("nested.json");
    let mut document = json!({
        "host":{"principal":"test","tenant":"local","system":"Help"},
        "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
        "state_dir":dir.path().join("state"),"mcp":[]
    });
    std::fs::write(&config, serde_json::to_vec(&document).unwrap()).unwrap();
    let mut nested_document = document.clone();
    nested_document["state_dir"] = json!(dir.path().join("nested-state"));
    std::fs::write(
        &nested_config,
        serde_json::to_vec(&nested_document).unwrap(),
    )
    .unwrap();
    let hub = McpTools::connect(vec![Connection::Stdio {
        name: "agent".into(),
        command: env!("CARGO_BIN_EXE_kirin").into(),
        args: vec![
            "mcp".into(),
            "--config".into(),
            config.to_str().unwrap().into(),
            "--watch-mcp".into(),
        ],
        env: BTreeMap::new(),
        tools: BTreeMap::from([("kirin_run".into(), ToolPolicy::ReadOnly { poll: true })]),
    }])
    .await
    .unwrap();
    async fn invoke(hub: &McpTools, id: usize) -> String {
        let call = ToolCall::try_call(
            &format!("call{id}"),
            "agent__kirin_run",
            json!({"session":format!("session{id}"),"prompt":"report configured tool names"}),
        )
        .unwrap();
        let result = hub.execute(&call, CancellationToken::new()).await.unwrap();
        let run: RunResult =
            serde_json::from_value(result.structured_content.clone().unwrap()).unwrap();
        assert_eq!(run.termination, Termination::FinalResponse);
        run.output.clone()
    }
    assert_eq!(invoke(&hub, 0).await, "none");
    document["mcp"] = json!([{
        "transport":"stdio","name":"nested","command":env!("CARGO_BIN_EXE_kirin"),
        "args":["mcp","--config",nested_config],
        "tools":{"kirin_run":{"kind":"read_only","poll":true}}
    }]);
    std::fs::write(&config, serde_json::to_vec(&document).unwrap()).unwrap();
    let mut id = 1;
    for expected in ["nested__kirin_run", "none"] {
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            loop {
                let actual = invoke(&hub, id).await;
                id += 1;
                if actual == expected {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        document["mcp"] = json!([]);
        std::fs::write(&config, serde_json::to_vec(&document).unwrap()).unwrap();
    }
    hub.close().await;
    server.abort();
}

#[tokio::test]
async fn executable_discovers_optional_skills_created_after_startup() {
    use kirin_core::*;
    use kirin_mcp::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use tokio_util::sync::CancellationToken;

    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post(|axum::Json(request): axum::Json<Value>| async move {
            let messages = request["messages"].to_string();
            let content = ["skill-body-v1", "skill-body-v2", "skill-body-v3"]
                .into_iter()
                .find(|body| messages.contains(body))
                .unwrap_or("none");
            axum::Json(json!({"choices":[{"message":{"content":content}}]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("pending/skills");
    let config = dir.path().join("config.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&json!({
            "host":{"principal":"test","tenant":"local","system":"Help"},
            "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
            "state_dir":dir.path().join("state"),"optional_skill_roots":[root]
        }))
        .unwrap(),
    )
    .unwrap();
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
    assert!(!root.exists());
    for (id, version) in [None, Some(1), Some(2), None, Some(3)]
        .into_iter()
        .enumerate()
    {
        if let Some(version) = version {
            std::fs::create_dir_all(root.join("research")).unwrap();
            std::fs::write(
                root.join("research/SKILL.md"),
                format!("---\nname: research\ndescription: Research\n---\nskill-body-v{version}"),
            )
            .unwrap();
        } else if root.exists() {
            std::fs::remove_dir_all(dir.path().join("pending")).unwrap();
        }
        let call = ToolCall::try_call(
            &format!("call{id}"),
            "agent__kirin_run",
            json!({
                "session":format!("session{id}"), "prompt":"report the active skill body",
                "skills":if version.is_some() { vec!["research"] } else { vec![] }
            }),
        )
        .unwrap();
        let result = hub.execute(&call, CancellationToken::new()).await.unwrap();
        let run: RunResult =
            serde_json::from_value(result.structured_content.clone().unwrap()).unwrap();
        assert_eq!(run.termination, Termination::FinalResponse);
        assert_eq!(
            run.output,
            version.map_or_else(|| "none".into(), |v| format!("skill-body-v{v}"))
        );
    }
    hub.close().await;
    server.abort();
}
