use kirin_core::*;
use kirin_store::{FileStore, FileStoreReader};

fn scope(id: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: id.into(),
    })
    .unwrap()
}
fn query(id: &str, text: &str, limit: usize) -> SessionMessageSearchQuery {
    SessionMessageSearchQuery::try_new(SessionMessageSearchQueryData {
        scope: scope(id),
        text: text.into(),
        kinds: None,
        limit,
        snippet_chars: 240,
        cursor: None,
    })
    .unwrap()
}
async fn save(store: &FileStore, id: &str, texts: &[&str]) {
    let scope = scope(id);
    let key = scope.key().unwrap();
    let expected = store.load(&key).await.unwrap().map_or(0, |c| c.revision);
    let cp = Checkpoint::try_new(CheckpointData {
        session_scope: Some(scope),
        messages: texts
            .iter()
            .map(|s| {
                Message::try_new(MessageData::User { text: (*s).into() }).expect("valid message")
            })
            .collect(),
        ..Default::default()
    })
    .unwrap();
    store.save(&key, expected, &cp).await.unwrap();
}

#[tokio::test]
async fn ranks_every_message_and_binds_continuation_only_to_the_target() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    save(
        &store,
        "a",
        &["café noir", "cafe noir", "cafe noir cafe noir", "other"],
    )
    .await;
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let first = reader
        .search_messages(&query("a", "cafe noir", 1))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.session.scope, scope("a"));
    assert_eq!(first.hits[0].message_index, 2);
    let cursor = first.next_cursor.clone().unwrap();
    let mut invalid_offset = cursor.to_data();
    invalid_offset.offset = 250_000;
    let mut raw = query("a", "cafe noir", 1).into_data();
    raw.cursor = Some(SessionSearchCursor::try_new(invalid_offset).unwrap());
    assert!(matches!(
        reader
            .search_messages(&SessionMessageSearchQuery::try_new(raw).unwrap())
            .await,
        Err(Error::Invalid(_))
    ));
    // Unrelated updates and even unrelated corrupt envelopes are irrelevant to an exact target.
    save(&store, "b", &["changed"]).await;
    std::fs::write(
        store.revision_path(&scope("b").key().unwrap(), 1),
        b"corrupt",
    )
    .unwrap();
    let mut raw = query("a", "\u{feff}cafe\tnoir", 1).into_data();
    raw.cursor = Some(cursor.clone());
    let reopened = FileStoreReader::try_new(root.path()).unwrap();
    let second = reopened
        .search_messages(&SessionMessageSearchQuery::try_new(raw.clone()).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.hits[0].message_index, 1);
    raw.cursor = second.next_cursor.clone();
    let third = reopened
        .search_messages(&SessionMessageSearchQuery::try_new(raw.clone()).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(third.hits[0].message_index, 0);
    assert!(third.next_cursor.is_none());
    raw.cursor = Some(cursor);
    save(&store, "a", &["changed"]).await;
    assert!(matches!(
        reader
            .search_messages(&SessionMessageSearchQuery::try_new(raw).unwrap())
            .await,
        Err(Error::Conflict)
    ));
    assert!(
        reader
            .search_messages(&query("missing", "red", 1))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        reader
            .search_messages(&query("a", "absent", 1))
            .await
            .unwrap()
            .unwrap()
            .hits
            .is_empty()
    );
}

#[test]
fn invalid_queries_and_foreign_request_cursors_fail_before_construction() {
    for update in [
        serde_json::json!({"text":"\u{feff}"}),
        serde_json::json!({"text":"x".repeat(4097)}),
        serde_json::json!({"text":"x\u{0000}"}),
        serde_json::json!({"limit":0}),
        serde_json::json!({"limit":1001}),
        serde_json::json!({"snippet_chars":0}),
        serde_json::json!({"snippet_chars":2001}),
        serde_json::json!({"kinds":["user","user","user","user","user","user"]}),
    ] {
        let mut value = serde_json::to_value(query("a", "red", 1)).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .extend(update.as_object().unwrap().clone());
        let raw: SessionMessageSearchQueryData = serde_json::from_value(value.clone()).unwrap();
        assert!(SessionMessageSearchQuery::try_new(raw).is_err());
        assert!(serde_json::from_value::<SessionMessageSearchQuery>(value).is_err());
    }
    let mut raw = query("a", "red", 1).into_data();
    raw.cursor = Some(
        SessionSearchCursor::try_new(SessionSearchCursorData {
            request_digest: query("b", "red", 1).request_digest(),
            corpus_digest: digest("head"),
            offset: 1,
        })
        .unwrap(),
    );
    assert!(SessionMessageSearchQuery::try_new(raw).is_err());
}

#[tokio::test]
async fn shared_pinned_within_session_sql_and_excerpt_fixtures() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/session_search.json")).unwrap();
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    for record in fixtures["records"].as_array().unwrap() {
        save(
            &store,
            record["id"].as_str().unwrap(),
            &record["texts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap())
                .collect::<Vec<_>>(),
        )
        .await;
    }
    let cache_root = tempfile::tempdir().unwrap();
    let cache =
        kirin_search::PreparedSearchCache::try_new(cache_root.path().join("index.sqlite")).unwrap();
    let plain = FileStoreReader::try_new(root.path()).unwrap();
    for reader in [
        plain.clone(),
        plain.try_with_prepared_search(cache).unwrap(),
    ] {
        for case in fixtures["message_cases"].as_array().unwrap() {
            let mut raw = query(
                case["id"].as_str().unwrap(),
                case["text"].as_str().unwrap(),
                case["limit"].as_u64().unwrap() as usize,
            )
            .into_data();
            raw.snippet_chars = case["snippet_chars"].as_u64().unwrap() as usize;
            let offset = case["offset"].as_u64().unwrap() as usize;
            if offset > 0 {
                let first = reader
                    .search_messages(&SessionMessageSearchQuery::try_new(raw.clone()).unwrap())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(first.next_cursor.as_ref().unwrap().offset, offset);
                raw.cursor = first.next_cursor.clone();
            }
            let page = reader
                .search_messages(&SessionMessageSearchQuery::try_new(raw).unwrap())
                .await
                .unwrap()
                .unwrap();
            let actual:Vec<_>=page.hits.iter().map(|h| serde_json::json!({"id":h.session.scope.session,
            "index":h.message_index,"matches":h.match_count,"chars":h.document_chars,"snippet":h.snippet})).collect();
            assert_eq!(serde_json::json!(actual), case["expected"], "{case}");
            assert_eq!(
                page.next_cursor.is_some(),
                case["more"].as_bool().unwrap(),
                "{case}"
            );
        }
    }
}

#[tokio::test]
async fn pages_reject_duplicates_mixed_summaries_unsorted_hits_and_wrong_endpoint_cursors() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    save(&store, "a", &["red", "red red"]).await;
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let page = reader
        .search_messages(&query("a", "red", 100))
        .await
        .unwrap()
        .unwrap();
    let raw = page.to_data();
    let mut duplicate = raw.clone();
    duplicate.hits[1] = duplicate.hits[0].clone();
    let mut unsorted = raw.clone();
    unsorted.hits.reverse();
    let mut mixed = raw.clone();
    let mut hit = mixed.hits[1].to_data();
    let mut summary = hit.session.to_data();
    summary.revision += 1;
    hit.session = SessionSummary::try_new(summary).unwrap();
    mixed.hits[1] = SessionSearchHit::try_new(hit).unwrap();
    let cursor = reader
        .search_messages(&query("a", "red", 1))
        .await
        .unwrap()
        .unwrap()
        .next_cursor
        .clone()
        .unwrap();
    let empty = SessionMessageSearchPageData {
        hits: vec![],
        next_cursor: Some(cursor.clone()),
        ..raw.clone()
    };
    let mut offset = raw.clone();
    offset.next_cursor = Some(cursor.clone());
    let mut too_many = raw.clone();
    too_many.hits = (0..1001)
        .map(|i| {
            let mut hit = raw.hits[0].to_data();
            hit.message_index = 1000 - i;
            SessionSearchHit::try_new(hit).unwrap()
        })
        .collect();
    for invalid in [duplicate, unsorted, mixed, empty, offset, too_many] {
        let value = serde_json::to_value(&invalid).unwrap();
        assert!(SessionMessageSearchPage::try_new(invalid).is_err());
        assert!(serde_json::from_value::<SessionMessageSearchPage>(value).is_err());
    }
    let cross: SessionSearchQuery = serde_json::from_value(serde_json::json!({
        "sessions":{"principal":"p","tenant":"t","limit":1},"text":"red","snippet_chars":240
    }))
    .unwrap();
    let mut cross_data = cross.to_data();
    cross_data.cursor = Some(cursor);
    assert!(SessionSearchQuery::try_new(cross_data).is_err());
    // Same visible conditions never make continuation portable between endpoints.
    save(&store, "b", &["red"]).await;
    let cursor = reader
        .search(&cross)
        .await
        .unwrap()
        .next_cursor
        .clone()
        .unwrap();
    let mut message = query("a", "red", 1).into_data();
    message.cursor = Some(cursor);
    assert!(SessionMessageSearchQuery::try_new(message).is_err());
}

#[tokio::test]
async fn filters_exact_scopes_legacy_snapshots_and_corruption_obey_reader_bounds() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    // A scope-less legacy checkpoint is searchable by exact key, without discovery.
    let cp = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::User { text: "red".into() }).expect("valid message"),
            Message::try_new(MessageData::Context {
                text: "red red".into(),
            })
            .expect("valid message"),
        ],
        ..Default::default()
    })
    .unwrap();
    let key = scope("legacy").key().unwrap();
    store.save(&key, 0, &cp).await.unwrap();
    let _lease = store.acquire(&key).await.unwrap();
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let mut raw = query("legacy", "red", 100).into_data();
    assert_eq!(
        reader
            .search_messages(&SessionMessageSearchQuery::try_new(raw.clone()).unwrap())
            .await
            .unwrap()
            .unwrap()
            .hits
            .len(),
        2
    );
    raw.kinds = Some(vec![SessionSearchKind::User]);
    let page = reader
        .search_messages(&SessionMessageSearchQuery::try_new(raw.clone()).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.hits.len(), 1);
    assert_eq!(page.hits[0].message_index, 0);
    raw.kinds = Some(vec![]);
    assert!(
        reader
            .search_messages(&SessionMessageSearchQuery::try_new(raw.clone()).unwrap())
            .await
            .unwrap()
            .unwrap()
            .hits
            .is_empty()
    );
    let mut foreign = raw.clone();
    let mut identity = foreign.scope.to_data();
    identity.tenant = "other".into();
    foreign.scope = Scope::try_new(identity).unwrap();
    assert!(
        reader
            .search_messages(&SessionMessageSearchQuery::try_new(foreign).unwrap())
            .await
            .unwrap()
            .is_none()
    );
    let limited = FileStoreReader::try_with_limit(root.path(), 1).unwrap();
    assert!(matches!(
        limited
            .search_messages(&SessionMessageSearchQuery::try_new(raw.clone()).unwrap())
            .await,
        Err(Error::Invalid(_))
    ));
    std::fs::write(store.revision_path(&key, 1), b"corrupt").unwrap();
    assert!(matches!(
        reader
            .search_messages(&SessionMessageSearchQuery::try_new(raw).unwrap())
            .await,
        Err(Error::Integrity)
    ));
}

#[test]
fn query_identity_canonicalizes_filters_and_binds_every_search_condition() {
    let mut raw = query("a", "red blue", 1).into_data();
    raw.kinds = Some(vec![SessionSearchKind::User, SessionSearchKind::Context]);
    let original = SessionMessageSearchQuery::try_new(raw.clone()).unwrap();
    let cursor = SessionSearchCursor::try_new(SessionSearchCursorData {
        request_digest: original.request_digest(),
        corpus_digest: digest("head"),
        offset: 1,
    })
    .unwrap();
    raw.text = "\u{feff}red\t blue  ".into();
    raw.kinds = Some(vec![
        SessionSearchKind::Context,
        SessionSearchKind::User,
        SessionSearchKind::User,
    ]);
    raw.cursor = Some(cursor);
    assert_eq!(
        SessionMessageSearchQuery::try_new(raw.clone())
            .unwrap()
            .request_digest(),
        original.request_digest()
    );
    for change in [
        serde_json::json!({"limit":2}),
        serde_json::json!({"snippet_chars":2}),
        serde_json::json!({"text":"red"}),
        serde_json::json!({"kinds":[]}),
        serde_json::json!({"kinds":null}),
        serde_json::json!({"scope":{"principal":"p","tenant":"other","session":"a"}}),
    ] {
        let mut value = serde_json::to_value(&raw).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let data: SessionMessageSearchQueryData = serde_json::from_value(value.clone()).unwrap();
        assert!(SessionMessageSearchQuery::try_new(data).is_err());
        assert!(serde_json::from_value::<SessionMessageSearchQuery>(value).is_err());
    }
    let mut value = serde_json::to_value(original).unwrap();
    value["unexpected"] = true.into();
    assert!(serde_json::from_value::<SessionMessageSearchQuery>(value).is_err());
}

#[tokio::test]
async fn tool_context_search_indexes_only_visible_text_after_reopen() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let context = ToolContext::try_new(ToolContextData {
        id: "notification".into(),
        content: vec![
            serde_json::json!({"type":"text","text":"visible context"}),
            serde_json::json!({"type":"reasoning","text":"hidden reasoning"}),
            serde_json::json!({"type":"extension","text":"hidden extension"}),
        ],
        source: serde_json::json!({"kind":"producer","private":"hidden source"}),
    })
    .unwrap();
    let cp = Checkpoint::try_new(CheckpointData {
        session_scope: Some(scope("ctx")),
        messages: vec![
            Message::try_new(MessageData::ToolContext { context }).expect("valid message"),
        ],
        ..Default::default()
    })
    .unwrap();
    store
        .save(&scope("ctx").key().unwrap(), 0, &cp)
        .await
        .unwrap();
    drop(store);
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let found = reader
        .search_messages(&query("ctx", "visible", 10))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.hits.len(), 1);
    assert_eq!(found.hits[0].kind, SessionSearchKind::Context);
    assert!(
        reader
            .search_messages(&query("ctx", "hidden", 10))
            .await
            .unwrap()
            .unwrap()
            .hits
            .is_empty()
    );
}
