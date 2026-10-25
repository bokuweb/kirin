use kirin_core::*;
use kirin_program::*;
use kirin_program_store::*;
use proptest::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;

fn context() -> ProgramJournalContext {
    ProgramJournalContext::try_new(ProgramJournalContextData {
        root_call_id: None,
        parent: None,
    })
    .unwrap()
}
fn raw_record(sequence: usize, value: u8) -> ProgramDispatchRecordData {
    ProgramDispatchRecordData {
        sequence,
        call: ToolCall::try_call(&format!("call-{sequence}"), "read", json!({"n":value})).unwrap(),
        outcome: ProgramDispatchOutcomeData::Result(ToolResult::text(value.to_string())),
    }
}
fn record(sequence: usize, value: u8) -> ProgramDispatchRecord {
    ProgramDispatchRecord::try_new(raw_record(sequence, value)).unwrap()
}
#[tokio::test]
async fn persists_open_and_closed_runs_across_restart_and_replays_idempotently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("programs.sqlite");
    let store = SqliteProgramJournal::try_new(&path).unwrap();
    let log = store.open(&context()).await.unwrap();
    log.append(&record(2, 2)).await.unwrap();
    assert!(matches!(
        log.finish(ProgramJournalStatus::Completed, 2).await,
        Err(Error::Conflict)
    ));
    let other = SqliteProgramJournal::try_new(&path).unwrap();
    let open = other.load(1).await.unwrap().unwrap();
    assert_eq!(open.status(), None);
    assert_eq!(open.records()[0].data().sequence, 2);
    log.append(&record(1, 1)).await.unwrap();
    log.append(&record(1, 1)).await.unwrap();
    assert!(matches!(
        log.append(&record(1, 3)).await,
        Err(Error::Conflict)
    ));
    log.finish(ProgramJournalStatus::Completed, 2)
        .await
        .unwrap();
    log.finish(ProgramJournalStatus::Completed, 2)
        .await
        .unwrap();
    assert!(matches!(
        log.finish(ProgramJournalStatus::Failed, 2).await,
        Err(Error::Conflict)
    ));
    log.append(&record(1, 1)).await.unwrap();
    assert!(matches!(
        log.append(&record(3, 3)).await,
        Err(Error::Conflict)
    ));
    drop(log);
    drop(store);
    drop(other);
    let store = SqliteProgramJournal::try_new(&path).unwrap();
    let saved = store.load(1).await.unwrap().unwrap();
    assert_eq!(saved.id(), 1);
    assert_eq!(saved.status(), Some(ProgramJournalStatus::Completed));
    assert_eq!(
        saved
            .records()
            .iter()
            .map(|r| r.data().sequence)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    store
        .open(&context())
        .await
        .unwrap()
        .finish(ProgramJournalStatus::Cancelled, 0)
        .await
        .unwrap();
    assert_eq!(store.run_ids(0, 1).await.unwrap(), vec![1]);
    assert_eq!(store.run_ids(1, 1).await.unwrap(), vec![2]);
    assert!(store.run_ids(0, 0).await.is_err());
    assert!(store.load(0).await.is_err());
}
#[tokio::test]
async fn independent_connections_racing_conflicting_records_have_one_winner() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("programs.sqlite");
    let a = SqliteProgramJournal::try_new(&path).unwrap();
    let b = SqliteProgramJournal::try_new(&path).unwrap();
    let run = a.open(&context()).await.unwrap();
    // Obtain a second connection's handle to this open run without making it
    // resumable as tool effects. Only explicit journal records can be retried.
    let other = b.try_run_writer(1).await.unwrap();
    let first = record(1, 1);
    let second = record(1, 2);
    let (x, y) = tokio::join!(run.append(&first), other.append(&second));
    assert_eq!(usize::from(x.is_ok()) + usize::from(y.is_ok()), 1);
    assert!(matches!(x, Ok(()) | Err(Error::Conflict)));
    assert!(matches!(y, Ok(()) | Err(Error::Conflict)));
    run.finish(ProgramJournalStatus::Completed, 1)
        .await
        .unwrap();
    assert_eq!(a.load(1).await.unwrap().unwrap().records().len(), 1);
}

#[derive(Clone, Debug)]
enum Command {
    Append { sequence: usize, value: u8 },
    Finish { completed: bool, count: usize },
    Reopen,
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn persisted_histories(commands in prop::collection::vec(prop_oneof![
        6 => (prop_oneof![6 => 1usize..=6, 1 => Just(0), 1 => Just(4097)], 0u8..=3).prop_map(|(sequence,value)| Command::Append { sequence,value }),
        2 => (any::<bool>(),prop_oneof![6 => 0usize..=6, 1 => Just(4097)]).prop_map(|(completed,count)| Command::Finish { completed,count }),
        1 => Just(Command::Reopen),
    ],1..=40)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("journal.sqlite");
            let mut store = SqliteProgramJournal::try_new(&path).unwrap();
            let mut log = store.open(&context()).await.unwrap();
            let mut model = BTreeMap::new();
            let mut status = None;
            for (step, command) in commands.iter().enumerate() {
                match command {
                    Command::Append { sequence,value } => {
                        let valid = (1..=4096).contains(sequence);
                        let allowed = valid && model.get(sequence).map_or(status.is_none(), |old|old==value);
                        let result = match ProgramDispatchRecord::try_new(raw_record(*sequence,*value)) {
                            Ok(record)=>log.append(&record).await,
                            Err(error)=>Err(error),
                        };
                        assert_eq!(result.is_ok(),allowed,"{step}: {command:?}, {model:?}, {status:?}");
                        if allowed { model.insert(*sequence,*value); }
                        else if valid { assert!(matches!(result,Err(Error::Conflict)),"{step}: {command:?}: {result:?}"); }
                        else { assert!(matches!(result,Err(Error::Invalid(_))),"{step}: {command:?}: {result:?}"); }
                    }
                    Command::Finish { completed,count } => {
                        let requested = if *completed { ProgramJournalStatus::Completed } else { ProgramJournalStatus::Failed };
                        let dense = *count<=4096 && model.len()==*count && (1..=*count).all(|n| model.contains_key(&n));
                        let allowed = dense && status.is_none_or(|old|old==requested);
                        let result=log.finish(requested,*count).await;
                        assert_eq!(result.is_ok(),allowed,"{step}: {command:?}, {model:?}, {status:?}");
                        if allowed { status=Some(requested); }
                        else if *count<=4096 { assert!(matches!(result,Err(Error::Conflict)),"{step}: {command:?}: {result:?}"); }
                        else { assert!(matches!(result,Err(Error::Invalid(_))),"{step}: {command:?}: {result:?}"); }
                    }
                    Command::Reopen => {
                        drop(log); drop(store);
                        store=SqliteProgramJournal::try_new(&path).unwrap();
                        log=store.try_run_writer(1).await.unwrap();
                    }
                }
                let actual=store.load(1).await.unwrap().unwrap();
                assert_eq!(actual.status(),status,"{step}: {command:?}");
                let values=actual.records().iter().map(|r| (r.data().sequence,r.data().call.arguments["n"].as_u64().unwrap() as u8)).collect::<BTreeMap<_,_>>();
                assert_eq!(values,model,"{step}: {command:?}");
                assert_eq!(store.run_ids(0,100).await.unwrap(),vec![1],"{step}: {command:?}");
            }
        });
    }
}
