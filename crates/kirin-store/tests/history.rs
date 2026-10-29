use kirin_core::*;
use kirin_store::{FileStore, FileStoreReader};

fn scope(id: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "history".into(),
        tenant: "workspace".into(),
        session: id.into(),
    })
    .unwrap()
}
fn query(id: &str, limit: usize) -> SessionHistoryQuery {
    SessionHistoryQuery::try_new(SessionHistoryQueryData {
        scope: scope(id),
        from_revision: 1,
        through_revision: None,
        limit,
        cursor: None,
    })
    .unwrap()
}
async fn save(store: &FileStore, id: &str, expected: u64, text: &str) {
    store
        .save(
            &scope(id).key().unwrap(),
            expected,
            &Checkpoint::try_new(CheckpointData {
                session_scope: Some(scope(id)),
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
async fn page(reader: &FileStoreReader, query: &SessionHistoryQuery) -> SessionHistoryPage {
    reader.history(query).await.unwrap().unwrap()
}

#[tokio::test]
async fn historical_pages_fix_a_cut_across_updates_restart_and_writer_lease() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    for (rev, text) in ["before compaction", "summary", "latest"]
        .into_iter()
        .enumerate()
    {
        save(&store, "s", rev as u64, text).await;
    }
    let _lease = store.acquire(&scope("s").key().unwrap()).await.unwrap();
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let mut q = query("s", 1);
    let first = page(&reader, &q).await;
    assert_eq!(first.cut.through_revision, 3);
    assert_eq!(first.snapshots[0].checkpoint.revision, 1);
    assert_eq!(
        first.snapshots[0].checkpoint.messages,
        vec![
            Message::try_new(MessageData::User {
                text: "before compaction".into()
            })
            .expect("valid message")
        ]
    );
    save(&store, "s", 3, "newly appended").await;
    save(&store, "other", 0, "unrelated").await;
    std::fs::write(
        store.revision_path(&scope("other").key().unwrap(), 1),
        b"broken",
    )
    .unwrap();
    q = SessionHistoryQuery::try_new(SessionHistoryQueryData {
        cursor: first.next_cursor.clone(),
        ..q.to_data()
    })
    .unwrap();
    let reopened = FileStoreReader::try_new(dir.path()).unwrap();
    let second = page(&reopened, &q).await;
    assert_eq!(second.cut, first.cut);
    assert_eq!(second.snapshots[0].checkpoint.revision, 2);
    q = SessionHistoryQuery::try_new(SessionHistoryQueryData {
        cursor: second.next_cursor.clone(),
        ..q.to_data()
    })
    .unwrap();
    let last = page(&reopened, &q).await;
    assert_eq!(last.snapshots[0].checkpoint.revision, 3);
    assert!(last.next_cursor.is_none());
    assert_eq!(page(&reader, &query("s", 100)).await.snapshots.len(), 4);
    let bounded = SessionHistoryQuery::try_new(SessionHistoryQueryData {
        from_revision: 2,
        through_revision: Some(2),
        ..query("s", 10).to_data()
    })
    .unwrap();
    let bounded = page(&reader, &bounded).await;
    assert_eq!(bounded.cut.through_revision, 2);
    assert_eq!(bounded.snapshots.len(), 1);
    assert!(bounded.next_cursor.is_none());
    let beyond = SessionHistoryQuery::try_new(SessionHistoryQueryData {
        from_revision: 9,
        ..query("s", 1).to_data()
    })
    .unwrap();
    assert!(page(&reader, &beyond).await.snapshots.is_empty());
    assert!(
        reader
            .history(&query("missing", 1))
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn invalid_queries_cuts_cursors_and_pages_fail_construction_and_deserialization() {
    let good = query("s", 2).to_data();
    for bad in [
        SessionHistoryQueryData {
            from_revision: 0,
            ..good.clone()
        },
        SessionHistoryQueryData {
            through_revision: Some(0),
            ..good.clone()
        },
        SessionHistoryQueryData {
            from_revision: 3,
            through_revision: Some(2),
            ..good.clone()
        },
        SessionHistoryQueryData {
            limit: 0,
            ..good.clone()
        },
        SessionHistoryQueryData {
            limit: 101,
            ..good.clone()
        },
    ] {
        assert!(SessionHistoryQuery::try_new(bad.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionHistoryQuery>(serde_json::to_value(bad).unwrap())
                .is_err()
        );
    }
    for bad in [
        SessionHistoryCutData {
            scope: scope("s"),
            through_revision: 0,
            digest: digest("cut"),
        },
        SessionHistoryCutData {
            scope: scope("s"),
            through_revision: 3,
            digest: "ABC".into(),
        },
    ] {
        assert!(SessionHistoryCut::try_new(bad.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionHistoryCut>(serde_json::to_value(bad).unwrap())
                .is_err()
        );
    }
    let cut = SessionHistoryCut::try_new(SessionHistoryCutData {
        scope: scope("s"),
        through_revision: 3,
        digest: digest("cut"),
    })
    .unwrap();
    for n in [0, 4] {
        let bad = SessionHistoryCursorData {
            request_digest: query("s", 2).request_digest(),
            cut: cut.clone(),
            next_revision: n,
        };
        assert!(SessionHistoryCursor::try_new(bad.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionHistoryCursor>(serde_json::to_value(bad).unwrap())
                .is_err()
        );
    }
    let cursor = SessionHistoryCursor::try_new(SessionHistoryCursorData {
        request_digest: query("s", 2).request_digest(),
        cut: cut.clone(),
        next_revision: 2,
    })
    .unwrap();
    for bad in [
        SessionHistoryQueryData {
            limit: 1,
            cursor: Some(cursor.clone()),
            ..good.clone()
        },
        SessionHistoryQueryData {
            scope: scope("other"),
            cursor: Some(cursor.clone()),
            ..good.clone()
        },
        SessionHistoryQueryData {
            from_revision: 2,
            cursor: Some(cursor.clone()),
            ..good.clone()
        },
        SessionHistoryQueryData {
            through_revision: Some(3),
            cursor: Some(cursor.clone()),
            ..good.clone()
        },
    ] {
        assert!(SessionHistoryQuery::try_new(bad.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionHistoryQuery>(serde_json::to_value(bad).unwrap())
                .is_err()
        );
    }
    let bad = SessionHistoryCursorData {
        request_digest: "A".repeat(64),
        cut: cut.clone(),
        next_revision: 1,
    };
    assert!(SessionHistoryCursor::try_new(bad.clone()).is_err());
    assert!(
        serde_json::from_value::<SessionHistoryCursor>(serde_json::to_value(bad).unwrap()).is_err()
    );
    let mut unknown = serde_json::to_value(&good).unwrap();
    unknown["unknown"] = serde_json::json!(true);
    assert!(serde_json::from_value::<SessionHistoryQuery>(unknown).is_err());
    let snapshot = |id: &str, rev| {
        SessionSnapshot::try_new(SessionSnapshotData {
            scope: scope(id),
            checkpoint: Checkpoint::try_new(CheckpointData {
                revision: rev,
                ..Default::default()
            })
            .unwrap(),
        })
        .unwrap()
    };
    for (from_revision, snapshots, next_cursor) in [
        (0, vec![], None),
        (1, vec![], None),
        (1, vec![snapshot("other", 1)], Some(cursor.clone())),
        (1, vec![snapshot("s", 2)], Some(cursor.clone())),
        (
            1,
            vec![snapshot("s", 1), snapshot("s", 1)],
            Some(cursor.clone()),
        ),
        (1, vec![snapshot("s", 1), snapshot("s", 3)], None),
        (1, vec![snapshot("s", 1)], None),
        (3, vec![snapshot("s", 3)], Some(cursor.clone())),
        (4, vec![], Some(cursor.clone())),
    ] {
        let bad = SessionHistoryPageData {
            cut: cut.clone(),
            from_revision,
            snapshots,
            next_cursor,
        };
        assert!(SessionHistoryPage::try_new(bad.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionHistoryPage>(serde_json::to_value(bad).unwrap())
                .is_err()
        );
    }
}

#[test]
fn page_validation_handles_counter_extremes_and_bounds_total_results() {
    let snapshot = |revision| {
        SessionSnapshot::try_new(SessionSnapshotData {
            scope: scope("s"),
            checkpoint: Checkpoint::try_new(CheckpointData {
                revision,
                ..Default::default()
            })
            .unwrap(),
        })
        .unwrap()
    };
    let cut = SessionHistoryCut::try_new(SessionHistoryCutData {
        scope: scope("s"),
        through_revision: u64::MAX,
        digest: digest("max"),
    })
    .unwrap();
    let final_page = SessionHistoryPage::try_new(SessionHistoryPageData {
        cut,
        from_revision: u64::MAX,
        snapshots: vec![snapshot(u64::MAX)],
        next_cursor: None,
    })
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<SessionHistoryPage>(&serde_json::to_vec(&final_page).unwrap())
            .unwrap(),
        final_page
    );
    let bad = SessionHistoryPageData {
        cut: SessionHistoryCut::try_new(SessionHistoryCutData {
            scope: scope("s"),
            through_revision: 101,
            digest: digest("large"),
        })
        .unwrap(),
        from_revision: 1,
        snapshots: (1..=101).map(snapshot).collect(),
        next_cursor: None,
    };
    assert!(SessionHistoryPage::try_new(bad.clone()).is_err());
    assert!(
        serde_json::from_value::<SessionHistoryPage>(serde_json::to_value(bad).unwrap()).is_err()
    );
}

#[tokio::test]
async fn corruption_missing_revisions_rewritten_cuts_and_limits_fail_without_partial_pages() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    for n in 0..3 {
        save(&store, "s", n, "history").await;
    }
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let first = page(&reader, &query("s", 1)).await;
    let q = SessionHistoryQuery::try_new(SessionHistoryQueryData {
        cursor: first.next_cursor.clone(),
        ..query("s", 1).to_data()
    })
    .unwrap();
    let key = scope("s").key().unwrap();
    let path = store.revision_path(&key, 2);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(matches!(reader.history(&q).await, Err(Error::Integrity)));
    std::fs::write(&path, b"corrupt").unwrap();
    assert!(matches!(reader.history(&q).await, Err(Error::Integrity)));
    std::fs::write(&path, &bytes).unwrap();
    assert!(matches!(
        FileStoreReader::try_with_limit(dir.path(), 1)
            .unwrap()
            .history(&q)
            .await,
        Err(Error::Invalid(_))
    ));
    save(&store, "s", 3, "new").await;
    let cut = store.revision_path(&key, 3);
    // A self-consistent JSON re-encoding still changes the captured byte digest.
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&cut).unwrap()).unwrap();
    std::fs::write(cut, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    assert!(matches!(reader.history(&q).await, Err(Error::Integrity)));
}

#[derive(Clone, Debug)]
enum Op {
    Save(String),
    Reject,
    Reopen,
}
fn op() -> impl proptest::strategy::Strategy<Value = Op> {
    use proptest::prelude::*;
    prop_oneof![
        "[a-z ]{0,30}".prop_map(Op::Save),
        Just(Op::Reject),
        Just(Op::Reopen)
    ]
}
fn tree(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    fn visit(
        root: &std::path::Path,
        here: &std::path::Path,
        out: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
    ) {
        for entry in std::fs::read_dir(here).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(root).unwrap().into(),
                    std::fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    visit(root, root, &mut out);
    out
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config { cases: 64, ..Default::default() })]
    #[test]
    fn saved_history_matches_an_independent_model_and_preserves_pinned_cuts(ops in proptest::collection::vec(op(), 1..=20)) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut store = FileStore::try_new(dir.path()).unwrap();
            // Writer admission creates its lock even when CAS is rejected.
            drop(store.acquire(&scope("s").key().unwrap()).await.unwrap());
            let mut model = Vec::new();
            let mut retained: Option<(SessionHistoryQuery, usize)> = None;
            for op in ops {
                match op {
                    Op::Save(text) => { save(&store, "s", model.len() as u64, &text).await; model.push(text); }
                    Op::Reject => {
                        let before = tree(dir.path());
                        let cp = Checkpoint::default();
                        assert!(matches!(store.save(&scope("s").key().unwrap(), model.len() as u64 + 1, &cp).await, Err(Error::Conflict)));
                        assert_eq!(before, tree(dir.path()));
                    }
                    Op::Reopen => store = FileStore::try_new(dir.path()).unwrap(),
                }
                let reader = FileStoreReader::try_new(dir.path()).unwrap();
                let before = tree(dir.path());
                if model.is_empty() { assert!(reader.history(&query("s", 2)).await.unwrap().is_none()); }
                else {
                    let first = page(&reader, &query("s", 2)).await;
                    assert_eq!(first.cut.through_revision, model.len() as u64);
                    if retained.is_none() && first.next_cursor.is_some() {
                        retained = Some((SessionHistoryQuery::try_new(SessionHistoryQueryData { cursor: first.next_cursor.clone(), ..query("s", 2).to_data() }).unwrap(), model.len()));
                    }
                    let mut q = query("s", 2);
                    let mut seen = Vec::new();
                    loop {
                        let p = page(&reader, &q).await;
                        for snapshot in &p.snapshots {
                            assert_eq!(snapshot.checkpoint.revision, seen.len() as u64 + 1);
                            let MessageData::User { text } = snapshot.checkpoint.messages[0].as_ref() else { panic!("user") };
                            seen.push(text.clone());
                        }
                        let Some(cursor) = p.next_cursor.clone() else { break };
                        q = SessionHistoryQuery::try_new(SessionHistoryQueryData { cursor: Some(cursor), ..q.to_data() }).unwrap();
                    }
                    assert_eq!(seen, model);
                }
                if let Some((q, captured)) = &retained {
                    let p = page(&reader, q).await;
                    assert_eq!(p.cut.through_revision, *captured as u64);
                    for (index, snapshot) in p.snapshots.iter().enumerate() {
                        assert_eq!(snapshot.checkpoint.revision, index as u64 + 3);
                        assert_eq!(snapshot.checkpoint.messages, vec![Message::try_new(MessageData::User { text: model[index+2].clone() }).expect("valid message")]);
                    }
                }
                assert_eq!(before, tree(dir.path()));
            }
        });
    }
}

#[tokio::test]
async fn pages_enforce_aggregate_physical_bounds_and_fail_closed_on_head_regression() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(dir.path()).unwrap();
    for n in 0..3 {
        save(&store, "s", n, "equally sized").await;
    }
    let key = scope("s").key().unwrap();
    let directory = store.revision_path(&key, 1).parent().unwrap().to_owned();
    let head = std::fs::read(directory.join("head.json")).unwrap();
    let limit = (1..=3)
        .map(|rev| {
            std::fs::metadata(store.revision_path(&key, rev))
                .unwrap()
                .len()
        })
        .max()
        .unwrap();
    let bounded = FileStoreReader::try_with_limit(dir.path(), limit).unwrap();
    assert_eq!(page(&bounded, &query("s", 1)).await.snapshots.len(), 1);
    assert!(matches!(
        bounded.history(&query("s", 2)).await,
        Err(Error::Invalid(_))
    ));
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let first = page(&reader, &query("s", 1)).await;
    let continued = SessionHistoryQuery::try_new(SessionHistoryQueryData {
        cursor: first.next_cursor.clone(),
        ..query("s", 1).to_data()
    })
    .unwrap();
    let bytes = std::fs::read(store.revision_path(&key, 1)).unwrap();
    std::fs::write(
        directory.join("head.json"),
        serde_json::to_vec(&serde_json::json!({"revision":1,"digest":digest(bytes)})).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        reader.history(&continued).await,
        Err(Error::Conflict)
    ));
    std::fs::remove_file(directory.join("head.json")).unwrap();
    assert!(matches!(
        reader.history(&continued).await,
        Err(Error::Conflict)
    ));
    assert!(reader.history(&query("s", 1)).await.unwrap().is_none());
    std::fs::write(directory.join("head.json"), b"broken").unwrap();
    assert!(matches!(
        reader.history(&continued).await,
        Err(Error::Integrity)
    ));
    std::fs::write(directory.join("head.json"), head).unwrap();
    let old_range = SessionHistoryQuery::try_new(SessionHistoryQueryData {
        through_revision: Some(1),
        ..query("s", 1).to_data()
    })
    .unwrap();
    std::fs::write(store.revision_path(&key, 3), b"broken").unwrap();
    assert!(matches!(
        reader.history(&old_range).await,
        Err(Error::Integrity)
    ));
}
