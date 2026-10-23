use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn interrupted_checkpoint() -> Checkpoint {
    let mut data = CheckpointData {
        turn: 1,
        session_binding: Some(admission(SessionMode::Create, "/a").binding.clone()),
        extensions: [("host_state".into(), serde_json::json!({"keep": true}))].into(),
        ..Default::default()
    };
    let states = [
        ("started", PendingState::Started),
        ("unstarted", PendingState::Unstarted),
        (
            "approval",
            PendingState::Approval {
                intent: digest("confirm"),
            },
        ),
        (
            "local",
            PendingState::Local {
                token: digest("receipt"),
            },
        ),
    ];
    let calls: Vec<_> = states
        .iter()
        .map(|(id, _)| ToolCall::try_call(id, "write", serde_json::json!({})).unwrap())
        .collect();
    data.messages.push(Message::User {
        text: "unfinished".into(),
    });
    data.messages.push(Message::Assistant {
        replay: None,
        reasoning: None,
        text: String::new(),
        calls: calls.clone(),
    });
    for (call, (_, state)) in calls.into_iter().zip(states) {
        data.pending.insert(
            call.id.clone(),
            PendingCall::try_new(PendingCallData { call, state }).unwrap(),
        );
    }
    Checkpoint::try_new(data).unwrap()
}

pub(super) fn assert_repaired(before: &Checkpoint, after: &Checkpoint) {
    assert_eq!(after.revision, before.revision + 1);
    let mut expected = before.to_data();
    expected.revision = after.revision;
    expected.pending.remove("started");
    expected.pending.remove("unstarted");
    expected.messages.extend([
        Message::Tool {
            call_id: "started".into(),
            result: ToolResult::error(
                "TOOL_OUTCOME_UNKNOWN: verify external state before retrying",
            ),
            read_only: false,
        },
        Message::Tool {
            call_id: "unstarted".into(),
            result: ToolResult::error("TOOL_NOT_STARTED: safe to reconsider"),
            read_only: false,
        },
    ]);
    assert_eq!(after, &Checkpoint::try_new(expected).unwrap());
}

#[tokio::test]
async fn adoption_commits_repair_before_setup_and_preserves_it_after_setup_failure() {
    for failure in 0..3 {
        let directory = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::try_new(directory.path()).unwrap());
        let observer = Arc::new(FileStore::try_new(directory.path()).unwrap());
        store
            .save(&key("one"), 0, &interrupted_checkpoint())
            .await
            .unwrap();
        let before = store.load(&key("one")).await.unwrap().unwrap();
        let host = runtime(store.clone());
        let called = Arc::new(AtomicBool::new(false));
        let preparation = host
            .try_prepare_durable_session("one".into(), admission(SessionMode::Adopt, "/a"), {
                let observer = observer.clone();
                let before = before.clone();
                let called = called.clone();
                move |setup| async move {
                    called.store(true, Ordering::SeqCst);
                    let saved = observer.load(&key("one")).await?.unwrap();
                    assert_repaired(&before, &saved);
                    assert_eq!(setup.checkpoint(), Some(&saved));
                    assert!(matches!(
                        observer.acquire(&key("one")).await,
                        Err(Error::Conflict)
                    ));
                    if failure == 1 {
                        return Err(Error::Adapter("reject after repair".into()));
                    }
                    let prepared = setup.try_adapters(
                        Arc::new(Answer),
                        Arc::new(McpTools::default()),
                        None,
                    )?;
                    if failure == 2 {
                        prepared.try_with_commit(|| Err(Error::Adapter("commit rejected".into())))
                    } else {
                        Ok(prepared)
                    }
                }
            })
            .unwrap();
        let result = deadline(preparation.ready()).await;
        assert_eq!(result.is_ok(), failure == 0);
        assert!(called.load(Ordering::SeqCst));
        preparation.dispose().await.unwrap();
        let saved = observer.load(&key("one")).await.unwrap().unwrap();
        assert_repaired(&before, &saved);
        assert_eq!(
            observer
                .load_revision(&key("one"), before.revision)
                .await
                .unwrap(),
            before
        );
        // Repeated adoption is a no-op even with approval/local work outstanding.
        let again = host
            .try_prepare_durable_session("one".into(), admission(SessionMode::Adopt, "/a"), {
                let saved = saved.clone();
                move |setup| async move {
                    assert_eq!(setup.checkpoint(), Some(&saved));
                    setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                }
            })
            .unwrap();
        deadline(again.ready()).await.unwrap();
        assert_eq!(observer.load(&key("one")).await.unwrap(), Some(saved));
        again.dispose().await.unwrap();
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn competing_adoptions_repair_once_through_the_exclusive_file_lease() {
    let directory = tempfile::tempdir().unwrap();
    let first_store = Arc::new(FileStore::try_new(directory.path()).unwrap());
    let second_store = Arc::new(FileStore::try_new(directory.path()).unwrap());
    first_store
        .save(&key("one"), 0, &interrupted_checkpoint())
        .await
        .unwrap();
    let before = first_store.load(&key("one")).await.unwrap().unwrap();
    let hosts = [runtime(first_store.clone()), runtime(second_store.clone())];
    let prepare = |host: &Runtime| {
        host.try_prepare_durable_session(
            "one".into(),
            admission(SessionMode::Adopt, "/a"),
            |setup| async move {
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            },
        )
        .unwrap()
    };
    let a = prepare(&hosts[0]);
    let b = prepare(&hosts[1]);
    let (a_ready, b_ready) = deadline(async { tokio::join!(a.ready(), b.ready()) }).await;
    assert_ne!(a_ready.is_ok(), b_ready.is_ok());
    assert!(matches!(
        if a_ready.is_err() { a_ready } else { b_ready },
        Err(Error::Integrity)
    ));
    assert_repaired(
        &before,
        &first_store.load(&key("one")).await.unwrap().unwrap(),
    );
    a.dispose().await.unwrap();
    b.dispose().await.unwrap();
    for host in hosts {
        host.shutdown().await.unwrap();
    }
}
