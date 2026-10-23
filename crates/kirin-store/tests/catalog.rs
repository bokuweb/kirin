use kirin_core::*;
use kirin_store::{FileStore, FileStoreReader, MemoryStore};

fn scope(principal: &str, tenant: &str, session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: principal.into(),
        tenant: tenant.into(),
        session: session.into(),
    })
    .unwrap()
}
fn query() -> SessionListQuery {
    SessionListQuery::try_new(SessionListQueryData {
        principal: "p".into(),
        tenant: "t".into(),
        session_ids: None,
        cwds: None,
        created_from_ms: None,
        created_to_ms: None,
        order: SessionOrder::SessionId,
        after_created_at_ms: None,
        min_turn: None,
        max_turn: None,
        after: None,
        limit: 100,
    })
    .unwrap()
}
fn checkpoint(scope: Option<Scope>, turn: u64, cwd: Option<&str>) -> Checkpoint {
    Checkpoint::try_new(CheckpointData {
        session_scope: scope,
        turn,
        session_binding: cwd.map(|cwd| {
            SessionBinding::try_new(SessionBindingData {
                cwd: cwd.into(),
                profile: digest("profile"),
            })
            .unwrap()
        }),
        ..Default::default()
    })
    .unwrap()
}

#[tokio::test]
async fn catalog_is_scoped_filtered_paginated_and_detached() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    for (p, t, id, turn, cwd) in [
        ("p", "t", "b", 2, Some("/one")),
        ("p", "t", "a", 1, None),
        ("p", "t", "c", 3, Some("/two")),
        ("other", "t", "z", 9, None),
        ("p", "other", "y", 9, None),
    ] {
        let scope = scope(p, t, id);
        store
            .save(
                &scope.key().unwrap(),
                0,
                &checkpoint(Some(scope), turn, cwd),
            )
            .await
            .unwrap();
    }
    // A legacy head and a lease-only directory cannot invent a logical identity.
    store
        .save("legacy", 0, &Checkpoint::default())
        .await
        .unwrap();
    let _lease = store.acquire("lease-only").await.unwrap();
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let first = reader.list(&query()).await.unwrap();
    assert_eq!(
        first
            .sessions
            .iter()
            .map(|s| s.scope.session.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    let mut data = query().into_data();
    data.limit = 1;
    let page = reader
        .list(&SessionListQuery::try_new(data.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(page.sessions.len(), 1);
    assert_eq!(page.next_after.as_deref(), Some("a"));
    data.after = page.next_after.clone();
    data.session_ids = Some(vec!["b".into(), "c".into()]);
    data.cwds = Some(vec![Some("/one".into()), None]);
    data.min_turn = Some(2);
    data.max_turn = Some(2);
    let page = reader
        .list(&SessionListQuery::try_new(data.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(page.sessions[0].scope.session, "b");
    assert_eq!(page.sessions[0].revision, 1);
    assert_eq!(page.sessions[0].turn, 2);
    assert_eq!(page.next_after, None);
    data.session_ids = Some(vec![]);
    assert!(
        reader
            .list(&SessionListQuery::try_new(data).unwrap())
            .await
            .unwrap()
            .sessions
            .is_empty()
    );
    // Returned values are a detached cut, independent of later publications.
    let b = scope("p", "t", "b");
    store
        .save(&b.key().unwrap(), 1, &checkpoint(Some(b), 7, None))
        .await
        .unwrap();
    assert_eq!(first.sessions[1].turn, 2);
    assert_eq!(reader.list(&query()).await.unwrap().sessions[1].turn, 7);
}

#[tokio::test]
async fn scope_binding_cannot_be_changed_removed_or_saved_under_another_key() {
    let root = tempfile::tempdir().unwrap();
    let file = FileStore::try_new(root.path()).unwrap();
    let memory = MemoryStore::default();
    for store in [&file as &dyn CheckpointStore, &memory] {
        let a = scope("p", "t", "a");
        let b = scope("p", "t", "b");
        let key = a.key().unwrap();
        assert!(matches!(
            store
                .save(&key, 0, &checkpoint(Some(b.clone()), 1, None))
                .await,
            Err(Error::Integrity)
        ));
        assert!(store.load(&key).await.unwrap().is_none());
        store
            .save(&key, 0, &checkpoint(None, 0, None))
            .await
            .unwrap();
        store
            .save(&key, 1, &checkpoint(Some(a.clone()), 1, None))
            .await
            .unwrap();
        for bad in [None, Some(b)] {
            assert!(matches!(
                store.save(&key, 2, &checkpoint(bad, 2, None)).await,
                Err(Error::Integrity)
            ));
            assert_eq!(store.load(&key).await.unwrap().unwrap().revision, 2);
        }
        assert!(
            SessionSnapshot::try_new(SessionSnapshotData {
                scope: scope("p", "t", "b"),
                checkpoint: store.load(&key).await.unwrap().unwrap(),
            })
            .is_err()
        );
    }
}

#[test]
fn checked_queries_reject_invalid_filters_and_deserialization() {
    for change in 0..9 {
        let mut data = query().into_data();
        match change {
            0 => data.principal.clear(),
            1 => data.tenant.clear(),
            2 => data.limit = 0,
            3 => data.limit = 1001,
            4 => {
                data.min_turn = Some(3);
                data.max_turn = Some(2);
            }
            5 => data.session_ids = Some(vec![String::new()]),
            6 => data.cwds = Some(vec![Some("\n".into())]),
            7 => data.session_ids = Some(vec!["  ".into()]),
            _ => data.after = Some("  ".into()),
        }
        let raw = serde_json::to_value(&data).unwrap();
        assert!(SessionListQuery::try_new(data).is_err());
        assert!(serde_json::from_value::<SessionListQuery>(raw).is_err());
    }
}

#[test]
fn checked_summaries_and_pages_reject_invalid_projection_data() {
    let valid = SessionSummaryData {
        scope: scope("p", "t", "a"),
        revision: 1,
        turn: 0,
        cwd: None,
        created_at_ms: None,
    };
    for bad in [
        SessionSummaryData {
            revision: 0,
            ..valid.clone()
        },
        SessionSummaryData {
            cwd: Some("\n".into()),
            ..valid.clone()
        },
    ] {
        assert!(SessionSummary::try_new(bad.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionSummary>(serde_json::to_value(bad).unwrap()).is_err()
        );
    }
    let a = SessionSummary::try_new(valid.clone()).unwrap();
    let b = SessionSummary::try_new(SessionSummaryData {
        scope: scope("p", "t", "b"),
        ..valid.clone()
    })
    .unwrap();
    let other = SessionSummary::try_new(SessionSummaryData {
        scope: scope("other", "t", "b"),
        ..valid
    })
    .unwrap();
    for bad in [
        SessionPageData {
            order: SessionOrder::SessionId,
            next_after_created_at_ms: None,
            sessions: vec![a.clone(), a.clone()],
            next_after: None,
        },
        SessionPageData {
            order: SessionOrder::SessionId,
            next_after_created_at_ms: None,
            sessions: vec![b, a.clone()],
            next_after: None,
        },
        SessionPageData {
            order: SessionOrder::SessionId,
            next_after_created_at_ms: None,
            sessions: vec![a.clone(), other],
            next_after: None,
        },
        SessionPageData {
            order: SessionOrder::SessionId,
            next_after_created_at_ms: None,
            sessions: vec![a],
            next_after: Some("b".into()),
        },
        SessionPageData {
            order: SessionOrder::SessionId,
            next_after_created_at_ms: None,
            sessions: vec![],
            next_after: Some("a".into()),
        },
    ] {
        assert!(SessionPage::try_new(bad.clone()).is_err());
        assert!(serde_json::from_value::<SessionPage>(serde_json::to_value(bad).unwrap()).is_err());
    }
}

#[tokio::test]
async fn traversal_bound_never_returns_a_silently_truncated_catalog() {
    let root = tempfile::tempdir().unwrap();
    for index in 0..10_000 {
        std::fs::File::create(root.path().join(format!("ignored-{index}"))).unwrap();
    }
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    assert!(reader.list(&query()).await.unwrap().sessions.is_empty());
    std::fs::File::create(root.path().join("overflow")).unwrap();
    assert!(
        matches!(reader.list(&query()).await, Err(Error::Invalid(reason)) if reason == "session catalog exceeds scan limit")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn discovery_rejects_a_hashed_directory_symlink() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join(digest("scope"))).unwrap();
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    assert!(matches!(reader.list(&query()).await, Err(Error::Integrity)));
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn discovery_ignores_unpublished_revisions_and_never_creates_locks() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let scope = scope("p", "t", "a");
    let key = scope.key().unwrap();
    store
        .save(&key, 0, &checkpoint(Some(scope.clone()), 1, None))
        .await
        .unwrap();
    let directory = store.revision_path(&key, 1).parent().unwrap().to_owned();
    let head = directory.join("head.json");
    let first_head = std::fs::read(&head).unwrap();
    store
        .save(&key, 1, &checkpoint(Some(scope), 2, None))
        .await
        .unwrap();
    std::fs::write(&head, &first_head).unwrap();
    std::fs::remove_file(directory.join(".lock")).unwrap();
    let files_before: Vec<_> = [
        "head.json",
        "00000000000000000001.json",
        "00000000000000000002.json",
    ]
    .iter()
    .map(|name| {
        (
            directory.join(name),
            std::fs::read(directory.join(name)).unwrap(),
        )
    })
    .collect();
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    assert_eq!(reader.list(&query()).await.unwrap().sessions[0].turn, 1);
    assert!(!directory.join(".lock").exists());
    assert!(!directory.join(".run.lock").exists());
    for (path, bytes) in files_before {
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
    assert!(
        FileStoreReader::try_with_limit(root.path(), 1)
            .unwrap()
            .list(&query())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn catalog_rejects_self_consistent_but_misbound_identity_and_corrupt_heads() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let a = scope("p", "t", "a");
    let key = a.key().unwrap();
    store
        .save(&key, 0, &checkpoint(Some(a), 1, None))
        .await
        .unwrap();
    let path = store.revision_path(&key, 1);
    let head = path.parent().unwrap().join("head.json");
    let original = std::fs::read(&path).unwrap();
    let original_head = std::fs::read(&head).unwrap();
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    for bad_scope in [
        serde_json::to_value(scope("other", "t", "a")).unwrap(),
        serde_json::json!({"principal":"", "tenant":"t", "session":"a"}),
    ] {
        let mut envelope: serde_json::Value = serde_json::from_slice(&original).unwrap();
        let mut payload: serde_json::Value =
            serde_json::from_str(envelope["payload"].as_str().unwrap()).unwrap();
        payload["session_scope"] = bad_scope;
        let payload = serde_json::to_string(&payload).unwrap();
        envelope["digest"] = digest(&payload).into();
        envelope["payload"] = payload.into();
        let bytes = serde_json::to_vec(&envelope).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(
            &head,
            serde_json::to_vec(&serde_json::json!({"revision":1, "digest":digest(&bytes)}))
                .unwrap(),
        )
        .unwrap();
        assert!(matches!(reader.list(&query()).await, Err(Error::Integrity)));
    }
    std::fs::write(&path, original).unwrap();
    for bytes in [b"{}".as_slice(), b"PRIVATE broken head".as_slice()] {
        std::fs::write(&head, bytes).unwrap();
        assert!(matches!(reader.list(&query()).await, Err(Error::Integrity)));
    }
    std::fs::write(&head, original_head).unwrap();
    assert_eq!(reader.list(&query()).await.unwrap().sessions.len(), 1);
}

#[tokio::test]
async fn catalog_reads_complete_cuts_during_atomic_publications() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let scope = scope("p", "t", "a");
    store
        .save(
            &scope.key().unwrap(),
            0,
            &checkpoint(Some(scope.clone()), 1, None),
        )
        .await
        .unwrap();
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let writer_gate = gate.clone();
    let writer = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                for revision in 2..=17 {
                    writer_gate.wait();
                    store
                        .save(
                            &scope.key().unwrap(),
                            revision - 1,
                            &checkpoint(Some(scope.clone()), revision, None),
                        )
                        .await
                        .unwrap();
                    writer_gate.wait();
                }
            });
    });
    // Do not assert inside the gates: always release the writer on a failed read.
    let mut observations = vec![];
    for revision in 2..=17 {
        gate.wait();
        let result = reader.list(&query()).await;
        gate.wait();
        observations.push((revision, result));
    }
    writer.join().unwrap();
    for (revision, result) in observations {
        let page = result.unwrap();
        assert_eq!(page.sessions.len(), 1);
        let s = &page.sessions[0];
        assert!(s.revision == revision - 1 || s.revision == revision);
        assert_eq!(s.turn, s.revision);
    }
    assert_eq!(
        reader.list(&query()).await.unwrap().sessions[0].revision,
        17
    );
}

#[derive(Debug, Clone)]
enum Command {
    Save {
        slot: u8,
        legacy: bool,
        stale: bool,
        turn: u8,
        cwd: Option<u8>,
    },
    Query {
        ids: Option<Vec<u8>>,
        cwds: Option<Vec<Option<u8>>>,
        min: u8,
        max: u8,
        after: Option<u8>,
        limit: u8,
    },
    Reopen,
}
#[derive(Debug, Clone, Default)]
struct ModelSession {
    revision: u64,
    identified: bool,
    turn: u64,
    cwd: Option<u8>,
}
fn slot_scope(slot: usize) -> Scope {
    let (principal, tenant, id) = match slot {
        0..=3 => ("p", "t", slot),
        4..=5 => ("other", "t", slot - 4),
        _ => ("p", "other", slot - 6),
    };
    scope(principal, tenant, &format!("s{id}"))
}

use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn catalog_matches_independent_model_after_each_persisted_operation(commands in prop::collection::vec(
        prop_oneof![
            6 => (0u8..8, any::<bool>(), any::<bool>(), 0u8..16, prop::option::of(0u8..3))
                .prop_map(|(slot, legacy, stale, turn, cwd)| Command::Save {slot, legacy, stale, turn, cwd}),
            3 => (prop::option::of(prop::collection::vec(0u8..5, 0..4)), prop::option::of(prop::collection::vec(prop::option::of(0u8..3), 0..4)), 0u8..16, 0u8..16, prop::option::of(0u8..5), 1u8..5)
                .prop_map(|(ids, cwds, min, max, after, limit)| Command::Query {ids, cwds, min, max, after, limit}),
            1 => Just(Command::Reopen),
        ], 1..33)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let root = tempfile::tempdir().unwrap();
            let mut model = vec![ModelSession::default(); 8];
            for (index, command) in commands.iter().enumerate() {
                // Reopen the actual repository and its read-only projection every step.
                let store = FileStore::try_new(root.path()).unwrap();
                let reader = FileStoreReader::try_new(root.path()).unwrap();
                match command {
                    Command::Save {slot, legacy, stale, turn, cwd} => {
                        let slot = usize::from(*slot);
                        let identity = slot_scope(slot);
                        let before = &model[slot];
                        let expected = before.revision + u64::from(*stale);
                        let cwd_string = cwd.map(|value| format!("/cwd{value}"));
                        let cp = checkpoint(if *legacy { None } else { Some(identity.clone()) }, u64::from(*turn), cwd_string.as_deref());
                        let actual = store.save(&identity.key().unwrap(), expected, &cp).await;
                        if *stale {
                            assert!(matches!(actual, Err(Error::Conflict)), "step {index}: {command:?}: {actual:?}");
                        } else if *legacy && before.identified {
                            assert!(matches!(actual, Err(Error::Integrity)), "step {index}: {command:?}: {actual:?}");
                        } else {
                            let revision = before.revision + 1;
                            assert_eq!(actual.unwrap(), revision, "step {index}: {command:?}");
                            model[slot] = ModelSession {revision, identified: !legacy, turn: u64::from(*turn), cwd: *cwd};
                        }
                    }
                    Command::Query {ids, cwds, min, max, after, limit} => {
                        let mut data = query().into_data();
                        data.session_ids = ids.as_ref().map(|ids| ids.iter().map(|id| format!("s{id}")).collect());
                        data.cwds = cwds.as_ref().map(|cwds| cwds.iter().map(|cwd| cwd.map(|value| format!("/cwd{value}"))).collect());
                        data.min_turn = Some(u64::from(*min));
                        data.max_turn = Some(u64::from(*max));
                        data.after = after.map(|value| format!("s{value}"));
                        data.limit = usize::from(*limit);
                        let parsed = SessionListQuery::try_new(data);
                        if min > max {
                            assert!(parsed.is_err(), "step {index}: {command:?}");
                        } else {
                            let mut expected: Vec<_> = model[..4].iter().enumerate().filter(|(slot, s)| {
                                s.revision > 0 && s.identified
                                    && ids.as_ref().is_none_or(|ids| ids.contains(&(*slot as u8)))
                                    && cwds.as_ref().is_none_or(|cwds| cwds.contains(&s.cwd))
                                    && after.is_none_or(|after| *slot > usize::from(after))
                                    && s.turn >= u64::from(*min) && s.turn <= u64::from(*max)
                            }).map(|(slot, _)| format!("s{slot}")).collect();
                            let more = expected.len() > usize::from(*limit);
                            expected.truncate(usize::from(*limit));
                            let next = if more { expected.last().cloned() } else { None };
                            let page = reader.list(&parsed.unwrap()).await.unwrap();
                            assert_eq!(page.sessions.iter().map(|s| s.scope.session.clone()).collect::<Vec<_>>(), expected, "step {index}: {command:?}");
                            assert_eq!(page.next_after, next, "step {index}: {command:?}");
                        }
                    }
                    Command::Reopen => {}
                }
                let page = FileStoreReader::try_new(root.path()).unwrap().list(&query()).await.unwrap();
                let expected: Vec<_> = model[..4].iter().enumerate().filter(|(_, s)| s.revision > 0 && s.identified)
                    .map(|(slot, s)| (format!("s{slot}"), s.revision, s.turn, s.cwd.map(|value| format!("/cwd{value}")))).collect();
                assert_eq!(page.sessions.iter().map(|s| (s.scope.session.clone(), s.revision, s.turn, s.cwd.clone())).collect::<Vec<_>>(), expected, "step {index}: {command:?}");
                for (slot, state) in model.iter().enumerate() {
                    let identity = slot_scope(slot);
                    let cp = store.load(&identity.key().unwrap()).await.unwrap();
                    if state.revision == 0 { assert!(cp.is_none()); continue; }
                    let cp = cp.unwrap();
                    assert_eq!((cp.revision, cp.turn, cp.session_scope.is_some()), (state.revision, state.turn, state.identified), "step {index}: {command:?}, slot {slot}");
                    assert_eq!(cp.session_binding.as_ref().map(|s| s.cwd.clone()), state.cwd.map(|value| format!("/cwd{value}")));
                }
            }
        });
    }
}
