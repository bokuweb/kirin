use super::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

#[tokio::test]
async fn headless_projects_only_new_committed_text_and_flushes_session_before_completion() {
    let model = Arc::new(Gated::default());
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model.clone(), store);
    for _ in 0..2 {
        let (writer, reader) = tokio::io::duplex(16_384);
        let owner = runtime.clone();
        let task = tokio::spawn(async move {
            owner
                .invoke_headless_json(
                    input("committed"),
                    CancellationToken::new(),
                    tokio::io::BufWriter::new(writer),
                )
                .await
        });
        let mut lines = BufReader::new(reader).lines();
        deadline(model.entered.notified()).await;
        let session: Value =
            serde_json::from_str(&deadline(lines.next_line()).await.unwrap().unwrap()).unwrap();
        assert_eq!(session["type"], "session");
        assert_eq!(session["sessionId"], "committed");
        let mut initial = vec![];
        for phase in [
            "checkpoint_committed",
            "turn_start",
            "checkpoint_committed",
            "step_start",
        ] {
            let status: Value =
                serde_json::from_str(&deadline(lines.next_line()).await.unwrap().unwrap()).unwrap();
            assert_eq!(status["type"], "status");
            assert_eq!(status["phase"], phase);
            initial.push(status);
        }
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), lines.next_line())
                .await
                .is_err(),
            "tentative text leaked"
        );
        model.release.notify_one();
        let mut records = vec![];
        while let Some(line) = deadline(lines.next_line()).await.unwrap() {
            records.push(serde_json::from_str::<Value>(&line).unwrap());
        }
        assert_eq!(
            records.iter().filter(|r| r["type"] == "text").count(),
            1,
            "old history replayed"
        );
        assert_eq!(
            records.iter().find(|r| r["type"] == "text").unwrap()["text"],
            "answer"
        );
        assert_eq!(
            records.last().unwrap(),
            &json!({"type":"final","text":"answer"})
        );
        assert!(!serde_json::to_string(&records).unwrap().contains("秘密"));
        assert_eq!(
            deadline(task).await.unwrap().unwrap(),
            Termination::FinalResponse
        );
    }
}

#[tokio::test]
async fn headless_broken_pipe_keeps_the_run_owner_until_commit() {
    let model = Arc::new(Gated::default());
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model.clone(), store.clone());
    let owner = runtime.clone();
    let (writer, reader) = tokio::io::duplex(1);
    drop(reader);
    let mut task = tokio::spawn(async move {
        owner
            .invoke_headless_json(input("broken"), CancellationToken::new(), writer)
            .await
    });
    deadline(model.entered.notified()).await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), &mut task)
            .await
            .is_err()
    );
    assert!(matches!(
        runtime.try_stream(input("broken"), CancellationToken::new()),
        Err(Error::Conflict)
    ));
    model.release.notify_one();
    assert!(matches!(deadline(task).await.unwrap(), Err(Error::Io(_))));
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "broken".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    assert!(
        matches!((store.load(&key).await.unwrap().unwrap().messages.last().unwrap()).as_ref(),MessageData::Assistant{text,..} if text=="answer")
    );
}

#[tokio::test]
async fn headless_rejects_before_session_and_redacts_runtime_errors() {
    let runtime = runtime(Arc::new(Gated::default()), Arc::new(FailedStore));
    for (session, code) in [("", "invalid_request"), ("bad", "runtime_error")] {
        let mut bytes = vec![];
        assert!(
            runtime
                .invoke_headless_json(input(session), CancellationToken::new(), &mut bytes)
                .await
                .is_err()
        );
        let records: Vec<Value> = bytes
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty())
            .map(|s| serde_json::from_slice(s).unwrap())
            .collect();
        assert_eq!(records.last().unwrap()["code"], code);
        assert_eq!(records.last().unwrap()["type"], "error");
        assert!(!records.iter().any(|r| r["type"] == "final"));
        if session.is_empty() {
            assert_eq!(records.len(), 1);
        }
        assert!(!String::from_utf8(bytes).unwrap().contains("secret"));
    }
}

#[tokio::test]
async fn headless_cancellation_has_a_final_record_without_tentative_text() {
    let model = Arc::new(Gated::default());
    let runtime = runtime(model.clone(), Arc::new(MemoryStore::default()));
    let owner = runtime.clone();
    let (writer, mut reader) = tokio::io::duplex(16_384);
    let task = tokio::spawn(async move {
        owner
            .invoke_headless_json(input("cancel"), CancellationToken::new(), writer)
            .await
    });
    deadline(model.entered.notified()).await;
    assert!(runtime.cancel("cancel".into()).unwrap());
    assert_eq!(
        deadline(task).await.unwrap().unwrap(),
        Termination::Cancelled
    );
    let mut bytes = vec![];
    reader.read_to_end(&mut bytes).await.unwrap();
    let records: Vec<Value> = bytes
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_slice(s).unwrap())
        .collect();
    assert_eq!(records.last().unwrap()["type"], "final");
    let phases: Vec<_> = records
        .iter()
        .filter(|r| r["type"] == "status" && r["phase"] != "checkpoint_committed")
        .collect();
    assert_eq!(
        phases,
        vec![
            &json!({"type":"status","phase":"turn_start","turn":1}),
            &json!({"type":"status","phase":"step_start","turn":1,"step":1}),
            &json!({"type":"status","phase":"step_end","turn":1,"step":1}),
            &json!({"type":"status","phase":"turn_end","turn":1,"reason":"cancelled"}),
        ]
    );
    assert!(!String::from_utf8(bytes).unwrap().contains("本文"));
}

#[derive(Clone, Debug)]
enum HeadlessCommand {
    Run {
        second_session: bool,
        cancel: bool,
        broken: bool,
    },
    Reject,
}
fn headless_commands() -> impl Strategy<Value = Vec<HeadlessCommand>> {
    prop::collection::vec(
        prop_oneof![
            4 => (any::<bool>(),any::<bool>(),any::<bool>()).prop_map(|(second_session,cancel,broken)|HeadlessCommand::Run {second_session,cancel,broken}),
            1 => Just(HeadlessCommand::Reject),
        ],
        1..9,
    )
}
proptest! {
    #![proptest_config(ProptestConfig {cases:32,..ProptestConfig::default()})]
    #[test]
    fn headless_histories_project_only_current_commits_and_preserve_durable_state(commands in headless_commands()) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            use tokio::io::AsyncReadExt;
            let model=Arc::new(Gated::default());
            let store=Arc::new(MemoryStore::default());
            let runtime=runtime(model.clone(),store.clone());
            let keys=["first","second"].map(|session|Scope::try_new(ScopeData{principal:"alice".into(),tenant:"team".into(),session:session.into()}).unwrap().key().unwrap());
            let mut expected:[Vec<(String,String)>;2]=Default::default();
            let mut snapshots=vec![];
            let mut starts=0;
            for (step,command) in commands.iter().enumerate() {
                let before=[store.load(&keys[0]).await.unwrap(),store.load(&keys[1]).await.unwrap()];
                match command {
                    HeadlessCommand::Reject => {
                        let mut bytes=vec![];
                        assert!(matches!(runtime.invoke_headless_json(input(""),CancellationToken::new(),&mut bytes).await,Err(Error::Invalid(_))),"step {step}");
                        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(),json!({"type":"error","code":"invalid_request"}));
                        for i in 0..2 {assert_eq!(before[i],store.load(&keys[i]).await.unwrap(),"rejection changed state at {step}");}
                    }
                    HeadlessCommand::Run {second_session,cancel,broken} => {
                        let index=usize::from(*second_session);
                        let session=if *second_session {"second"} else {"first"};
                        let (writer,mut reader)=tokio::io::duplex(16_384);
                        let reader=if *broken {drop(reader);None} else {Some(tokio::spawn(async move {let mut bytes=vec![];reader.read_to_end(&mut bytes).await.unwrap();bytes}))};
                        let owner=runtime.clone();
                        let task=tokio::spawn(async move {owner.invoke_headless_json(input(session),CancellationToken::new(),writer).await});
                        deadline(model.entered.notified()).await;
                        starts+=1;
                        let text=if *cancel {
                            assert!(runtime.cancel(session.into()).unwrap());
                            "Execution cancelled. Any dispatched mutation remains subject to verification."
                        } else {model.release.notify_one();"answer"};
                        let outcome=deadline(task).await.unwrap();
                        if *broken {assert!(matches!(outcome,Err(Error::Io(_))),"step {step}: {outcome:?}");}
                        else {
                            let bytes=deadline(reader.unwrap()).await.unwrap();
                            let records:Vec<Value>=bytes.split(|b|*b==b'\n').filter(|line|!line.is_empty()).map(|line|serde_json::from_slice(line).unwrap()).collect();
                            assert_eq!(outcome.unwrap(),if *cancel {Termination::Cancelled} else {Termination::FinalResponse});
                            assert_eq!(records.first().unwrap()["type"],"session");
                            assert_eq!(records.first().unwrap()["sessionId"],session);
                            let content:Vec<_>=records.iter().filter(|r|r["type"]=="text").collect();
                            assert_eq!(content,vec![&json!({"type":"text","text":text})],"old history or previews at {step}");
                            assert_eq!(records.iter().filter(|r|r["type"]=="final").count(),1);
                            assert_eq!(records.last().unwrap(),&json!({"type":"final","text":text}));
                            assert!(!String::from_utf8(bytes).unwrap().contains("秘密"));
                        }
                        expected[index].extend([("user".into(),"hello".into()),("assistant".into(),text.into())]);
                        assert!(!runtime.cancel(session.into()).unwrap());
                    }
                }
                for i in 0..2 {
                    let cp=store.load(&keys[i]).await.unwrap();
                    if let Some(cp)=cp {
                        let validated:Checkpoint=serde_json::from_value(serde_json::to_value(&cp).unwrap()).unwrap();
                        assert_eq!(validated,cp);
                        let actual:Vec<_>=cp.messages.iter().map(|m|match m.as_ref() {
                            MessageData::User{text}=>("user".to_owned(),text.clone()),
                            MessageData::Assistant{text,calls,reasoning,..}=>{assert!(calls.is_empty());assert!(reasoning.is_none());("assistant".into(),text.clone())},
                            _=>panic!("unexpected message at step {step}"),
                        }).collect();
                        assert_eq!(actual,expected[i],"step {step}, command {command:?}");
                        assert!(cp.pending.is_empty());
                        snapshots.push((keys[i].clone(),cp.revision,cp));
                    } else {assert!(expected[i].is_empty());}
                }
                for (key,revision,snapshot) in &snapshots {assert_eq!(&store.load_revision(key,*revision).await.unwrap(),snapshot,"immutable revision at {step}");}
                assert_eq!(model.calls.load(Ordering::SeqCst),starts);
            }
        });
    }
}

#[derive(Default)]
struct CommittedModel;
#[async_trait]
impl Model for CommittedModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let summary = request.system.starts_with("Summarize conversation DATA.");
        ModelResponse::try_new(ModelResponseData {
            text: if summary {
                "summary-only"
            } else {
                "settled answer"
            }
            .into(),
            reasoning: Some(ModelReasoning::try_new(ModelReasoningData {
                text: "settled reasoning".into(),
            })?),
            ..Default::default()
        })
    }
}
#[tokio::test]
async fn headless_history_rewrites_do_not_replay_old_messages_or_summary() {
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(Arc::new(CommittedModel), store.clone());
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "compact".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    let mut rewritten = false;
    let mut last_len = 0;
    for _ in 0..18 {
        let mut bytes = vec![];
        assert_eq!(
            runtime
                .invoke_headless_json(input("compact"), CancellationToken::new(), &mut bytes)
                .await
                .unwrap(),
            Termination::FinalResponse
        );
        let records: Vec<Value> = bytes
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty())
            .map(|s| serde_json::from_slice(s).unwrap())
            .collect();
        let blocks: Vec<_> = records
            .iter()
            .filter(|r| r["type"] == "text" || r["type"] == "thinking")
            .collect();
        assert_eq!(
            blocks,
            vec![
                &json!({"type":"thinking","text":"settled reasoning"}),
                &json!({"type":"text","text":"settled answer"})
            ]
        );
        assert!(!String::from_utf8(bytes).unwrap().contains("summary-only"));
        let cp = store.load(&key).await.unwrap().unwrap();
        rewritten |= cp.messages.len() < last_len;
        last_len = cp.messages.len();
    }
    assert!(rewritten, "fixture did not exercise compaction");
}

#[derive(Default)]
struct PartialFailure {
    bytes: Vec<u8>,
    writes: usize,
}
impl tokio::io::AsyncWrite for PartialFailure {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.writes += 1;
        match self.writes {
            1 => {
                self.bytes.extend_from_slice(&bytes[..5]);
                std::task::Poll::Ready(Ok(5))
            }
            2 => std::task::Poll::Ready(Err(std::io::Error::other("transient output failure"))),
            _ => {
                self.bytes.extend_from_slice(bytes);
                std::task::Poll::Ready(Ok(bytes.len()))
            }
        }
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}
#[tokio::test]
async fn headless_partial_write_failure_never_appends_error_to_broken_json_line() {
    let runtime = runtime(Arc::new(CommittedModel), Arc::new(MemoryStore::default()));
    let mut writer = PartialFailure::default();
    assert!(matches!(
        runtime
            .invoke_headless_json(input("partial"), CancellationToken::new(), &mut writer)
            .await,
        Err(Error::Io(_))
    ));
    assert_eq!(writer.writes, 2);
    assert_eq!(writer.bytes.len(), 5);
    assert!(!runtime.cancel("partial".into()).unwrap());
}

#[derive(Default)]
struct UnavailableRevisions(MemoryStore);
#[async_trait]
impl CheckpointStore for UnavailableRevisions {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.0.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.0.load(key).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        self.0.save(key, expected, checkpoint).await
    }
    async fn load_revision(&self, _: &str, _: u64) -> Result<Checkpoint> {
        Err(std::io::Error::other("secret storage path").into())
    }
}
#[tokio::test]
async fn headless_checkpoint_io_failure_writes_error_on_healthy_output_after_settlement() {
    let store = Arc::new(UnavailableRevisions::default());
    let model = Arc::new(Gated::default());
    let runtime = runtime(model.clone(), store.clone());
    let mut bytes = vec![];
    let task = tokio::spawn(async move {
        let result = runtime
            .invoke_headless_json(
                input("missing-revision"),
                CancellationToken::new(),
                &mut bytes,
            )
            .await;
        (result, bytes)
    });
    deadline(model.entered.notified()).await;
    model.release.notify_one();
    let (result, bytes) = deadline(task).await.unwrap();
    assert!(matches!(result, Err(Error::Io(_))));
    let records: Vec<Value> = bytes
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_slice(s).unwrap())
        .collect();
    assert_eq!(
        records.last().unwrap(),
        &json!({"type":"error","code":"io_error"})
    );
    assert!(!records.iter().any(|r| r["type"] == "final"));
    assert!(!String::from_utf8(bytes).unwrap().contains("secret"));
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "missing-revision".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    assert!(
        matches!((store.load(&key).await.unwrap().unwrap().messages.last().unwrap()).as_ref(),MessageData::Assistant{text,..} if text=="answer")
    );
}

#[derive(Default)]
struct FailedAnswerSave {
    inner: MemoryStore,
    saves: AtomicUsize,
}
#[async_trait]
impl CheckpointStore for FailedAnswerSave {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.inner.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.inner.load(key).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.inner.load_revision(key, revision).await
    }
    async fn save(&self, key: &str, expected: u64, cp: &Checkpoint) -> Result<u64> {
        if self.saves.fetch_add(1, Ordering::SeqCst) == 2 {
            return Err(Error::Adapter("secret storage failure".into()));
        }
        self.inner.save(key, expected, cp).await
    }
}
#[tokio::test]
async fn headless_failed_answer_save_balances_statuses_before_the_redacted_error() {
    let store = Arc::new(FailedAnswerSave::default());
    let runtime = runtime(Arc::new(CommittedModel), store.clone());
    let mut bytes = vec![];
    assert!(matches!(
        runtime
            .invoke_headless_json(input("failed-answer"), CancellationToken::new(), &mut bytes)
            .await,
        Err(Error::Adapter(_))
    ));
    let records: Vec<Value> = bytes
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_slice(s).unwrap())
        .collect();
    assert_eq!(records.first().unwrap()["type"], "session");
    assert_eq!(
        records.last().unwrap(),
        &json!({"type":"error","code":"runtime_error"})
    );
    let statuses: Vec<_> = records.iter().filter(|r| r["type"] == "status").collect();
    assert_eq!(statuses.len(), 6);
    assert_eq!(statuses[0]["phase"], "checkpoint_committed");
    assert_eq!(statuses[0]["revision"], 1);
    assert_eq!(
        statuses[1],
        &json!({"type":"status","phase":"turn_start","turn":1})
    );
    assert_eq!(
        statuses[2],
        &json!({"type":"status","phase":"checkpoint_committed","revision":2})
    );
    assert_eq!(
        statuses[3],
        &json!({"type":"status","phase":"step_start","turn":1,"step":1})
    );
    assert_eq!(
        statuses[4],
        &json!({"type":"status","phase":"step_end","turn":1,"step":1})
    );
    assert_eq!(
        statuses[5],
        &json!({"type":"status","phase":"turn_end","turn":1,"reason":"fatal_error"})
    );
    assert!(
        !records
            .iter()
            .any(|r| matches!(r["type"].as_str(), Some("text" | "thinking" | "final")))
    );
    assert!(!String::from_utf8(bytes).unwrap().contains("secret"));
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "failed-answer".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    let cp = store.load(&key).await.unwrap().unwrap();
    assert_eq!(cp.revision, 2);
    assert_eq!(
        cp.messages,
        vec![
            Message::try_new(MessageData::User {
                text: "hello".into()
            })
            .expect("valid message")
        ]
    );
}
