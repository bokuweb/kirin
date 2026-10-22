use kirin_core::{Checkpoint, CheckpointStore, Message, RunResult, Scope, ScopeData, Termination};
use kirin_store::FileStore;
use serde_json::{Value, json};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::Notify,
};

async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(15), future)
        .await
        .expect("CLI deadline")
}

struct Fixture {
    _temp: tempfile::TempDir,
    config: std::path::PathBuf,
    state: std::path::PathBuf,
    entered: Arc<Notify>,
    release: Arc<Notify>,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Fixture {
    async fn new() -> Self {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let app=axum::Router::new().route("/chat",axum::routing::post({
            let entered=entered.clone(); let release=release.clone();
            move || {
                let entered=entered.clone(); let release=release.clone();
                async move {
                    let frames=futures::stream::once(async move {
                        entered.notify_one();
                        Ok::<_,std::convert::Infallible>("data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"先行\\n表示\"}}]}\n\n")
                    }).chain(futures::stream::once(async move {
                        release.notified().await;
                        Ok::<_,std::convert::Infallible>("data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"完了\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
                    }));
                    axum::response::Response::builder().header("content-type","text/event-stream")
                        .body(axum::body::Body::from_stream(frames)).unwrap()
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.json");
        let state = temp.path().join("state");
        std::fs::write(&config,serde_json::to_vec(&json!({"host":{"principal":"test","tenant":"local","system":"Help"},"model":{"endpoint":format!("http://{address}/chat"),"model":"test","stream":true},"state_dir":state,"include_default_skill_roots":false})).unwrap()).unwrap();
        Self {
            _temp: temp,
            config,
            state,
            entered,
            release,
            server,
        }
    }
    fn spawn(&self, stream: bool) -> tokio::process::Child {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        command.args(["run", "--config"]).arg(&self.config);
        if stream {
            command.arg("--stream");
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }
    async fn checkpoint(&self) -> Option<Checkpoint> {
        let store = FileStore::try_new(self.state.clone()).unwrap();
        let key = Scope::try_new(ScopeData {
            principal: "test".into(),
            tenant: "local".into(),
            session: "live".into(),
        })
        .unwrap()
        .key()
        .unwrap();
        store.load(&key).await.unwrap()
    }
}
use futures::StreamExt;
async fn input(child: &mut tokio::process::Child, value: Value) {
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(serde_json::to_string(&value).unwrap().as_bytes())
        .await
        .unwrap();
}

#[tokio::test]
async fn executable_stream_delivers_live_json_lines_then_one_validated_result() {
    let fixture = Fixture::new().await;
    let mut child = fixture.spawn(true);
    input(&mut child, json!({"session":"live","prompt":"hello"})).await;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    deadline(fixture.entered.notified()).await;
    let mut kinds = vec![];
    loop {
        let value: Value =
            serde_json::from_str(&deadline(lines.next_line()).await.unwrap().unwrap()).unwrap();
        assert_eq!(value["type"], "event");
        kinds.push(value["event"]["kind"].as_str().unwrap().to_owned());
        if value["event"]["model_delta"]["type"] == "text" {
            assert_eq!(value["event"]["model_delta"]["text"], "先行\n表示");
            break;
        }
    }
    assert!(kinds.iter().any(|k| k == "model_attempt_started"));
    fixture.release.notify_one();
    let mut results = vec![];
    while let Some(line) = deadline(lines.next_line()).await.unwrap() {
        let value: Value = serde_json::from_str(&line).unwrap();
        assert!(results.is_empty(), "no output after terminal record");
        match value["type"].as_str().unwrap() {
            "event" => {
                let _: kirin_core::Event = serde_json::from_value(value["event"].clone()).unwrap();
            }
            "result" => {
                results.push(serde_json::from_value::<RunResult>(value["result"].clone()).unwrap())
            }
            other => panic!("unexpected record {other}"),
        }
    }
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].output, "先行\n表示完了");
    assert_eq!(results[0].termination, Termination::FinalResponse);
    let output = deadline(child.wait_with_output()).await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cp = fixture.checkpoint().await.unwrap();
    assert!(
        matches!(cp.messages.last().unwrap(),Message::Assistant{text,..} if text=="先行\n表示完了")
    );
}

#[tokio::test]
async fn executable_default_output_stays_a_single_pretty_result() {
    let fixture = Fixture::new().await;
    let mut child = fixture.spawn(false);
    input(&mut child, json!({"session":"live","prompt":"hello"})).await;
    deadline(fixture.entered.notified()).await;
    fixture.release.notify_one();
    let output = deadline(child.wait_with_output()).await.unwrap();
    assert!(output.status.success());
    let result: RunResult = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result.output, "先行\n表示完了");
}

#[tokio::test]
async fn executable_stream_rejection_writes_no_records_and_no_checkpoint() {
    let fixture = Fixture::new().await;
    let mut child = fixture.spawn(true);
    input(&mut child, json!({"session":"","prompt":"hello"})).await;
    let output = deadline(child.wait_with_output()).await.unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid"));
    assert!(fixture.checkpoint().await.is_none());
}

#[tokio::test]
async fn executable_broken_pipe_waits_for_the_run_to_commit_before_exiting() {
    let fixture = Fixture::new().await;
    let mut child = fixture.spawn(true);
    input(&mut child, json!({"session":"live","prompt":"hello"})).await;
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    deadline(fixture.entered.notified()).await;
    let mut line = String::new();
    deadline(reader.read_line(&mut line)).await.unwrap();
    drop(reader);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), child.wait())
            .await
            .is_err()
    );
    fixture.release.notify_one();
    let output = deadline(child.wait_with_output()).await.unwrap();
    assert!(!output.status.success());
    let cp = fixture.checkpoint().await.unwrap();
    assert!(
        matches!(cp.messages.last().unwrap(),Message::Assistant{text,..} if text=="先行\n表示完了")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn executable_ctrl_c_settles_with_a_persisted_cancelled_result() {
    let fixture = Fixture::new().await;
    let mut child = fixture.spawn(true);
    input(&mut child, json!({"session":"live","prompt":"hello"})).await;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    deadline(fixture.entered.notified()).await;
    loop {
        let value: Value =
            serde_json::from_str(&deadline(lines.next_line()).await.unwrap().unwrap()).unwrap();
        if value["event"]["model_delta"]["type"] == "text" {
            break;
        }
        assert_eq!(value["type"], "event");
    }
    assert!(
        tokio::process::Command::new("/bin/kill")
            .args(["-INT", &child.id().unwrap().to_string()])
            .status()
            .await
            .unwrap()
            .success()
    );
    let mut terminal = None;
    while let Some(line) = deadline(lines.next_line()).await.unwrap() {
        assert!(terminal.is_none());
        let value: Value = serde_json::from_str(&line).unwrap();
        if value["type"] == "result" {
            terminal = Some(serde_json::from_value::<RunResult>(value["result"].clone()).unwrap());
        } else {
            assert_eq!(value["type"], "event");
        }
    }
    assert_eq!(terminal.unwrap().termination, Termination::Cancelled);
    let output = deadline(child.wait_with_output()).await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cp = fixture.checkpoint().await.unwrap();
    let serialized = serde_json::to_string(&cp).unwrap();
    assert!(
        !serialized.contains("先行"),
        "tentative preview must not be saved"
    );
    assert!(
        matches!(cp.messages.last().unwrap(),Message::Assistant{text,..} if text.contains("Execution cancelled"))
    );
}
