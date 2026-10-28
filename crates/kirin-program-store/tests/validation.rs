use kirin_core::*;
use kirin_program::*;
use kirin_program_store::*;
use serde_json::json;
fn context() -> ProgramJournalContext {
    ProgramJournalContext::try_new(ProgramJournalContextData {
        root_call_id: None,
        parent: None,
    })
    .unwrap()
}
fn data(sequence: usize, id: &str) -> ProgramDispatchRecordData {
    ProgramDispatchRecordData {
        sequence,
        call: ToolCall::try_call(id, "read", json!({})).unwrap(),
        outcome: ProgramDispatchOutcomeData::Result(ToolResult::text("ok")),
    }
}
#[test]
fn checked_records_and_deserialization_reject_invalid_inputs() {
    for sequence in [0, 4097, usize::MAX] {
        let raw = data(sequence, "call");
        assert!(ProgramDispatchRecord::try_new(raw.clone()).is_err());
        assert!(
            serde_json::from_value::<ProgramDispatchRecord>(serde_json::to_value(raw).unwrap())
                .is_err()
        );
    }
    for (cause, presentation) in [(" ", None), ("private", Some(ToolResult::text("success")))] {
        let mut raw = data(1, "call");
        raw.outcome = ProgramDispatchOutcomeData::Failure {
            cause: cause.into(),
            presentation,
        };
        assert!(ProgramDispatchRecord::try_new(raw.clone()).is_err());
        assert!(
            serde_json::from_value::<ProgramDispatchRecord>(serde_json::to_value(raw).unwrap())
                .is_err()
        );
    }
    assert!(
        ProgramJournalContext::try_new(ProgramJournalContextData {
            root_call_id: Some("root".into()),
            parent: None
        })
        .is_err()
    );
    assert!(
        serde_json::from_value::<ProgramJournalContext>(
            json!({"root_call_id":null,"parent":null,"unknown":true})
        )
        .is_err()
    );
    for records in [
        vec![data(2, "b"), data(1, "a")],
        vec![data(1, "a"), data(2, "a")],
        vec![data(1, "a"), data(3, "c")],
    ] {
        let records = records
            .into_iter()
            .map(|r| ProgramDispatchRecord::try_new(r).unwrap())
            .collect();
        assert!(
            StoredProgramRun::try_new(1, context(), Some(ProgramJournalStatus::Completed), records)
                .is_err()
        );
    }
    assert!(StoredProgramRun::try_new(0, context(), None, vec![]).is_err());
}
#[tokio::test]
async fn duplicate_call_identity_is_rejected_and_corruption_is_never_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.sqlite");
    let store = SqliteProgramJournal::try_new(&path).unwrap();
    let run = store.open(&context()).await.unwrap();
    run.append(&ProgramDispatchRecord::try_new(data(1, "same")).unwrap())
        .await
        .unwrap();
    assert!(matches!(
        run.append(&ProgramDispatchRecord::try_new(data(2, "same")).unwrap())
            .await,
        Err(Error::Conflict)
    ));
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE program_dispatches SET payload='{}'", [])
        .unwrap();
    assert!(matches!(store.load(1).await, Err(Error::Integrity)));
    assert!(matches!(
        store.try_run_writer(1).await,
        Err(Error::Integrity)
    ));
    assert!(matches!(
        run.finish(ProgramJournalStatus::Completed, 1).await,
        Err(Error::Integrity)
    ));
}
#[tokio::test]
async fn checked_private_failures_roundtrip_with_public_presentation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.sqlite");
    let store = SqliteProgramJournal::try_new(&path).unwrap();
    let run = store.open(&context()).await.unwrap();
    let mut raw = data(1, "call");
    raw.outcome = ProgramDispatchOutcomeData::Failure {
        cause: "PRIVATE CAUSE".into(),
        presentation: Some(ToolResult::error("safe public error")),
    };
    let record = ProgramDispatchRecord::try_new(raw).unwrap();
    run.append(&record).await.unwrap();
    run.finish(ProgramJournalStatus::Failed, 1).await.unwrap();
    drop(run);
    drop(store);
    let store = SqliteProgramJournal::try_new(&path).unwrap();
    let saved = store.load(1).await.unwrap().unwrap();
    match &saved.records()[0].data().outcome {
        ProgramDispatchOutcomeData::Failure {
            cause,
            presentation,
        } => {
            assert_eq!(cause, "PRIVATE CAUSE");
            assert_eq!(
                presentation.as_ref().unwrap().text_content(),
                "safe public error"
            );
        }
        _ => panic!("missing failure"),
    }
}
#[test]
fn database_rejects_partial_terminal_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.sqlite");
    drop(SqliteProgramJournal::try_new(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    for (status, count) in [
        (Some("completed"), None),
        (None, Some(0)),
        (Some("unknown"), None),
        (Some("completed"), Some(-1)),
        (Some("completed"), Some(4097)),
    ] {
        assert!(
            db.execute(
                "INSERT INTO program_runs(context,digest,status,dispatches) VALUES('{}','digest',?1,?2)",
                rusqlite::params![status, count],
            )
            .is_err(),
            "accepted partial or invalid terminal metadata: {status:?}, {count:?}"
        );
    }
    let count: i64 = db
        .query_row("SELECT count(*) FROM program_runs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
}
#[test]
fn unrelated_databases_and_altered_schemas_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.sqlite");
    assert!(SqliteProgramJournal::try_new("relative.sqlite").is_err());
    drop(SqliteProgramJournal::try_new(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE unrelated(value TEXT)")
        .unwrap();
    assert!(matches!(
        SqliteProgramJournal::try_new(&path),
        Err(Error::Integrity)
    ));
    db.execute_batch("DROP TABLE unrelated; PRAGMA user_version=3")
        .unwrap();
    assert!(matches!(
        SqliteProgramJournal::try_new(&path),
        Err(Error::Integrity)
    ));
}
#[cfg(unix)]
#[test]
fn linked_parent_directories_preserve_private_file_validation() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let alias = dir.path().join("alias");
    symlink(&real, &alias).unwrap();
    let path = alias.join("log.sqlite");
    drop(SqliteProgramJournal::try_new(&path).unwrap());
    drop(SqliteProgramJournal::try_new(real.join("log.sqlite")).unwrap());
    let link = alias.join("link.sqlite");
    symlink(real.join("log.sqlite"), &link).unwrap();
    assert!(matches!(
        SqliteProgramJournal::try_new(link),
        Err(Error::Invalid(_))
    ));
}
#[cfg(unix)]
#[test]
fn private_files_are_required_and_symlinks_are_rejected() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.sqlite");
    drop(SqliteProgramJournal::try_new(&path).unwrap());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let link = dir.path().join("link.sqlite");
    symlink(&path, &link).unwrap();
    assert!(SqliteProgramJournal::try_new(&link).is_err());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(SqliteProgramJournal::try_new(&path).is_err());
}

#[test]
fn checked_starts_and_snapshots_reject_invalid_correlations() {
    for sequence in [0, 4097, usize::MAX] {
        let raw = ProgramDispatchStartData {
            sequence,
            call: data(1, "a").call,
        };
        assert!(ProgramDispatchStart::try_new(raw.clone()).is_err());
        assert!(
            serde_json::from_value::<ProgramDispatchStart>(serde_json::to_value(raw).unwrap())
                .is_err()
        );
    }
    assert!(
        serde_json::from_value::<ProgramDispatchStart>(
            json!({"sequence":1,"call":data(1,"a").call,"unknown":true})
        )
        .is_err()
    );
    let start = |seq, id| {
        ProgramDispatchStart::try_new(ProgramDispatchStartData {
            sequence: seq,
            call: data(seq, id).call,
        })
        .unwrap()
    };
    for starts in [vec![start(2, "b")], vec![start(1, "a"), start(2, "a")]] {
        assert!(StoredProgramRun::try_new_with_starts(1, context(), None, vec![], starts).is_err());
    }
    assert!(
        StoredProgramRun::try_new_with_starts(
            1,
            context(),
            Some(ProgramJournalStatus::Completed),
            vec![],
            vec![start(1, "a")]
        )
        .is_err()
    );
    for records in [vec![data(1, "different")], vec![data(2, "a")]] {
        let records = records
            .into_iter()
            .map(|r| ProgramDispatchRecord::try_new(r).unwrap())
            .collect();
        assert!(
            StoredProgramRun::try_new_with_starts(1, context(), None, records, vec![start(1, "a")])
                .is_err()
        );
    }
}
#[tokio::test]
async fn corrupt_start_records_block_reads_and_all_further_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("log.sqlite");
    let store = SqliteProgramJournal::try_new(&path).unwrap();
    let run = store.open(&context()).await.unwrap();
    let first = ProgramDispatchStart::try_new(ProgramDispatchStartData {
        sequence: 1,
        call: data(1, "a").call,
    })
    .unwrap();
    run.start(&first).await.unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE program_starts SET payload='{}'", [])
        .unwrap();
    assert!(matches!(store.load(1).await, Err(Error::Integrity)));
    assert!(matches!(
        store.try_run_writer(1).await,
        Err(Error::Integrity)
    ));
    assert!(matches!(run.start(&first).await, Err(Error::Integrity)));
    assert!(matches!(
        run.append(&ProgramDispatchRecord::try_new(data(1, "a")).unwrap())
            .await,
        Err(Error::Integrity)
    ));
    assert!(matches!(
        run.finish(ProgramJournalStatus::Completed, 0).await,
        Err(Error::Integrity)
    ));
}
