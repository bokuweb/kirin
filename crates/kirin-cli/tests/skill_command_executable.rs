use kirin_core::*;
use kirin_mcp::{Connection, McpTools};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn executable_and_mcp_share_literal_skill_commands_and_policy_checks() {
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        executable_scenario(false, false, false),
    )
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn executable_and_mcp_share_opt_in_inline_shell() {
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        executable_scenario(true, false, false),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn executable_and_mcp_resolve_unicode_display_aliases() {
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        executable_scenario(false, true, false),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn executable_and_mcp_forward_opt_in_user_gestures() {
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        executable_scenario(false, false, true),
    )
    .await
    .unwrap();
}

async fn executable_scenario(shell: bool, unicode: bool, gestures: bool) {
    let systems = Arc::new(Mutex::new(Vec::<String>::new()));
    let received = systems.clone();
    let app = axum::Router::new().route(
        "/chat",
        axum::routing::post(move |axum::Json(request): axum::Json<Value>| {
            let received = received.clone();
            async move {
                received.lock().unwrap().push(
                    request["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                );
                assert!(
                    request["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .contains("research_BODY")
                );
                let prompt = request["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|message| message["role"] == "user")
                    .unwrap()["content"]
                    .clone();
                axum::Json(json!({"choices":[{"message":{"content":prompt}}]}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("skills");
    let sentinel = dir.path().join("shell-must-not-run");
    fs::create_dir_all(&root).unwrap();
    for (name, user) in [("research", true), ("review", true), ("private", false)] {
        let display = if name == "research" {
            "調査 手順"
        } else if name == "review" {
            "Café Notes"
        } else {
            "Private"
        };
        fs::write(root.join(format!("{name}.md")), format!("---\nname: {name}\ndisplay-name: {display}\ndescription: Research\ndisable-model-invocation: true\nuser-invocable: {user}\n---\n{name}_BODY\nDIR=${{HERMES_SKILL_DIR}}\nSESSION=${{HERMES_SESSION_ID}}\n!`printf x >> '{}'; printf INLINE_READY`", sentinel.display())).unwrap();
    }
    let config = dir.path().join("config.json");
    fs::write(&config, serde_json::to_vec(&json!({
        "host":{"principal":"test","tenant":"local","system":"Help"},
        "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
        "skill_inline_shell":shell.then(|| json!({"trusted_roots":[root]})),
        "state_dir":dir.path().join("state"),"skill_roots":[root],"include_default_skill_roots":false
    })).unwrap()).unwrap();
    let ascii_text = "/RESEARCH /Review 日本語 \"two words\" $(touch nope)\n/other";
    let text = if gestures {
        "Please /research /private /missing then /review 日本語 $(touch nope)"
    } else if unicode {
        "/調査_手順 /CAFÉ_notes 日本語 \"two words\" $(touch nope)\n/other"
    } else {
        ascii_text
    };
    let invocation = dir.path().join("input.json");
    fs::write(
        &invocation,
        serde_json::to_vec(&json!({
            "session":"cli", "prompt":text, "invoke_skill_gestures":true
        }))
        .unwrap(),
    )
    .unwrap();
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
    command.args(["run", "--config"]).arg(&config);
    if gestures {
        command.arg("--input").arg(&invocation);
    } else {
        command.args(["--session", "cli", "--skill-command", text]);
    }
    let output = command.kill_on_drop(true).output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: RunResult = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result.output, text);
    for args in [
        vec!["--skill-command", text],
        vec!["--session", "cli"],
        vec!["--session", "cli", "--skill-command", text, "--input", "-"],
    ] {
        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["run", "--config"])
            .arg(&config)
            .args(args)
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
    }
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
    let catalog = hub.catalog().await.unwrap();
    assert_eq!(
        catalog[0].input_schema["properties"]["skill_command"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        catalog[0].input_schema["properties"]["invoke_skill_gestures"]["type"],
        "boolean"
    );
    let result = hub
        .execute(
            &ToolCall::try_call(
                "run",
                "agent__kirin_run",
                if gestures {
                    json!({"session":"mcp","prompt":text,"invoke_skill_gestures":true})
                } else {
                    json!({"session":"mcp","skill_command":text})
                },
            )
            .unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let run: RunResult =
        serde_json::from_value(result.structured_content.clone().unwrap()).unwrap();
    assert_eq!(run.output, text);
    for (id, fields) in [
        (
            "denied",
            json!({"session":"mcp","skill_command":"/private"}),
        ),
        (
            "conflict",
            json!({"session":"mcp","skill_command":text,"prompt":"ambiguous"}),
        ),
        (
            "gesture-without-prompt",
            json!({"session":"mcp","invoke_skill_gestures":true}),
        ),
    ] {
        let result = hub
            .execute(
                &ToolCall::try_call(id, "agent__kirin_run", fields).unwrap(),
                CancellationToken::new(),
            )
            .await;
        assert!(result.is_err() || result.unwrap().is_error);
    }
    hub.close().await;
    server.abort();
    let systems = systems.lock().unwrap();
    assert_eq!(systems.len(), 2);
    assert!(systems[0].contains("SESSION=cli"));
    assert!(systems[1].contains("SESSION=mcp"));
    for system in systems.iter() {
        assert!(system.contains("review_BODY"));
        assert!(!system.contains("private_BODY"));
        assert!(system.contains(&format!(
            "DIR={}",
            fs::canonicalize(&root).unwrap().display()
        )));
        if shell {
            assert!(system.contains("INLINE_READY"));
            assert!(!system.contains("!`printf"));
        } else {
            assert!(system.contains(&format!(
                "!`printf x >> '{}'; printf INLINE_READY`",
                sentinel.display()
            )));
        }
    }
    if shell {
        assert_eq!(fs::read(&sentinel).unwrap(), b"xxxx");
    } else {
        assert!(!sentinel.exists());
    }
}
