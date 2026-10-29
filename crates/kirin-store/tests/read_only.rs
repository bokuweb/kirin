use kirin_core::*;
use kirin_store::{FileStore, FileStoreReader};
use std::{collections::BTreeMap, path::Path};
type FilesystemTree = BTreeMap<std::path::PathBuf, (Vec<u8>, std::time::SystemTime, u32)>;

fn scope(session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "reader".into(),
        tenant: "workspace".into(),
        session: session.into(),
    })
    .unwrap()
}
fn query(scope: &Scope, revision: Option<u64>) -> SessionQuery {
    SessionQuery::try_new(SessionQueryData {
        scope: scope.clone(),
        revision,
    })
    .unwrap()
}
fn checkpoint(text: &str) -> Checkpoint {
    Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::User { text: text.into() }).expect("valid message"),
        ],
        ..Default::default()
    })
    .unwrap()
}
// Include empty directories, contents, modification times and Unix modes. A read
// may update access time, but must not create a lock, chmod or repair anything.
fn tree(root: &Path) -> FilesystemTree {
    fn visit(root: &Path, path: &Path, out: &mut FilesystemTree) {
        let meta = std::fs::metadata(path).unwrap();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode()
        };
        #[cfg(not(unix))]
        let mode = u32::from(meta.permissions().readonly());
        out.insert(
            path.strip_prefix(root).unwrap().into(),
            (
                if meta.is_file() {
                    std::fs::read(path).unwrap()
                } else {
                    vec![]
                },
                meta.modified().unwrap(),
                mode,
            ),
        );
        if meta.is_dir() {
            for entry in std::fs::read_dir(path).unwrap() {
                visit(root, &entry.unwrap().path(), out);
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

#[test]
fn query_and_snapshot_construction_validate_before_exposure() {
    assert!(
        SessionQuery::try_new(SessionQueryData {
            scope: scope("s"),
            revision: Some(0)
        })
        .is_err()
    );
    assert!(
        serde_json::from_value::<SessionQuery>(
            serde_json::json!({"scope":scope("s"),"revision":0})
        )
        .is_err()
    );
    assert!(
        SessionSnapshot::try_new(SessionSnapshotData {
            scope: scope("s"),
            checkpoint: Checkpoint::default()
        })
        .is_err()
    );
    assert!(
        serde_json::from_value::<SessionSnapshot>(
            serde_json::json!({"scope":scope("s"),"checkpoint":Checkpoint::default()})
        )
        .is_err()
    );
}

#[tokio::test]
async fn detached_reads_are_scoped_and_leave_the_entire_tree_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = scope("s");
    let key = scope.key().unwrap();
    store.save(&key, 0, &checkpoint("first")).await.unwrap();
    store.save(&key, 1, &checkpoint("second")).await.unwrap();
    // A backup copied without writer lock files is still fully readable.
    std::fs::remove_file(store.revision_path(&key, 1).parent().unwrap().join(".lock")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o750)).unwrap();
    }
    let before = tree(dir.path());
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let latest = reader.read(&query(&scope, None)).await.unwrap().unwrap();
    assert_eq!(latest.scope, scope);
    assert_eq!(latest.checkpoint.revision, 2);
    assert_eq!(latest.checkpoint.messages, checkpoint("second").messages);
    let old = reader.read(&query(&scope, Some(1))).await.unwrap().unwrap();
    assert_eq!(old.checkpoint.messages, checkpoint("first").messages);
    assert!(
        reader
            .read(&query(&scope, Some(3)))
            .await
            .unwrap()
            .is_none()
    );
    for field in [0, 1, 2] {
        let mut other = scope.to_data();
        match field {
            0 => other.principal.push('x'),
            1 => other.tenant.push('x'),
            _ => other.session.push('x'),
        }
        let other = Scope::try_new(other.clone()).unwrap();
        assert!(reader.read(&query(&other, None)).await.unwrap().is_none());
    }
    let mut detached = latest.into_data();
    let mut data = detached.checkpoint.into_data();
    data.messages.clear();
    detached.checkpoint = Checkpoint::try_new(data).unwrap();
    assert_eq!(
        reader
            .read(&query(&scope, None))
            .await
            .unwrap()
            .unwrap()
            .checkpoint
            .messages,
        checkpoint("second").messages
    );
    assert_eq!(tree(dir.path()), before);
}

#[test]
fn constructing_a_reader_does_not_create_a_missing_root_or_accept_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    assert!(FileStoreReader::try_new(&missing).is_err());
    assert!(!missing.exists());
    let file = dir.path().join("file");
    std::fs::write(&file, b"data").unwrap();
    assert!(FileStoreReader::try_new(&file).is_err());
    assert!(FileStoreReader::try_new("").is_err());
}

#[tokio::test]
async fn unfinished_calls_remain_unrepaired_even_under_a_live_run_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = scope("unfinished");
    let key = scope.key().unwrap();
    let call = ToolCall::try_call("call", "write", serde_json::json!({})).unwrap();
    let cp = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Assistant {
                text: "working".into(),
                reasoning: Some(
                    ModelReasoning::try_new(ModelReasoningData {
                        text: "reason".into(),
                    })
                    .unwrap(),
                ),
                calls: vec![call.clone()],
                replay: None,
            })
            .expect("valid message"),
        ],
        pending: [(
            call.id.clone(),
            PendingCall::try_new(PendingCallData {
                call,
                state: PendingState::Started,
            })
            .unwrap(),
        )]
        .into(),
        session_binding: Some(
            SessionBinding::try_new(SessionBindingData {
                cwd: "/work".into(),
                profile: digest("profile"),
            })
            .unwrap(),
        ),
        ..Default::default()
    })
    .unwrap();
    store.save(&key, 0, &cp).await.unwrap();
    let _lease = store.acquire(&key).await.unwrap();
    let before = tree(dir.path());
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let snapshot = reader.read(&query(&scope, None)).await.unwrap().unwrap();
    assert_eq!(
        snapshot.checkpoint,
        store.load(&key).await.unwrap().unwrap()
    );
    assert!(matches!(
        snapshot.checkpoint.pending["call"].state,
        PendingState::Started
    ));
    assert_eq!(tree(dir.path()), before);
}

#[tokio::test]
async fn corruption_and_unpublished_revisions_are_never_exposed_or_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = scope("s");
    let key = scope.key().unwrap();
    store.save(&key, 0, &checkpoint("one")).await.unwrap();
    let head_path = store
        .revision_path(&key, 1)
        .parent()
        .unwrap()
        .join("head.json");
    let head = std::fs::read(&head_path).unwrap();
    store
        .save(&key, 1, &checkpoint("unpublished"))
        .await
        .unwrap();
    std::fs::write(&head_path, &head).unwrap();
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let before = tree(dir.path());
    assert_eq!(
        reader
            .read(&query(&scope, None))
            .await
            .unwrap()
            .unwrap()
            .checkpoint
            .revision,
        1
    );
    assert!(
        reader
            .read(&query(&scope, Some(2)))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(tree(dir.path()), before);
    for malformed in [b"{}".as_slice(), br#"{"revision":0,"digest":"bad"}"#, br#"{"revision":1,"digest":"0000000000000000000000000000000000000000000000000000000000000000"}"#] {
        std::fs::write(&head_path, malformed).unwrap();
        let before = tree(dir.path());
        for revision in [None, Some(1), Some(2)] {
            assert!(matches!(reader.read(&query(&scope, revision)).await, Err(Error::Integrity)));
        }
        assert_eq!(tree(dir.path()), before);
    }
    std::fs::write(&head_path, &head).unwrap();
    std::fs::remove_file(store.revision_path(&key, 1)).unwrap();
    assert!(matches!(
        reader.read(&query(&scope, None)).await,
        Err(Error::Integrity)
    ));
}

#[tokio::test]
async fn reader_limits_are_validated_and_enforced_before_json_decoding() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = scope("s");
    let key = scope.key().unwrap();
    store.save(&key, 0, &checkpoint("one")).await.unwrap();
    let size = std::fs::metadata(store.revision_path(&key, 1))
        .unwrap()
        .len();
    assert!(FileStoreReader::try_with_limit(dir.path(), 0).is_err());
    assert!(FileStoreReader::try_with_limit(dir.path(), u64::MAX).is_err());
    let exact = FileStoreReader::try_with_limit(dir.path(), size).unwrap();
    assert!(exact.read(&query(&scope, None)).await.unwrap().is_some());
    let short = FileStoreReader::try_with_limit(dir.path(), size - 1).unwrap();
    assert!(matches!(
        short.read(&query(&scope, None)).await,
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn self_consistent_envelopes_still_require_valid_scope_revision_and_domain_state() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let scope = scope("s");
    let key = scope.key().unwrap();
    store.save(&key, 0, &checkpoint("first")).await.unwrap();
    store.save(&key, 1, &checkpoint("second")).await.unwrap();
    let path = store.revision_path(&key, 1);
    let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    for invalid in 0..4 {
        let mut envelope = original.clone();
        let mut payload: Value =
            serde_json::from_str(envelope["payload"].as_str().unwrap()).unwrap();
        match invalid {
            0 => envelope["scope"] = json!(digest("another scope")),
            1 => payload["revision"] = json!(2),
            2 => payload["active_skills"] = json!({"invalid skill name":"bad"}),
            _ => {
                payload["pending"] = json!({"orphan":{"call":{"id":"orphan","name":"read","arguments":{}},"state":{"status":"unstarted"}}})
            }
        }
        envelope["payload"] = json!(serde_json::to_string(&payload).unwrap());
        envelope["digest"] = json!(digest(envelope["payload"].as_str().unwrap()));
        std::fs::write(&path, serde_json::to_vec(&envelope).unwrap()).unwrap();
        let before = tree(dir.path());
        assert!(
            matches!(
                reader.read(&query(&scope, Some(1))).await,
                Err(Error::Integrity)
            ),
            "case {invalid}"
        );
        assert_eq!(tree(dir.path()), before);
        // A corrupted historical file does not poison a separate current cut.
        assert_eq!(
            reader
                .read(&query(&scope, None))
                .await
                .unwrap()
                .unwrap()
                .checkpoint
                .revision,
            2
        );
    }
}

#[derive(Debug, Clone)]
enum Command {
    Save {
        session: usize,
        value: String,
    },
    Stale {
        session: usize,
    },
    Read {
        session: usize,
        revision: Option<u64>,
    },
    Missing,
    CorruptHead {
        session: usize,
    },
}
fn commands() -> impl proptest::strategy::Strategy<Value = Vec<Command>> {
    use proptest::prelude::*;
    prop::collection::vec(
        prop_oneof![
            5 => (0usize..2, "[a-z文書🙂]{0,20}").prop_map(|(session, value)| Command::Save {session, value}),
            2 => (0usize..2).prop_map(|session| Command::Stale {session}),
            3 => (0usize..2).prop_map(|session| Command::Read {session, revision:None}),
            3 => (0usize..2, 1u64..27).prop_map(|(session, revision)| Command::Read {session, revision:Some(revision)}),
            1 => Just(Command::Missing),
            1 => (0usize..2).prop_map(|session| Command::CorruptHead {session}),
        ],
        1..25,
    )
}
async fn observed(
    reader: &FileStoreReader,
    scope: &Scope,
    revision: Option<u64>,
    expected: Option<(usize, &str)>,
) {
    let actual = reader.read(&query(scope, revision)).await.unwrap();
    match expected {
        None => assert!(actual.is_none()),
        Some((revision, text)) => {
            let actual = actual.unwrap();
            assert_eq!(&actual.scope, scope);
            assert_eq!(actual.checkpoint.revision, revision as u64);
            assert_eq!(actual.checkpoint.turn, revision as u64);
            assert_eq!(
                actual.checkpoint.messages,
                vec![
                    Message::try_new(MessageData::User { text: text.into() })
                        .expect("valid message")
                ]
            );
            assert!(actual.checkpoint.pending.is_empty());
            let encoded = serde_json::to_vec(&actual).unwrap();
            assert_eq!(
                serde_json::from_slice::<SessionSnapshot>(&encoded).unwrap(),
                actual
            );
        }
    }
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]
    #[test]
    fn persisted_query_histories_match_an_independent_model(commands in commands()) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            FileStore::try_new(dir.path()).unwrap();
            let scopes = [scope("one"), scope("two")];
            // Only committed values are modeled; no production checkpoint or
            // transition helper is used to compute a predicted result.
            let mut history: [Vec<String>; 2] = Default::default();
            for (step, command) in commands.iter().enumerate() {
                let store = FileStore::try_new(dir.path()).unwrap();
                match command {
                    Command::Save {session, value} => {
                        let mut data = checkpoint(value).into_data();
                        data.turn = history[*session].len() as u64 + 1;
                        let cp = Checkpoint::try_new(data).unwrap();
                        assert_eq!(store.save(&scopes[*session].key().unwrap(), history[*session].len() as u64, &cp).await.unwrap(), history[*session].len() as u64 + 1, "step {step}: {command:?}");
                        history[*session].push(value.clone());
                    }
                    Command::Stale {session} => {
                        let length = history[*session].len();
                        let expected = if length == 0 { 1 } else { length as u64 - 1 };
                        assert!(matches!(store.save(&scopes[*session].key().unwrap(), expected, &checkpoint("rejected")).await, Err(Error::Conflict)), "step {step}: {command:?}");
                    }
                    Command::Read {session, revision} => {
                        let before = tree(dir.path());
                        let reader = FileStoreReader::try_new(dir.path()).unwrap();
                        let selected = revision.map(|n| n as usize).unwrap_or(history[*session].len());
                        let expected = selected.checked_sub(1).and_then(|i| history[*session].get(i)).map(|text| (selected, text.as_str()));
                        observed(&reader, &scopes[*session], *revision, expected).await;
                        assert_eq!(tree(dir.path()), before, "step {step}: {command:?}");
                    }
                    Command::Missing => {
                        let before = tree(dir.path());
                        let reader = FileStoreReader::try_new(dir.path()).unwrap();
                        observed(&reader, &scope("missing"), None, None).await;
                        assert_eq!(tree(dir.path()), before, "step {step}: {command:?}");
                    }
                    Command::CorruptHead {session} => {
                        if history[*session].is_empty() {
                            let before = tree(dir.path());
                            let reader = FileStoreReader::try_new(dir.path()).unwrap();
                            observed(&reader, &scopes[*session], None, None).await;
                            assert_eq!(tree(dir.path()), before);
                        } else {
                            let path = store.revision_path(&scopes[*session].key().unwrap(), 1).parent().unwrap().join("head.json");
                            let original = std::fs::read(&path).unwrap();
                            std::fs::write(&path, b"{}").unwrap();
                            let before = tree(dir.path());
                            let reader = FileStoreReader::try_new(dir.path()).unwrap();
                            assert!(matches!(reader.read(&query(&scopes[*session], None)).await, Err(Error::Integrity)), "step {step}: {command:?}");
                            assert_eq!(tree(dir.path()), before);
                            std::fs::write(&path, original).unwrap();
                        }
                    }
                }
                // Reopen after every operation and verify the complete modeled
                // history, not just the revision returned by the latest command.
                let before = tree(dir.path());
                let reader = FileStoreReader::try_new(dir.path()).unwrap();
                for (index, scope) in scopes.iter().enumerate() {
                    observed(&reader, scope, None, history[index].last().map(|text| (history[index].len(), text.as_str()))).await;
                    for (revision, text) in history[index].iter().enumerate() {
                        observed(&reader, scope, Some(revision as u64 + 1), Some((revision + 1, text.as_str()))).await;
                    }
                }
                assert_eq!(tree(dir.path()), before, "step {step}: {command:?}");
            }
        });
    }
}

#[test]
fn a_reader_racing_atomic_publication_observes_one_complete_committed_revision() {
    use std::sync::mpsc;
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let scope = scope("concurrent");
    let key = scope.key().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        FileStore::try_new(&path)
            .unwrap()
            .save(&key, 0, &checkpoint("1"))
            .await
            .unwrap();
    });
    let (go, work) = mpsc::sync_channel(0);
    let (done, committed) = mpsc::sync_channel(0);
    let writer = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let store = FileStore::try_new(path).unwrap();
            let _lease = store.acquire(&key).await.unwrap();
            for revision in 2..=17u64 {
                work.recv_timeout(Duration::from_secs(10)).unwrap();
                store
                    .save(&key, revision - 1, &checkpoint(&revision.to_string()))
                    .await
                    .unwrap();
                done.send(()).unwrap();
            }
        });
    });
    runtime.block_on(async {
        let reader = FileStoreReader::try_new(dir.path()).unwrap();
        for revision in 2..=17u64 {
            go.send(()).unwrap();
            let during = reader.read(&query(&scope, None)).await;
            committed.recv_timeout(Duration::from_secs(10)).unwrap();
            let during = during.unwrap().unwrap();
            assert!([revision - 1, revision].contains(&during.checkpoint.revision));
            assert_eq!(
                during.checkpoint.messages,
                checkpoint(&during.checkpoint.revision.to_string()).messages
            );
            let after = reader.read(&query(&scope, None)).await.unwrap().unwrap();
            assert_eq!(after.checkpoint.revision, revision);
            assert_eq!(
                after.checkpoint.messages,
                checkpoint(&revision.to_string()).messages
            );
            assert_eq!(
                reader
                    .read(&query(&scope, Some(1)))
                    .await
                    .unwrap()
                    .unwrap()
                    .checkpoint
                    .messages,
                checkpoint("1").messages
            );
        }
    });
    writer.join().unwrap();
}
