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
        vec!["--created-from-ms", "2", "--created-to-ms", "1"],
        vec!["--after-created-at-ms", "1"],
        vec![
            "--order",
            "session-id",
            "--after",
            "a",
            "--after-created-at-ms",
            "1",
        ],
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
            messages: vec![
                Message::try_new(MessageData::User { text: text.into() }).expect("valid message"),
            ],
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
            vec![Message::try_new(MessageData::User { text: text.into() }).expect("valid message")]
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

#[tokio::test]
async fn lists_newest_with_composite_cursor_and_inclusive_dates() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    for (id, time) in [
        ("a", Some(10)),
        ("b", Some(20)),
        ("c", Some(20)),
        ("d", None),
    ] {
        let identity = Scope::try_new(ScopeData {
            session: id.into(),
            ..scope().to_data()
        })
        .unwrap();
        store
            .save(
                &identity.key().unwrap(),
                0,
                &Checkpoint::try_new(CheckpointData {
                    session_scope: Some(identity),
                    created_at_ms: time,
                    ..Default::default()
                })
                .unwrap(),
            )
            .await
            .unwrap();
    }
    for (extra, expected, cursor) in [
        (vec!["--limit", "1"], vec!["b"], Some(20)),
        (
            vec!["--after", "b", "--after-created-at-ms", "20"],
            vec!["c", "a", "d"],
            None,
        ),
        (
            vec!["--created-from-ms", "20", "--created-to-ms", "20"],
            vec!["b", "c"],
            None,
        ),
        (
            vec![
                "--after",
                "c",
                "--after-created-at-ms",
                "20",
                "--limit",
                "1",
            ],
            vec!["a"],
            Some(10),
        ),
        (vec!["--after", "d"], vec![], None),
        (
            vec!["--order", "session-id"],
            vec!["a", "b", "c", "d"],
            None,
        ),
    ] {
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
            .args(["session", "list", "--state-dir"])
            .arg(dir.path())
            .args(["--principal", "local", "--tenant", "workspace"])
            .args(extra)
            .env("OPENAI_API_KEY", "")
            .env("KIRIN_HOME", dir.path().join("absent"))
            .output()
            .await
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let page: SessionPage = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            page.sessions
                .iter()
                .map(|s| s.scope.session.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(page.next_after_created_at_ms, cursor);
    }
    assert!(!dir.path().join("absent").exists());
}

#[tokio::test]
async fn searches_offline_with_reopenable_json_cursor_and_atomic_output() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    for id in ["a", "b"] {
        let mut raw = scope().into_data();
        raw.session = id.into();
        let identity = Scope::try_new(raw).unwrap();
        store
            .save(
                &identity.key().unwrap(),
                0,
                &Checkpoint::try_new(CheckpointData {
                    session_scope: Some(identity),
                    messages: vec![
                        Message::try_new(MessageData::User {
                            text: "needle text".into(),
                        })
                        .expect("valid message"),
                    ],
                    ..Default::default()
                })
                .unwrap(),
            )
            .await
            .unwrap();
    }
    let run = |extra: Vec<String>| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        command
            .args(["session", "search", "--state-dir"])
            .arg(dir.path())
            .args([
                "--principal",
                "local",
                "--tenant",
                "workspace",
                "--text",
                "needle",
                "--limit",
                "1",
            ])
            .args(extra)
            .env("OPENAI_API_KEY", "")
            .env("KIRIN_HOME", dir.path().join("no-host"));
        command.output()
    };
    let output = run(vec![]).await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let page: SessionSearchPage = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(page.hits[0].session.scope.session, "a");
    let cursor = serde_json::to_string(page.next_cursor.as_ref().unwrap()).unwrap();
    let output = run(vec!["--cursor".into(), cursor]).await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let page: SessionSearchPage = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(page.hits[0].session.scope.session, "b");
    assert!(page.next_cursor.is_none());
    for args in [
        vec!["--kind", "assistant"],
        vec!["--session-id", "absent"],
        vec!["--cwd", "/absent"],
    ] {
        let output = run(args.into_iter().map(str::to_owned).collect())
            .await
            .unwrap();
        assert!(output.status.success());
        assert!(
            serde_json::from_slice::<SessionSearchPage>(&output.stdout)
                .unwrap()
                .hits
                .is_empty()
        );
    }
    for args in [
        vec!["--cursor", "{}"],
        vec!["--snippet-chars", "0"],
        vec!["--max-snapshot-bytes", "1"],
        vec!["--kind", "invalid"],
    ] {
        let output = run(args.into_iter().map(str::to_owned).collect())
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    assert!(!dir.path().join("no-host").exists());
}

#[tokio::test]
async fn searches_all_messages_offline_and_rejects_changed_target_without_output() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let identity = scope();
    let key = identity.key().unwrap();
    let cp = Checkpoint::try_new(CheckpointData {
        session_scope: Some(identity.clone()),
        messages: vec![
            Message::try_new(MessageData::User {
                text: "needle".into(),
            })
            .expect("valid message"),
            Message::try_new(MessageData::User {
                text: "needle needle".into(),
            })
            .expect("valid message"),
        ],
        ..Default::default()
    })
    .unwrap();
    store.save(&key, 0, &cp).await.unwrap();
    let _lease = store.acquire(&key).await.unwrap();
    let run = |extra: Vec<String>| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        command
            .args(["session", "search-messages", "--state-dir"])
            .arg(dir.path())
            .args([
                "--principal",
                "local",
                "--tenant",
                "workspace",
                "--session-id",
                "session-one",
                "--text",
                "needle",
                "--limit",
                "1",
            ])
            .args(extra)
            .env("OPENAI_API_KEY", "")
            .env("KIRIN_HOME", dir.path().join("no-host"));
        command.output()
    };
    let output = run(vec![]).await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let page: SessionMessageSearchPage = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(page.hits[0].message_index, 1);
    let cursor = serde_json::to_string(page.next_cursor.as_ref().unwrap()).unwrap();
    let output = run(vec!["--cursor".into(), cursor.clone()]).await.unwrap();
    assert!(output.status.success());
    let page: SessionMessageSearchPage = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(page.hits[0].message_index, 0);
    assert!(page.next_cursor.is_none());
    let output = run(vec!["--kind".into(), "assistant".into()])
        .await
        .unwrap();
    assert!(output.status.success());
    assert!(
        serde_json::from_slice::<SessionMessageSearchPage>(&output.stdout)
            .unwrap()
            .hits
            .is_empty()
    );
    for args in [
        vec!["--cursor", "{}"],
        vec!["--snippet-chars", "0"],
        vec!["--max-snapshot-bytes", "1"],
        vec!["--kind", "invalid"],
    ] {
        let output = run(args.into_iter().map(str::to_owned).collect())
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"))
        .args(["session", "search-messages", "--state-dir"])
        .arg(dir.path())
        .args([
            "--principal",
            "local",
            "--tenant",
            "workspace",
            "--session-id",
            "missing",
            "--text",
            "needle",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    store.save(&key, 1, &cp).await.unwrap();
    let output = run(vec!["--cursor".into(), cursor]).await.unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!dir.path().join("no-host").exists());
}

#[tokio::test]
async fn exports_pinned_checkpoint_history_offline_without_partial_output() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let key = scope().key().unwrap();
    for (revision, text) in ["original", "compacted", "current"].into_iter().enumerate() {
        store
            .save(
                &key,
                revision as u64,
                &Checkpoint::try_new(CheckpointData {
                    messages: vec![
                        Message::try_new(MessageData::User { text: text.into() })
                            .expect("valid message"),
                    ],
                    ..Default::default()
                })
                .unwrap(),
            )
            .await
            .unwrap();
    }
    let _lease = store.acquire(&key).await.unwrap();
    let run = |extra: Vec<String>| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_kirin"));
        command
            .args(["session", "history", "--state-dir"])
            .arg(dir.path())
            .args([
                "--principal",
                "local",
                "--tenant",
                "workspace",
                "--session-id",
                "session-one",
                "--limit",
                "1",
            ])
            .args(extra)
            .env("OPENAI_API_KEY", "")
            .env("KIRIN_HOME", dir.path().join("absent-host"));
        command.output()
    };
    let first = run(vec![]).await.unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first: SessionHistoryPage = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(
        first.snapshots[0].checkpoint.messages,
        vec![
            Message::try_new(MessageData::User {
                text: "original".into()
            })
            .expect("valid message")
        ]
    );
    let cursor = serde_json::to_string(first.next_cursor.as_ref().unwrap()).unwrap();
    store.save(&key, 3, &Checkpoint::default()).await.unwrap();
    let second = run(vec!["--cursor".into(), cursor.clone()]).await.unwrap();
    assert!(second.status.success());
    let second: SessionHistoryPage = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second.cut, first.cut);
    assert_eq!(second.snapshots[0].checkpoint.revision, 2);
    let last = run(vec![
        "--cursor".into(),
        serde_json::to_string(second.next_cursor.as_ref().unwrap()).unwrap(),
    ])
    .await
    .unwrap();
    assert!(last.status.success());
    let last: SessionHistoryPage = serde_json::from_slice(&last.stdout).unwrap();
    assert_eq!(last.snapshots[0].checkpoint.revision, 3);
    assert!(last.next_cursor.is_none());
    for args in [
        vec!["--from-revision", "0"],
        vec!["--through-revision", "0"],
        vec!["--from-revision", "3", "--through-revision", "2"],
        vec!["--cursor", "{}"],
        vec!["--max-snapshot-bytes", "1"],
    ] {
        let output = run(args.into_iter().map(str::to_owned).collect())
            .await
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
    let bounded = run(vec![
        "--from-revision".into(),
        "2".into(),
        "--through-revision".into(),
        "2".into(),
    ])
    .await
    .unwrap();
    assert!(bounded.status.success());
    let bounded: SessionHistoryPage = serde_json::from_slice(&bounded.stdout).unwrap();
    assert_eq!(bounded.snapshots.len(), 1);
    assert_eq!(bounded.cut.through_revision, 2);
    assert!(bounded.next_cursor.is_none());
    std::fs::write(store.revision_path(&key, 2), b"corrupt").unwrap();
    let failed = run(vec!["--cursor".into(), cursor]).await.unwrap();
    assert!(!failed.status.success());
    assert!(failed.stdout.is_empty());
}
