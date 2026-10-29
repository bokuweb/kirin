use super::*;

#[tokio::test]
async fn json_lines_flushes_live_events_and_finishes_with_one_result() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let model = Arc::new(Gated::default());
    let runtime = runtime(model.clone(), Arc::new(MemoryStore::default()));
    let (writer, reader) = tokio::io::duplex(4096);
    // A buffered writer makes explicit per-record flush observable.
    let writer = tokio::io::BufWriter::with_capacity(16_384, writer);
    let task = tokio::spawn(async move {
        runtime
            .invoke_json_lines(input("json-lines"), CancellationToken::new(), writer)
            .await
    });
    let mut lines = BufReader::new(reader).lines();
    deadline(model.entered.notified()).await;
    let mut previews = vec![];
    while previews.len() < 2 {
        let value: Value =
            serde_json::from_str(&deadline(lines.next_line()).await.unwrap().unwrap()).unwrap();
        assert_eq!(value["type"], "event");
        if let Some(text) = value["event"]["model_delta"]["text"].as_str() {
            previews.push(text.to_owned());
        }
    }
    assert_eq!(previews, ["計画\n秘密", "本文\n続き"]);
    model.release.notify_one();
    let mut terminal = false;
    while let Some(line) = deadline(lines.next_line()).await.unwrap() {
        assert!(!terminal, "records after result");
        let value: Value = serde_json::from_str(&line).unwrap();
        if value["type"] == "result" {
            let result: RunResult = serde_json::from_value(value["result"].clone()).unwrap();
            assert_eq!(result.output, "answer");
            terminal = true;
        } else {
            assert_eq!(value["type"], "event");
        }
    }
    assert!(terminal);
    deadline(task).await.unwrap().unwrap();
}

#[tokio::test]
async fn json_lines_output_failure_retains_ownership_until_durable_completion() {
    let model = Arc::new(Gated::default());
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model.clone(), store.clone());
    let (writer, reader) = tokio::io::duplex(1);
    drop(reader);
    let owner = runtime.clone();
    let mut task = tokio::spawn(async move {
        owner
            .invoke_json_lines(input("pipe"), CancellationToken::new(), writer)
            .await
    });
    deadline(model.entered.notified()).await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), &mut task)
            .await
            .is_err()
    );
    assert!(matches!(
        runtime.try_stream(input("pipe"), CancellationToken::new()),
        Err(Error::Conflict)
    ));
    model.release.notify_one();
    assert!(matches!(deadline(task).await.unwrap(), Err(Error::Io(_))));
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "pipe".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    let cp = store.load(&key).await.unwrap().unwrap();
    assert!(
        matches!((cp.messages.last().unwrap()).as_ref(),MessageData::Assistant{text,..} if text=="answer")
    );
    assert!(!runtime.cancel("pipe".into()).unwrap());
}

#[tokio::test]
async fn json_lines_overflow_reports_error_but_waits_for_completion() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let model = Arc::new(Burst {
        count: 65,
        size: 1,
        entered: Notify::new(),
        release: Notify::new(),
    });
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model.clone(), store.clone());
    let (writer, reader) = tokio::io::duplex(4096);
    let mut task = tokio::spawn(async move {
        runtime
            .invoke_json_lines(input("lag"), CancellationToken::new(), writer)
            .await
    });
    let mut lines = BufReader::new(reader).lines();
    deadline(model.entered.notified()).await;
    let mut errors = 0;
    loop {
        let value: Value =
            serde_json::from_str(&deadline(lines.next_line()).await.unwrap().unwrap()).unwrap();
        if value["type"] == "error" {
            assert_eq!(value["code"], "event_lagged");
            errors += 1;
            break;
        }
        assert_eq!(value["type"], "event");
    }
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(10), &mut task)
            .await
            .is_err()
    );
    model.release.notify_one();
    assert!(matches!(
        deadline(task).await.unwrap(),
        Err(Error::Adapter(_))
    ));
    assert_eq!(errors, 1);
    assert!(deadline(lines.next_line()).await.unwrap().is_none());
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "lag".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    assert!(
        matches!((store.load(&key).await.unwrap().unwrap().messages.last().unwrap()).as_ref(),MessageData::Assistant{text,..} if text=="answer")
    );
}

#[tokio::test]
async fn json_lines_redacts_runtime_errors_and_rejects_before_output() {
    use tokio::io::AsyncReadExt;
    for valid in [false, true] {
        let runtime = runtime(Arc::new(Gated::default()), Arc::new(FailedStore));
        let (writer, mut reader) = tokio::io::duplex(4096);
        let task = tokio::spawn(async move {
            runtime
                .invoke_json_lines(
                    input(if valid { "error" } else { "" }),
                    CancellationToken::new(),
                    writer,
                )
                .await
        });
        let mut bytes = vec![];
        deadline(reader.read_to_end(&mut bytes)).await.unwrap();
        assert!(deadline(task).await.unwrap().is_err());
        if valid {
            assert_eq!(bytes, b"{\"type\":\"error\",\"code\":\"runtime_error\"}\n");
        } else {
            assert!(bytes.is_empty());
        }
    }
}

struct FailingOutput {
    on_flush: bool,
}
impl tokio::io::AsyncWrite for FailingOutput {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Ready(
            if !self.on_flush && bytes.starts_with(b"{\"type\":\"result\"") {
                Err(std::io::Error::other("terminal write failed"))
            } else {
                Ok(bytes.len())
            },
        )
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(if self.on_flush {
            Err(std::io::Error::other("flush failed"))
        } else {
            Ok(())
        })
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}
#[tokio::test]
async fn json_lines_flush_and_terminal_write_failures_are_returned_after_commit() {
    for on_flush in [true, false] {
        let model = Arc::new(Gated::default());
        model.release.notify_one();
        let store = Arc::new(MemoryStore::default());
        let runtime = runtime(model, store.clone());
        let result = deadline(runtime.invoke_json_lines(
            input("write-failed"),
            CancellationToken::new(),
            FailingOutput { on_flush },
        ))
        .await;
        assert!(matches!(result, Err(Error::Io(_))));
        let key = Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: "write-failed".into(),
        })
        .unwrap()
        .key()
        .unwrap();
        assert!(
            matches!((store.load(&key).await.unwrap().unwrap().messages.last().unwrap()).as_ref(),MessageData::Assistant{text,..} if text=="answer")
        );
        assert!(!runtime.cancel("write-failed".into()).unwrap());
    }
}

#[derive(Clone, Debug)]
enum JsonLineCommand {
    Run {
        second_session: bool,
        cancel: bool,
        broken: bool,
    },
    Reject,
}
fn json_line_commands() -> impl Strategy<Value = Vec<JsonLineCommand>> {
    prop::collection::vec(
        prop_oneof![
            4 => (any::<bool>(),any::<bool>(),any::<bool>()).prop_map(|(second_session,cancel,broken)|JsonLineCommand::Run {second_session,cancel,broken}),
            1 => Just(JsonLineCommand::Reject),
        ],
        1..9,
    )
}
proptest! {
    #![proptest_config(ProptestConfig {cases:32,..ProptestConfig::default()})]
    #[test]
    fn json_line_histories_keep_durable_state_across_delivery_failure_and_cancellation(commands in json_line_commands()) {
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
                    JsonLineCommand::Reject => {
                        let mut bytes=vec![];
                        assert!(matches!(runtime.invoke_json_lines(input(""),CancellationToken::new(),&mut bytes).await,Err(Error::Invalid(_))),"step {step}");
                        assert!(bytes.is_empty());
                        for i in 0..2 {assert_eq!(before[i],store.load(&keys[i]).await.unwrap(),"rejection changed state at {step}");}
                    }
                    JsonLineCommand::Run {second_session,cancel,broken} => {
                        let index=usize::from(*second_session);
                        let session=if *second_session {"second"} else {"first"};
                        let (writer,mut reader)=tokio::io::duplex(16_384);
                        let reader=if *broken {drop(reader);None} else {Some(tokio::spawn(async move {let mut bytes=vec![];reader.read_to_end(&mut bytes).await.unwrap();bytes}))};
                        let owner=runtime.clone();
                        let task=tokio::spawn(async move {owner.invoke_json_lines(input(session),CancellationToken::new(),writer).await});
                        deadline(model.entered.notified()).await;
                        starts+=1;
                        let text=if *cancel {
                            assert!(runtime.cancel(session.into()).unwrap());
                            "Execution cancelled. Any dispatched mutation remains subject to verification."
                        } else {model.release.notify_one();"answer"};
                        let outcome=deadline(task).await.unwrap();
                        if *broken {assert!(matches!(outcome,Err(Error::Io(_))),"step {step}: {outcome:?}");}
                        else {
                            outcome.unwrap();
                            let bytes=deadline(reader.unwrap()).await.unwrap();
                            let records:Vec<Value>=bytes.split(|b|*b==b'\n').filter(|line|!line.is_empty()).map(|line|serde_json::from_slice(line).unwrap()).collect();
                            assert_eq!(records.iter().filter(|r|r["type"]=="result").count(),1);
                            for record in &records[..records.len()-1] {assert_eq!(record["type"],"event");let _:Event=serde_json::from_value(record["event"].clone()).unwrap();}
                            let last=records.last().unwrap();
                            assert_eq!(last["type"],"result");
                            let result:RunResult=serde_json::from_value(last["result"].clone()).unwrap();
                            assert_eq!(result.output,text,"step {step}");
                            assert_eq!(result.termination,if *cancel {Termination::Cancelled} else {Termination::FinalResponse});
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
