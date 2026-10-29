use kirin_core::*;
use kirin_store::{FileStore, MemoryStore};
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum Command {
    Save { expected: u8, value: u8 },
    SaveCurrent(u8),
    Replay(u8),
    Reload,
}
fn commands() -> impl Strategy<Value = Vec<Command>> {
    prop::collection::vec(
        prop_oneof![5=>any::<u8>().prop_map(Command::SaveCurrent),3=>(0u8..80,any::<u8>()).prop_map(|(expected,value)|Command::Save {expected,value}),2=>(0u8..80).prop_map(Command::Replay),1=>Just(Command::Reload)],
        1..80,
    )
}
async fn exercise(store: &dyn CheckpointStore, commands: &[Command]) {
    // Independent model: a list of committed user strings; position is the revision.
    let mut history: Vec<String> = vec![];
    for (index, command) in commands.iter().enumerate() {
        match command {
            Command::Save { value, .. } | Command::SaveCurrent(value) => {
                let expected = match command {
                    Command::Save { expected, .. } => usize::from(*expected),
                    _ => history.len(),
                };
                let mut cp = CheckpointData::default();
                cp.messages.push(
                    Message::try_new(MessageData::User {
                        text: value.to_string(),
                    })
                    .expect("valid message"),
                );
                let cp = Checkpoint::try_new(cp).unwrap();
                let actual = store.save("scope", expected as u64, &cp).await;
                if expected == history.len() {
                    history.push(value.to_string());
                    assert_eq!(
                        actual.unwrap(),
                        history.len() as u64,
                        "step {index}: {command:?}"
                    );
                } else {
                    assert!(
                        matches!(actual, Err(Error::Conflict)),
                        "step {index}: {command:?}: {actual:?}"
                    );
                }
            }
            Command::Replay(rev) => {
                let result = store.load_revision("scope", u64::from(*rev)).await;
                if *rev > 0 && usize::from(*rev) <= history.len() {
                    assert_eq!(
                        result.unwrap().messages,
                        vec![
                            Message::try_new(MessageData::User {
                                text: history[usize::from(*rev) - 1].clone()
                            })
                            .expect("valid message")
                        ]
                    );
                } else {
                    assert!(result.is_err());
                }
            }
            Command::Reload => {}
        }
        let actual = store.load("scope").await.unwrap();
        assert_eq!(
            actual.as_ref().map(|c| c.revision),
            if history.is_empty() {
                None
            } else {
                Some(history.len() as u64)
            },
            "step {index}: {command:?}"
        );
        if let Some(cp) = actual {
            assert_eq!(
                cp.messages,
                vec![
                    Message::try_new(MessageData::User {
                        text: history.last().cloned().unwrap_or_default()
                    })
                    .expect("valid message")
                ]
            );
        }
        assert!(store.load("different-scope").await.unwrap().is_none());
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(std::env::var("PROPTEST_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(96)))]
    #[test]
    fn optimistic_checkpoint_commands_match_model(commands in commands()) {
        let runtime=tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            exercise(&MemoryStore::default(),&commands).await;
            let dir=tempfile::tempdir().unwrap();
            exercise(&FileStore::try_new(dir.path()).unwrap(),&commands).await;
        });
    }
}
#[tokio::test]
async fn concurrent_file_writers_have_exactly_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    let a = FileStore::try_new(dir.path()).unwrap();
    let b = FileStore::try_new(dir.path()).unwrap();
    let cp = Checkpoint::default();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let mut handles = vec![];
    for store in [a.clone(), b] {
        let barrier = barrier.clone();
        let cp = cp.clone();
        handles.push(std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            barrier.wait();
            runtime.block_on(store.save("scope", 0, &cp))
        }));
    }
    let x = handles.remove(0).join().unwrap();
    let y = handles.remove(0).join().unwrap();
    assert_eq!(usize::from(x.is_ok()) + usize::from(y.is_ok()), 1);
    assert_eq!(a.load("scope").await.unwrap().unwrap().revision, 1);
}
#[tokio::test]
async fn tampered_payload_is_rejected_and_historical_snapshots_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    let cp = Checkpoint::default();
    store.save("scope", 0, &cp).await.unwrap();
    let mut loaded = store.load("scope").await.unwrap().unwrap().into_data();
    loaded
        .messages
        .push(Message::try_new(MessageData::User { text: "new".into() }).expect("valid message"));
    assert!(
        store
            .load("scope")
            .await
            .unwrap()
            .unwrap()
            .messages
            .is_empty()
    );
    let path = store.revision_path("scope", 1);
    std::fs::write(path, b"{}").unwrap();
    assert!(matches!(store.load("scope").await, Err(Error::Integrity)));
}
#[tokio::test]
async fn a_live_run_cannot_be_mistaken_for_an_interrupted_run() {
    let dir = tempfile::tempdir().unwrap();
    let file = FileStore::try_new(dir.path()).unwrap();
    let memory = MemoryStore::default();
    for store in [&file as &dyn CheckpointStore, &memory] {
        let lease = store.acquire("session").await.unwrap();
        assert!(matches!(
            store.acquire("session").await,
            Err(Error::Conflict)
        ));
        assert!(store.acquire("other").await.is_ok());
        drop(lease);
        assert!(store.acquire("session").await.is_ok());
    }
}
