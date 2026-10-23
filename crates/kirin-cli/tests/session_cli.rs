use kirin_core::*;
use kirin_store::FileStore;
use std::{path::Path, process::Output};

fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "local".into(),
        tenant: "workspace".into(),
        session: "session-one".into(),
    })
    .unwrap()
}

#[tokio::test]
async fn lists_committed_sessions_offline_and_never_prints_partial_results() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let identity = scope();
    let key = identity.key().unwrap();
    store
        .save(
            &key,
            0,
            &Checkpoint::try_new(CheckpointData {
                session_scope: Some(identity),
                turn: 2,
                ..Default::default()
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let _owner = store.acquire(&key).await.unwrap();
    let run_list = |extra: Vec<&str>| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        command
            .args(["session", "list", "--state-dir"])
            .arg(dir.path())
            .args(["--principal", "local", "--tenant", "workspace"])
            .args(extra)
            .env("OPENAI_API_KEY", "")
            .env("KIRIN_HOME", dir.path().join("no-host"));
        command.output()
    };
    let output = run_list(vec![]).await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let page: SessionPage = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(page.sessions.len(), 1);
    assert_eq!(page.sessions[0].scope.session, "session-one");
    let output = run_list(vec!["--session-id", "absent"]).await.unwrap();
    assert!(output.status.success());
    assert!(
        serde_json::from_slice::<SessionPage>(&output.stdout)
            .unwrap()
            .sessions
            .is_empty()
    );
    for (args, count) in [
        (vec!["--cwd", "/absent"], 0),
        (vec!["--unbound"], 1),
        (vec!["--cwd", "/absent", "--unbound"], 1),
        (
            vec!["--session-id", "absent", "--session-id", "session-one"],
            1,
        ),
    ] {
        let output = run_list(args).await.unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<SessionPage>(&output.stdout)
                .unwrap()
                .sessions
                .len(),
            count
        );
    }
    for extra in [
        vec!["--limit", "0"],
        vec!["--min-turn", "3", "--max-turn", "2"],
        vec!["--max-snapshot-bytes", "1"],
    ] {
        let output = run_list(extra).await.unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    std::fs::write(store.revision_path(&key, 1), "PRIVATE corrupt payload").unwrap();
    let output = run_list(vec![]).await.unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE"));
    assert!(!dir.path().join("no-host").exists());
}
async fn run(root: &Path, extra: &[&str]) -> Output {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["session", "show", "--state-dir"])
            .arg(root)
            .args([
                "--principal",
                "local",
                "--tenant",
                "workspace",
                "--session-id",
                "session-one",
            ])
            .args(extra)
            // These are deliberately unusable; a query has no model or skill host.
            .env("OPENAI_API_KEY", "")
            .env("KIRIN_HOME", root.join("missing-host"))
            .output(),
    )
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn shows_current_and_historical_checkpoints_without_a_runtime_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = scope();
    let key = scope.key().unwrap();
    for (index, text) in ["first", "second"].into_iter().enumerate() {
        let cp = Checkpoint::try_new(CheckpointData {
            turn: index as u64 + 1,
            messages: vec![Message::User { text: text.into() }],
            ..Default::default()
        })
        .unwrap();
        store.save(&key, index as u64, &cp).await.unwrap();
    }
    let head = store
        .revision_path(&key, 1)
        .parent()
        .unwrap()
        .join("head.json");
    let before = std::fs::read(&head).unwrap();
    let _live_owner = store.acquire(&key).await.unwrap();
    for (args, revision, text) in [(vec![], 2, "second"), (vec!["--revision", "1"], 1, "first")] {
        let output = run(dir.path(), &args).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        let snapshot: SessionSnapshot = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(snapshot.scope, scope);
        assert_eq!(snapshot.checkpoint.revision, revision);
        assert_eq!(
            snapshot.checkpoint.messages,
            vec![Message::User { text: text.into() }]
        );
        assert_eq!(std::fs::read(&head).unwrap(), before);
    }
    assert!(!dir.path().join("missing-host").exists());
}

#[tokio::test]
async fn missing_invalid_oversized_and_corrupt_queries_fail_with_empty_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let output = run(&missing, &["--revision", "0"]).await;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid input: session revision"));
    assert!(!missing.exists());
    let store = FileStore::try_new(dir.path()).unwrap();
    let key = scope().key().unwrap();
    let output = run(dir.path(), &[]).await;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    store.save(&key, 0, &Checkpoint::default()).await.unwrap();
    for args in [vec!["--revision", "2"], vec!["--max-snapshot-bytes", "1"]] {
        let output = run(dir.path(), &args).await;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    std::fs::write(store.revision_path(&key, 1), b"PRIVATE malformed JSON").unwrap();
    let output = run(dir.path(), &[]).await;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("checkpoint integrity failure"));
    assert!(!error.contains("PRIVATE"));
}

#[tokio::test]
async fn scope_options_never_fall_back_to_another_identity() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    store
        .save(&scope().key().unwrap(), 0, &Checkpoint::default())
        .await
        .unwrap();
    for (flag, value) in [
        ("--principal", "other"),
        ("--tenant", "other"),
        ("--session-id", "session-one "),
    ] {
        let mut args = vec!["session", "show", "--state-dir"];
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        cmd.args(&args).arg(dir.path());
        args.clear();
        for (name, default) in [
            ("--principal", "local"),
            ("--tenant", "workspace"),
            ("--session-id", "session-one"),
        ] {
            cmd.arg(name)
                .arg(if name == flag { value } else { default });
        }
        let output = cmd.output().await.unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("session or revision not found"));
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
