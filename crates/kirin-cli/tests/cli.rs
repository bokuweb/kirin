use kirin_core::{RunResult, Termination};
use std::process::Command;

#[tokio::test]
async fn executable_reports_skill_refresh_failure_to_stderr_without_corrupting_json() {
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let temp = tempfile::tempdir().unwrap();
    let skills = temp.path().join("skills");
    std::fs::create_dir(&skills).unwrap();
    let file = skills.join("research.md");
    std::fs::write(
        &file,
        "---\nname: research\ndescription: Research\n---\nbody",
    )
    .unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let app = axum::Router::new().route("/chat", axum::routing::post({
        let requests = requests.clone();
        move || {
            let first = requests.fetch_add(1, Ordering::SeqCst) == 0;
            // Corrupt the provider after host construction and initial refresh.
            std::fs::write(&file, "private adapter payload: secret-token").unwrap();
            async move { axum::Json(if first { json!({"choices":[{"message":{
                "content":null,"tool_calls":[{"id":"step","type":"function","function":{
                    "name":"update_task_state","arguments":"{\"goal\":\"test\",\"steps\":[]}"
                }}]
            }}]}) } else { json!({"choices":[{"message":{"content":"done"}}]}) }) }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = temp.path().join("config.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&json!({
            "host":{"principal":"test","tenant":"local","system":"Help"},
            "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
            "state_dir":temp.path().join("state"),"skill_roots":[skills],
            "include_default_skill_roots":false
        }))
        .unwrap(),
    )
    .unwrap();
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["task", "--config"])
            .arg(config)
            .args(["--json", "report skills"])
            .current_dir(temp.path())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    server.abort();
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    assert!(output.status.success());
    let records: Vec<Value> = std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("stdout must remain JSON lines"))
        .collect();
    assert!(
        records
            .last()
            .is_some_and(|record| record["type"] == "final"),
        "{records:?}"
    );
    assert!(!records.iter().any(|record| record["type"] == "error"));
    assert_eq!(records.last().unwrap()["text"], "done");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(
            "kirin: skill provider \"filesystem\" layer=[] registration=1 Failed(Invalid)"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains("secret-token"));
    assert!(!stderr.contains(temp.path().to_str().unwrap()));
}

#[tokio::test]
async fn executable_discovers_ranked_defaults_from_a_nested_worktree_cwd() {
    use serde_json::{Value, json};
    use std::fs;
    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post(|axum::Json(request): axum::Json<Value>| async move {
            let content = request["messages"].to_string();
            let body = (0..6)
                .map(|i| format!("default-body-{i}"))
                .find(|body| content.contains(body))
                .unwrap_or_else(|| "none".into());
            axum::Json(json!({"choices":[{"message":{"content":body}}]}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("project/nested")).unwrap();
    fs::write(root.join("project/.git"), "gitdir: elsewhere").unwrap();
    let paths = [
        "project/.kirin/skills",
        "project/.agents/skills",
        "custom",
        "home/.kirin/skills",
        "home/.agents/skills",
        "bundled",
    ]
    .map(|p| root.join(p));
    for (i, path) in paths.iter().enumerate() {
        fs::create_dir_all(path).unwrap();
        fs::write(
            path.join("research.md"),
            format!("---\nname: research\ndescription: Research\n---\ndefault-body-{i}"),
        )
        .unwrap();
    }
    let config = root.join("config.json");
    fs::write(
        &config,
        serde_json::to_vec(&json!({
            "host":{"principal":"test","tenant":"local","system":"Help"},
            "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
            "state_dir":root.join("state"), "optional_skill_roots":[paths[2]],
            "bundled_skill_root":paths[5]
        }))
        .unwrap(),
    )
    .unwrap();
    for (i, path) in paths.iter().enumerate() {
        let input = root.join("input.json");
        fs::write(&input, serde_json::to_vec(&json!({"session":format!("rank-{i}"),"prompt":"Report active instructions","skills":["research"]})).unwrap()).unwrap();
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        command
            .args(["run", "--config"])
            .arg(&config)
            .arg("--input")
            .arg(&input)
            .current_dir(root.join("project/nested"))
            .env("KIRIN_HOME", root.join("home/.kirin"))
            .env("KIRIN_AGENTS_HOME", root.join("home/.agents"))
            .env_remove("KIRIN_BUNDLED_SKILL_DIR");
        if i % 2 == 0 {
            command.arg("--watch-skills");
        }
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            command.kill_on_drop(true).output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            output.status.success(),
            "rank {i}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: RunResult = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result.output, format!("default-body-{i}"));
        fs::remove_dir_all(path).unwrap();
    }
    let override_home = root.join("override");
    fs::create_dir_all(override_home.join("skills")).unwrap();
    fs::write(
        override_home.join("skills/research.md"),
        "---\nname: research\ndescription: Research\n---\ndefault-body-3",
    )
    .unwrap();
    let bad_home = root.join("bad");
    fs::create_dir_all(bad_home.join("skills")).unwrap();
    fs::write(bad_home.join("skills/broken.md"), "invalid").unwrap();
    let env_bundle = root.join("env-bundle");
    fs::create_dir_all(&env_bundle).unwrap();
    fs::write(
        env_bundle.join("research.md"),
        "---\nname: research\ndescription: Research\n---\ndefault-body-5",
    )
    .unwrap();
    // Config overrides environment; explicit bundles suppress environment
    // bundles even when absent. Isolation must also ignore a malformed HOME.
    for (i, (enabled, kirin_home, explicit_bundle, expected)) in [
        (
            true,
            override_home.clone(),
            Some(paths[5].clone()),
            "default-body-3",
        ),
        (false, root.join("absent"), None, "none"),
        (true, root.join("absent"), None, "default-body-5"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut document = json!({
            "host":{"principal":"test","tenant":"local","system":"Help"},
            "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
            "state_dir":root.join("state"), "include_default_skill_roots":enabled,
            "kirin_home":kirin_home, "agents_home":root.join("absent-agents")
        });
        if let Some(bundle) = explicit_bundle {
            document["bundled_skill_root"] = json!(bundle);
        }
        fs::write(&config, serde_json::to_vec(&document).unwrap()).unwrap();
        let input = root.join("input.json");
        fs::write(&input, serde_json::to_vec(&json!({"session":format!("environment-{i}"),"prompt":"Report active instructions","skills":if enabled {vec!["research"]} else {vec![]}})).unwrap()).unwrap();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
                .args(["run", "--config"])
                .arg(&config)
                .arg("--input")
                .arg(input)
                .current_dir(root.join("project/nested"))
                .env("HOME", "../invalid-home")
                .env("KIRIN_HOME", &bad_home)
                .env("KIRIN_AGENTS_HOME", &bad_home)
                .env("KIRIN_BUNDLED_SKILL_DIR", &env_bundle)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            output.status.success(),
            "case {i}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: RunResult = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result.output, expected);
    }
    server.abort();
}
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
    std::fs::write(&config,serde_json::to_vec(&json!({"host":{"principal":"test","tenant":"local","system":"Help"},"model":{"endpoint":format!("http://{address}/chat"),"model":"test"},"state_dir":dir.path().join("state"),"include_default_skill_roots":false})).unwrap()).unwrap();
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
        "state_dir":dir.path().join("state"),"mcp":[],"include_default_skill_roots":false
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
        // Nested process startup and durable invocations share filesystem/CPU
        // with other workspace tests. Keep convergence bounded under that load.
        let mut observed = None;
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                observed = Some(invoke(&hub, id).await);
                id += 1;
                if observed.as_deref() == Some(expected) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("MCP catalog did not become {expected:?}; last output: {observed:?}")
        });
        document["mcp"] = json!([]);
        std::fs::write(&config, serde_json::to_vec(&document).unwrap()).unwrap();
    }
    hub.close().await;
    server.abort();
}

#[tokio::test]
async fn executable_discovers_optional_skills_created_after_startup() {
    optional_skills_after_startup(false, false).await;
}

#[tokio::test]
async fn executable_watches_skills_without_delaying_invocation_validation() {
    optional_skills_after_startup(true, false).await;
}

#[tokio::test]
async fn executable_discovers_flat_skills_created_after_startup() {
    optional_skills_after_startup(false, true).await;
}

#[tokio::test]
async fn executable_watches_flat_skills_without_delaying_invocation_validation() {
    optional_skills_after_startup(true, true).await;
}

async fn optional_skills_after_startup(watch_skills: bool, flat: bool) {
    use kirin_core::*;
    use kirin_mcp::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use tokio_util::sync::CancellationToken;

    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post(|axum::Json(request): axum::Json<Value>| async move {
            let messages = request["messages"][0]["content"].to_string();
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
    let file = root.join(if flat {
        "arbitrary.md"
    } else {
        "research/SKILL.md"
    });
    let config = dir.path().join("config.json");
    std::fs::write(
        &config,
        serde_json::to_vec(&json!({
            "host":{"principal":"test","tenant":"local","system":"Help"},
            "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
            "state_dir":dir.path().join("state"),"optional_skill_roots":[root],"include_default_skill_roots":false
        }))
        .unwrap(),
    )
    .unwrap();
    let mut args = vec![
        "mcp".into(),
        "--config".into(),
        config.to_str().unwrap().into(),
    ];
    if watch_skills {
        args.push("--watch-skills".into());
    }
    let hub = McpTools::connect(vec![Connection::Stdio {
        name: "agent".into(),
        command: env!("CARGO_BIN_EXE_kirin").into(),
        args,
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
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(
                &file,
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
    // Discovery failure permits an unselected run, while explicit and retained
    // selections still fail without loading stale instructions. No sleeps.
    std::fs::write(&file, "invalid frontmatter").unwrap();
    let unselected = ToolCall::try_call(
        "unselected",
        "agent__kirin_run",
        json!({"session":"unselected","prompt":"report the active skill body"}),
    )
    .unwrap();
    let result = hub
        .execute(&unselected, CancellationToken::new())
        .await
        .unwrap();
    let run: RunResult =
        serde_json::from_value(result.structured_content.clone().unwrap()).unwrap();
    assert_eq!(run.termination, Termination::FinalResponse);
    assert_eq!(run.output, "none");
    for (id, session, selected) in [
        ("invalid", "invalid", vec!["research"]),
        ("invalid-retained", "session4", vec![]),
    ] {
        let invalid = ToolCall::try_call(
            id,
            "agent__kirin_run",
            json!({"session":session,"prompt":"report the active skill body","skills":selected}),
        )
        .unwrap();
        assert!(
            hub.execute(&invalid, CancellationToken::new())
                .await
                .is_err()
        );
    }
    std::fs::write(
        &file,
        "---\nname: research\ndescription: Research\n---\nskill-body-v2",
    )
    .unwrap();
    let resume = ToolCall::try_call(
        "stale",
        "agent__kirin_run",
        json!({"session":"session4","prompt":"report the active skill body"}),
    )
    .unwrap();
    assert!(
        hub.execute(&resume, CancellationToken::new())
            .await
            .is_err()
    );
    let reactivate = ToolCall::try_call(
        "reactivate",
        "agent__kirin_run",
        json!({"session":"session4","prompt":"report the active skill body","skills":["research"]}),
    )
    .unwrap();
    let result = hub
        .execute(&reactivate, CancellationToken::new())
        .await
        .unwrap();
    let run: RunResult =
        serde_json::from_value(result.structured_content.clone().unwrap()).unwrap();
    assert_eq!(run.termination, Termination::FinalResponse);
    assert!(!result.is_error);
    assert_eq!(run.output, "skill-body-v2");
    let deactivate = ToolCall::try_call(
        "deactivate",
        "agent__kirin_run",
        json!({"session":"session4","prompt":"report the active skill body","deactivate_skills":["research"]}),
    )
    .unwrap();
    let result = hub
        .execute(&deactivate, CancellationToken::new())
        .await
        .unwrap();
    let run: RunResult =
        serde_json::from_value(result.structured_content.clone().unwrap()).unwrap();
    assert_eq!(run.termination, Termination::FinalResponse);
    assert_eq!(run.output, "none");
    hub.close().await;
    server.abort();
}
