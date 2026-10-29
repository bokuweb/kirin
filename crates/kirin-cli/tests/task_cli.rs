use kirin_core::{CheckpointStore, MessageData, Scope, ScopeData};
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Output, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

struct Fixture {
    _temp: tempfile::TempDir,
    cwd: PathBuf,
    other: PathBuf,
    config: PathBuf,
    state: PathBuf,
    requests: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn new() -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let app = axum::Router::new().route(
            "/chat",
            axum::routing::post({
                let requests = requests.clone();
                move |axum::Json(request): axum::Json<Value>| {
                    requests.lock().unwrap().push(request);
                    async { axum::Json(json!({"choices":[{"message":{"content":"answer"}}]})) }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let cwd = root.join("project");
        let other = root.join("other");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::create_dir(&other).unwrap();
        let config = root.join("config.json");
        let state = root.join("state");
        std::fs::write(
            &config,
            serde_json::to_vec(&json!({
                "host":{"principal":"p","tenant":"t","system":"Help"},
                "model":{"endpoint":format!("http://{address}/chat"),"model":"test"},
                "state_dir":state,"include_default_skill_roots":false
            }))
            .unwrap(),
        )
        .unwrap();
        Self {
            _temp: temp,
            cwd,
            other,
            config,
            state,
            requests,
            server,
        }
    }
    fn command(&self, cwd: &Path) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        cmd.args(["task", "--config"])
            .arg(&self.config)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd
    }
    async fn run(&self, args: &[&str], stdin: Option<&[u8]>, cwd: &Path) -> Output {
        let mut child = self.command(cwd).args(args).spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        if let Some(bytes) = stdin {
            input.write_all(bytes).await.unwrap();
            drop(input);
            return tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
                .await
                .unwrap()
                .unwrap();
        }
        // With a positional task keep the pipe open: success must not depend on EOF.
        tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
            .await
            .unwrap()
            .unwrap()
    }
    async fn checkpoint(&self, session: &str) -> kirin_core::Checkpoint {
        let key = Scope::try_new(ScopeData {
            principal: "p".into(),
            tenant: "t".into(),
            session: session.into(),
        })
        .unwrap()
        .key()
        .unwrap();
        FileStore::try_new(&self.state)
            .unwrap()
            .load(&key)
            .await
            .unwrap()
            .unwrap()
    }
}
fn records(output: &Output) -> Vec<Value> {
    std::str::from_utf8(&output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
fn rejected(output: &Output, code: &str) {
    assert!(!output.status.success());
    assert_eq!(records(output), vec![json!({"type":"error","code":code})]);
}

#[tokio::test]
async fn executable_adopts_only_a_matching_saved_session_across_processes() {
    let f = Fixture::new().await;
    let first = f.run(&["--json", "literal\n日本語"], None, &f.cwd).await;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let lines = records(&first);
    let session = lines[0]["sessionId"].as_str().unwrap();
    assert_eq!(lines[0]["cwd"], f.cwd.to_str().unwrap());
    let original = f.checkpoint(session).await;
    assert!(
        matches!(original.messages[0].as_ref(), MessageData::User { text } if text == "literal\n日本語")
    );
    let second = f
        .run(&["--json", "--session-id", session, "second"], None, &f.cwd)
        .await;
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        records(&second)
            .iter()
            .filter(|r| r["type"] == "text")
            .count(),
        1
    );
    let before = f.checkpoint(session).await;
    assert_eq!(before.turn, 2);
    assert_eq!(before.messages.len(), 4);
    let requests = f.requests.lock().unwrap().clone();
    assert!(
        requests[1]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "user" && m["content"] == "literal\n日本語")
    );
    for (id, cwd) in [
        (session, &f.other),
        ("unknown", &f.cwd),
        (&format!(" {session} "), &f.cwd),
    ] {
        rejected(
            &f.run(&["--json", "--session-id", id, "rejected"], None, cwd)
                .await,
            "runtime_error",
        );
        assert_eq!(f.checkpoint(session).await, before);
    }
    let mut config: Value = serde_json::from_slice(&std::fs::read(&f.config).unwrap()).unwrap();
    config["host"]["system"] = json!("Changed instructions");
    std::fs::write(&f.config, serde_json::to_vec(&config).unwrap()).unwrap();
    rejected(
        &f.run(
            &["--json", "--session-id", session, "rejected"],
            None,
            &f.cwd,
        )
        .await,
        "runtime_error",
    );
    assert_eq!(f.checkpoint(session).await, before);
    assert_eq!(f.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn executable_accepts_verbatim_stdin_and_reports_input_errors_once() {
    let f = Fixture::new().await;
    for args in [vec!["--json"], vec!["--json", "-"]] {
        let output = f.run(&args, Some(b"  stdin\n\n"), &f.cwd).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let lines = records(&output);
        let cp = f.checkpoint(lines[0]["sessionId"].as_str().unwrap()).await;
        assert!(
            matches!(cp.messages[0].as_ref(), MessageData::User { text } if text == "  stdin\n\n")
        );
    }
    for bytes in [b"".as_slice(), b" \n", b"\xff", &vec![b'x'; 1_000_001]] {
        rejected(
            &f.run(&["--json", "-"], Some(bytes), &f.cwd).await,
            "invalid_request",
        );
    }
    for args in [
        vec!["--json", "--unsupported"],
        vec!["--json", "one", "two"],
        vec!["--json", "--session-id", "", "task"],
    ] {
        rejected(&f.run(&args, None, &f.cwd).await, "invalid_request");
    }
    let plain = f.run(&["plain"], None, &f.cwd).await;
    assert!(plain.status.success());
    assert_eq!(plain.stdout, b"answer\n");
    assert_eq!(f.requests.lock().unwrap().len(), 3);
}
