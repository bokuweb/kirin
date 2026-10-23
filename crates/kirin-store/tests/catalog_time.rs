use kirin_core::*;
use kirin_store::{FileStore, FileStoreReader, MemoryStore};

fn scope(id: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: id.into(),
    })
    .unwrap()
}
fn checkpoint(id: &str, created: Option<u64>) -> Checkpoint {
    Checkpoint::try_new(CheckpointData {
        session_scope: Some(scope(id)),
        created_at_ms: created,
        ..Default::default()
    })
    .unwrap()
}
fn query() -> SessionListQueryData {
    SessionListQueryData {
        principal: "p".into(),
        tenant: "t".into(),
        session_ids: None,
        cwds: None,
        min_turn: None,
        max_turn: None,
        after: None,
        limit: 2,
        created_from_ms: None,
        created_to_ms: None,
        order: SessionOrder::CreatedNewest,
        after_created_at_ms: None,
    }
}
#[tokio::test]
async fn newest_catalog_pages_timestamp_ties_and_unknown_legacy_times() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    for (id, created) in [
        ("a", Some(10)),
        ("z", Some(30)),
        ("b", Some(30)),
        ("c", None),
        ("d", None),
    ] {
        store
            .save(&scope(id).key().unwrap(), 0, &checkpoint(id, created))
            .await
            .unwrap();
    }
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let mut data = query();
    let first = reader
        .list(&SessionListQuery::try_new(data.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        first
            .sessions
            .iter()
            .map(|s| s.scope.session.as_str())
            .collect::<Vec<_>>(),
        ["b", "z"]
    );
    assert_eq!(first.next_after.as_deref(), Some("z"));
    assert_eq!(first.next_after_created_at_ms, Some(30));
    assert_eq!(first.order, SessionOrder::CreatedNewest);
    data.after = first.next_after.clone();
    data.after_created_at_ms = first.next_after_created_at_ms;
    let second = reader
        .list(&SessionListQuery::try_new(data.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        second
            .sessions
            .iter()
            .map(|s| s.scope.session.as_str())
            .collect::<Vec<_>>(),
        ["a", "c"]
    );
    assert_eq!(second.next_after_created_at_ms, None);
    data.after = second.next_after.clone();
    data.after_created_at_ms = second.next_after_created_at_ms;
    let third = reader
        .list(&SessionListQuery::try_new(data).unwrap())
        .await
        .unwrap();
    assert_eq!(third.sessions[0].scope.session, "d");
    assert_eq!(third.next_after, None);
    // Inclusive bounds exclude unknown times, including an otherwise unbounded side.
    for (from, to, expected) in [
        (Some(30), Some(30), vec!["b", "z"]),
        (None, Some(10), vec!["a"]),
        (Some(0), None, vec!["b", "z", "a"]),
    ] {
        let mut data = query();
        data.limit = 100;
        data.created_from_ms = from;
        data.created_to_ms = to;
        let page = reader
            .list(&SessionListQuery::try_new(data).unwrap())
            .await
            .unwrap();
        assert_eq!(
            page.sessions
                .iter()
                .map(|s| s.scope.session.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[tokio::test]
async fn creation_time_cannot_be_added_to_committed_legacy_changed_or_removed() {
    let root = tempfile::tempdir().unwrap();
    let file = FileStore::try_new(root.path()).unwrap();
    let memory = MemoryStore::default();
    for store in [&file as &dyn CheckpointStore, &memory] {
        let key = scope("s").key().unwrap();
        store
            .save(&key, 0, &checkpoint("s", Some(0)))
            .await
            .unwrap();
        for bad in [None, Some(1), Some(u64::MAX)] {
            assert!(matches!(
                store.save(&key, 1, &checkpoint("s", bad)).await,
                Err(Error::Integrity)
            ));
            assert_eq!(
                store.load(&key).await.unwrap().unwrap().created_at_ms,
                Some(0)
            );
        }
        store
            .save(&key, 1, &checkpoint("s", Some(0)))
            .await
            .unwrap();
        let legacy = scope("legacy").key().unwrap();
        store
            .save(&legacy, 0, &checkpoint("legacy", None))
            .await
            .unwrap();
        assert!(matches!(
            store.save(&legacy, 1, &checkpoint("legacy", Some(7))).await,
            Err(Error::Integrity)
        ));
        assert_eq!(store.load(&legacy).await.unwrap().unwrap().revision, 1);
    }
}

#[test]
fn invalid_time_queries_and_pages_fail_checked_construction_and_serde() {
    for case in 0..3 {
        let mut data = query();
        match case {
            0 => {
                data.created_from_ms = Some(2);
                data.created_to_ms = Some(1);
            }
            1 => data.after_created_at_ms = Some(1),
            _ => {
                data.order = SessionOrder::SessionId;
                data.after = Some("a".into());
                data.after_created_at_ms = Some(1);
            }
        }
        assert!(SessionListQuery::try_new(data.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionListQuery>(serde_json::to_value(data).unwrap())
                .is_err()
        );
    }
    let summary = |id, time| {
        SessionSummary::try_new(SessionSummaryData {
            scope: scope(id),
            created_at_ms: time,
            revision: 1,
            turn: 0,
            cwd: None,
        })
        .unwrap()
    };
    for data in [
        SessionPageData {
            sessions: vec![summary("a", Some(1)), summary("b", Some(2))],
            order: SessionOrder::CreatedNewest,
            next_after: None,
            next_after_created_at_ms: None,
        },
        SessionPageData {
            sessions: vec![summary("a", Some(1))],
            order: SessionOrder::CreatedNewest,
            next_after: Some("a".into()),
            next_after_created_at_ms: Some(2),
        },
        SessionPageData {
            sessions: vec![],
            order: SessionOrder::CreatedNewest,
            next_after: None,
            next_after_created_at_ms: Some(2),
        },
    ] {
        assert!(SessionPage::try_new(data.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionPage>(serde_json::to_value(data).unwrap()).is_err()
        );
    }
}

use proptest::prelude::*;
#[derive(Debug, Clone)]
enum Op {
    Save {
        slot: usize,
        time: Option<u64>,
        stale: bool,
    },
    Page {
        newest: bool,
        from: Option<u64>,
        to: Option<u64>,
        limit: usize,
    },
    Reopen,
}
fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (
            0usize..6,
            proptest::option::of(prop_oneof![Just(0u64), 1u64..4, Just(u64::MAX)]),
            any::<bool>()
        )
            .prop_map(|(slot, time, stale)| Op::Save { slot, time, stale }),
        (
            any::<bool>(),
            proptest::option::of(0u64..5),
            proptest::option::of(0u64..5),
            1usize..4
        )
            .prop_map(|(newest, from, to, limit)| Op::Page {
                newest,
                from,
                to,
                limit
            }),
        Just(Op::Reopen),
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn timestamp_history_reloads_and_pages_against_independent_model(ops in proptest::collection::vec(op(), 1..33)) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let root = tempfile::tempdir().unwrap();
            // Only logical creation time and the count of committed writes belong to the model.
            let mut model: [Option<(u64, Option<u64>)>; 6] = [None; 6];
            for (step, op) in ops.iter().enumerate() {
                let store = FileStore::try_new(root.path()).unwrap();
                if let Op::Save {slot,time,stale} = op {
                    let id = format!("s{slot}");
                    let old = model[*slot];
                    let revision = old.map_or(0, |(rev,_)| rev);
                    let expected = if *stale { revision.saturating_add(1) } else { revision };
                    let result = store.save(&scope(&id).key().unwrap(), expected, &checkpoint(&id,*time)).await;
                    if *stale { assert!(matches!(result, Err(Error::Conflict)), "step {step} {op:?}: {result:?}"); }
                    else if old.is_some_and(|(_,saved)| saved != *time) { assert!(matches!(result, Err(Error::Integrity)), "step {step} {op:?}: {result:?}"); }
                    else { result.unwrap(); model[*slot] = Some((revision+1,*time)); }
                }
                // Reopen and inspect persistence after every command, including rejection.
                let reloaded = FileStore::try_new(root.path()).unwrap();
                for (slot, expected) in model.iter().enumerate() {
                    let saved = reloaded.load(&scope(&format!("s{slot}")).key().unwrap()).await.unwrap();
                    assert_eq!(saved.as_ref().map(|cp| (cp.revision,cp.created_at_ms)), *expected, "step {step} {op:?}");
                }
                let (newest, from, to, limit) = match op {
                    Op::Page {newest,from,to,limit} => (*newest,*from,*to,*limit),
                    _ => (true,None,None,2),
                };
                let mut data = query(); data.limit=limit; data.created_from_ms=from; data.created_to_ms=to;
                data.order=if newest {SessionOrder::CreatedNewest} else {SessionOrder::SessionId};
                if matches!((from,to),(Some(a),Some(b)) if a>b) {
                    assert!(SessionListQuery::try_new(data).is_err());
                    continue;
                }
                let mut expected: Vec<_> = model.iter().enumerate().filter_map(|(slot,entry)| {
                    entry.and_then(|(_,time)| {
                        let included = match time { Some(t) => from.is_none_or(|a|t>=a) && to.is_none_or(|b|t<=b), None => from.is_none() && to.is_none() };
                        included.then(|| (format!("s{slot}"),time))
                    })
                }).collect();
                if newest { expected.sort_by(|a,b| b.1.cmp(&a.1).then(a.0.cmp(&b.0))); }
                let mut observed=Vec::new();
                for _ in 0..=6 {
                    let reader=FileStoreReader::try_new(root.path()).unwrap();
                    let page=reader.list(&SessionListQuery::try_new(data.clone()).unwrap()).await.unwrap();
                    observed.extend(page.sessions.iter().map(|s|(s.scope.session.clone(),s.created_at_ms)));
                    if page.next_after.is_none() {break;}
                    assert_eq!(page.sessions.len(),limit);
                    data.after=page.next_after.clone(); data.after_created_at_ms=page.next_after_created_at_ms;
                }
                assert_eq!(observed,expected,"step {step} {op:?}");
            }
        });
    }
}

#[test]
fn pinned_reference_session_filter_fixtures() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/session_filters.json")).unwrap();
    for case in fixtures["cases"].as_array().unwrap() {
        let q = &case["query"];
        let mut data = query();
        data.order = SessionOrder::SessionId;
        data.session_ids = q
            .get("ids")
            .map(|v| serde_json::from_value(v.clone()).unwrap());
        data.cwds = q
            .get("cwds")
            .map(|v| serde_json::from_value(v.clone()).unwrap());
        data.created_from_ms = q.get("from").map(|v| v.as_u64().unwrap());
        data.created_to_ms = q.get("to").map(|v| v.as_u64().unwrap());
        let query = SessionListQuery::try_new(data);
        if case["expected"].is_null() {
            assert!(query.is_err(), "{}", case["name"]);
            continue;
        }
        let query = query.unwrap();
        let actual: Vec<_> = fixtures["records"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                let summary = SessionSummary::try_new(SessionSummaryData {
                    scope: scope(r["id"].as_str().unwrap()),
                    revision: 1,
                    turn: 0,
                    cwd: r["cwd"].as_str().map(str::to_owned),
                    created_at_ms: r["time"].as_u64(),
                })
                .unwrap();
                query.matches(&summary)
            })
            .map(|r| r["id"].clone())
            .collect();
        assert_eq!(
            serde_json::json!(actual),
            case["expected"],
            "{}",
            case["name"]
        );
    }
}

#[test]
fn timestamp_wire_values_reject_negative_fractional_and_unknown_order() {
    for (field, value) in [
        ("created_from_ms", serde_json::json!(-1)),
        ("created_to_ms", serde_json::json!(1.5)),
        ("order", serde_json::json!("unsupported")),
    ] {
        let mut wire = serde_json::to_value(query()).unwrap();
        wire[field] = value;
        assert!(serde_json::from_value::<SessionListQuery>(wire).is_err());
    }
    // Equal IDs cannot represent two logical sessions, even at different times.
    let summary = |time| {
        SessionSummary::try_new(SessionSummaryData {
            scope: scope("same"),
            revision: 1,
            turn: 0,
            cwd: None,
            created_at_ms: Some(time),
        })
        .unwrap()
    };
    assert!(
        SessionPage::try_new(SessionPageData {
            sessions: vec![summary(2), summary(1)],
            order: SessionOrder::CreatedNewest,
            next_after: None,
            next_after_created_at_ms: None
        })
        .is_err()
    );
}

#[tokio::test]
async fn concurrent_updates_preserve_creation_time_and_cas_precedence() {
    for _ in 0..8 {
        let root = tempfile::tempdir().unwrap();
        let store = std::sync::Arc::new(FileStore::try_new(root.path()).unwrap());
        let key = scope("race").key().unwrap();
        store
            .save(&key, 0, &checkpoint("race", Some(7)))
            .await
            .unwrap();
        let gate = std::sync::Arc::new(tokio::sync::Barrier::new(3));
        let mut tasks = Vec::new();
        for turn in [1, 2] {
            let store = store.clone();
            let gate = gate.clone();
            let key = key.clone();
            tasks.push(tokio::spawn(async move {
                let mut data = checkpoint("race", Some(7)).to_data();
                data.turn = turn;
                let cp = Checkpoint::try_new(data).unwrap();
                gate.wait().await;
                store.save(&key, 1, &cp).await
            }));
        }
        gate.wait().await;
        let a = tasks.remove(0).await.unwrap();
        let b = tasks.remove(0).await.unwrap();
        assert!(matches!(
            (&a, &b),
            (Ok(_), Err(Error::Conflict)) | (Err(Error::Conflict), Ok(_))
        ));
        let cp = FileStore::try_new(root.path())
            .unwrap()
            .load(&key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.revision, 2);
        assert_eq!(cp.created_at_ms, Some(7));
        assert!([1, 2].contains(&cp.turn));
        assert!(matches!(
            store.save(&key, 1, &checkpoint("race", None)).await,
            Err(Error::Conflict)
        ));
        assert!(matches!(
            store.save(&key, 2, &checkpoint("race", None)).await,
            Err(Error::Integrity)
        ));
        assert_eq!(store.load(&key).await.unwrap().unwrap(), cp);
    }
}
