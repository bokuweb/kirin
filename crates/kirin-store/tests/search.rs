use kirin_core::*;
use kirin_store::{FileStore, FileStoreReader};

fn query(text: &str, limit: usize) -> SessionSearchQuery {
    serde_json::from_value(serde_json::json!({
        "sessions": {"principal":"p", "tenant":"t", "limit":limit},
        "text":text, "snippet_chars":240
    }))
    .unwrap()
}
async fn save(store: &FileStore, id: &str, texts: &[&str]) {
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: id.into(),
    })
    .unwrap();
    let key = scope.key().unwrap();
    let expected = store.load(&key).await.unwrap().map_or(0, |c| c.revision);
    let cp = Checkpoint::try_new(CheckpointData {
        session_scope: Some(scope),
        messages: texts
            .iter()
            .map(|text| {
                Message::try_new(MessageData::User {
                    text: (*text).into(),
                })
                .expect("valid message")
            })
            .collect(),
        ..Default::default()
    })
    .unwrap();
    store.save(&key, expected, &cp).await.unwrap();
}

#[tokio::test]
async fn literal_unicode_phrase_rank_and_durable_cursor() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    save(&store, "a", &["café noir", "cafe noir"]).await;
    save(&store, "b", &["cafe noir cafe noir"]).await;
    save(&store, "c", &["cafe noir other words"]).await;
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let first = reader
        .search(&query("\u{feff}cafe\t noir  ", 1))
        .await
        .unwrap();
    assert_eq!(first.hits[0].session.scope.session, "b");
    assert_eq!(first.hits[0].match_count, 2);
    let mut data = query("cafe noir", 1).into_data();
    data.cursor = first.next_cursor.clone();
    // A different tenant's writes must not invalidate this scoped continuation.
    let foreign = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "other".into(),
        session: "foreign".into(),
    })
    .unwrap();
    store
        .save(
            &foreign.key().unwrap(),
            0,
            &Checkpoint::try_new(CheckpointData {
                session_scope: Some(foreign),
                ..Default::default()
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let reopened = FileStoreReader::try_new(root.path()).unwrap();
    let second = reopened
        .search(&SessionSearchQuery::try_new(data.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(second.hits[0].session.scope.session, "a");
    assert_eq!(second.hits[0].message_index, 1);
    data.text = "cafe OR noir".into();
    assert!(matches!(
        SessionSearchQuery::try_new(data.clone()),
        Err(Error::Invalid(_))
    ));
    data.text = "cafe noir".into();
    save(&store, "a", &["changed"]).await;
    assert!(matches!(
        reopened
            .search(&SessionSearchQuery::try_new(data).unwrap())
            .await,
        Err(Error::Conflict)
    ));
    assert!(
        reader
            .search(&query("cafe OR noir", 10))
            .await
            .unwrap()
            .hits
            .is_empty()
    );
    assert!(
        reader
            .search(&query("\" OR *", 10))
            .await
            .unwrap()
            .hits
            .is_empty()
    );
}

#[tokio::test]
async fn search_validates_types_and_fails_without_partial_results() {
    for patch in [
        serde_json::json!({"text":" \u{feff}\t"}),
        serde_json::json!({"text":"a\u{0}"}),
        serde_json::json!({"snippet_chars":0}),
        serde_json::json!({"snippet_chars":2001}),
        serde_json::json!({"sessions":{"principal":"p","tenant":"t","limit":0}}),
        serde_json::json!({"sessions":{"principal":"p","tenant":"t","limit":1,"after":"a"}}),
    ] {
        let mut value = serde_json::to_value(query("a", 10)).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(serde_json::from_value::<SessionSearchQuery>(value).is_err());
    }
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    save(&store, "a", &["word"]).await;
    let reader = FileStoreReader::try_with_limit(root.path(), 1).unwrap();
    assert!(reader.search(&query("word", 10)).await.is_err());
    std::fs::write(
        store.revision_path(
            &Scope::try_new(ScopeData {
                principal: "p".into(),
                tenant: "t".into(),
                session: "a".into(),
            })
            .unwrap()
            .key()
            .unwrap(),
            1,
        ),
        b"{}",
    )
    .unwrap();
    assert!(
        FileStoreReader::try_new(root.path())
            .unwrap()
            .search(&query("word", 10))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn shared_pinned_fts5_sql_and_excerpt_fixtures() {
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
                .map(|v| v.as_str().unwrap())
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
        for case in fixtures["cases"].as_array().unwrap() {
            let mut data = query(case["text"].as_str().unwrap(), 100).into_data();
            data.snippet_chars = case["snippet_chars"].as_u64().unwrap() as usize;
            let page = reader
                .search(&SessionSearchQuery::try_new(data).unwrap())
                .await
                .unwrap();
            let actual: Vec<_> = page
            .hits
            .iter()
            .map(|h| {
                serde_json::json!({
                    "id":h.session.scope.session,"index":h.message_index,"matches":h.match_count,
                    "chars":h.document_chars,"snippet":h.snippet,
                })
            })
            .collect();
            assert_eq!(
                serde_json::json!(actual),
                case["expected"],
                "{} / {}",
                case["text"],
                case["snippet_chars"]
            );
        }
    }
}

#[tokio::test]
async fn semantic_fields_filters_and_tenant_isolation() {
    let root = tempfile::tempdir().unwrap();
    let store = FileStore::try_new(root.path()).unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "a".into(),
    })
    .unwrap();
    let key = scope.key().unwrap();
    let cp = Checkpoint::try_new(CheckpointData {
        session_scope:Some(scope), turn:7,created_at_ms:Some(123),skill_catalog_published:true,
        messages:vec![Message::try_new(MessageData::User {text:"visible user".into()}).expect("valid message"),
            Message::try_new(MessageData::Assistant {text:"visible assistant".into(),calls:vec![ToolCall::try_call("c","find",serde_json::json!({"q":"argumentneedle"})).unwrap()],replay:None,reasoning:Some(ModelReasoning::try_new(ModelReasoningData {text:"reasoningneedle".into()}).unwrap())}).expect("valid message"),
            Message::try_new(MessageData::Tool {call_id:"c".into(),read_only:true,result:ToolResult::try_new(ToolResultData {
                content:vec![serde_json::json!({"type":"text","text":"visible tool"}),serde_json::json!({"type":"image","text":"binaryneedle","data":"binaryneedle"})],
                structured_content:Some(serde_json::json!({"opaque":"opaqueneedle"})),value:None,meta:None,model_text:Some("modelneedle".into()),additional_contexts:vec![],concludes_turn:false,is_error:false,
            }).unwrap()}).expect("valid message"),Message::try_new(MessageData::Context {text:"visible context".into()}).expect("valid message"), Message::try_new(MessageData::SkillCatalog {
                catalog:SkillCatalog::try_new(SkillCatalogData {entries:vec![SkillCatalogEntry::try_new(SkillCatalogEntryData {name:"sample".into(),description:"catalogneedle".into()}).unwrap()],update:false}).unwrap()
            }).expect("valid message")],
        ..Default::default()
    }).unwrap();
    store.save(&key, 0, &cp).await.unwrap();
    let mut other = cp.to_data();
    let mut scope = other.session_scope.take().unwrap().into_data();
    scope.tenant = "other".into();
    other.session_scope = Some(Scope::try_new(scope).unwrap());
    other.messages = vec![
        Message::try_new(MessageData::User {
            text: "foreignneedle".into(),
        })
        .expect("valid message"),
    ];
    let other = Checkpoint::try_new(other).unwrap();
    store
        .save(
            &other.session_scope.as_ref().unwrap().key().unwrap(),
            0,
            &other,
        )
        .await
        .unwrap();
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    for word in [
        "binaryneedle",
        "opaqueneedle",
        "modelneedle",
        "foreignneedle",
        "reasoningneedle",
    ] {
        assert!(
            reader
                .search(&query(word, 10))
                .await
                .unwrap()
                .hits
                .is_empty(),
            "{word}"
        );
    }
    assert_eq!(
        reader
            .search(&query("argumentneedle", 10))
            .await
            .unwrap()
            .hits[0]
            .kind,
        SessionSearchKind::Assistant
    );
    assert_eq!(
        reader
            .search(&query("catalogneedle", 10))
            .await
            .unwrap()
            .hits[0]
            .kind,
        SessionSearchKind::SkillCatalog
    );
    for (kind, index) in [
        (SessionSearchKind::User, 0),
        (SessionSearchKind::Assistant, 1),
        (SessionSearchKind::Tool, 2),
        (SessionSearchKind::Context, 3),
    ] {
        let mut raw = query("visible", 10).into_data();
        raw.kinds = Some(vec![kind]);
        let page = reader
            .search(&SessionSearchQuery::try_new(raw).unwrap())
            .await
            .unwrap();
        assert_eq!(page.hits[0].message_index, index);
    }
    let mut raw = query("visible", 10).into_data();
    let mut filter = raw.sessions.to_data();
    filter.cwds = Some(vec![None]);
    filter.min_turn = Some(7);
    filter.max_turn = Some(7);
    filter.created_from_ms = Some(123);
    filter.created_to_ms = Some(123);
    filter.session_ids = Some(vec!["a".into()]);
    raw.sessions = SessionListQuery::try_new(filter.clone()).unwrap();
    assert_eq!(
        reader
            .search(&SessionSearchQuery::try_new(raw.clone()).unwrap())
            .await
            .unwrap()
            .hits
            .len(),
        1
    );
    filter.session_ids = Some(vec![]);
    raw.sessions = SessionListQuery::try_new(filter).unwrap();
    assert!(
        reader
            .search(&SessionSearchQuery::try_new(raw).unwrap())
            .await
            .unwrap()
            .hits
            .is_empty()
    );
}

#[derive(Clone, Debug)]
enum SearchOp {
    Replace(u8, Vec<u8>),
    Append(u8, Vec<u8>),
    Prune(u8),
    RejectCas(u8),
    Reopen,
}
fn search_op() -> impl proptest::strategy::Strategy<Value = SearchOp> {
    use proptest::prelude::*;
    prop_oneof![
        (0u8..3, proptest::collection::vec(0u8..3, 1..9))
            .prop_map(|(i, w)| SearchOp::Replace(i, w)),
        (0u8..3, proptest::collection::vec(0u8..3, 1..9)).prop_map(|(i, w)| SearchOp::Append(i, w)),
        (0u8..3).prop_map(SearchOp::Prune),
        (0u8..3).prop_map(SearchOp::RejectCas),
        Just(SearchOp::Reopen),
    ]
}
fn disk_tree(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    fn visit(
        root: &std::path::Path,
        path: &std::path::Path,
        out: &mut std::collections::BTreeMap<std::path::PathBuf, Vec<u8>>,
    ) {
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &entry.path(), out);
            } else {
                out.insert(
                    entry.path().strip_prefix(root).unwrap().to_path_buf(),
                    std::fs::read(entry.path()).unwrap(),
                );
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    visit(root, root, &mut out);
    out
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config { cases:64, ..Default::default() })]
    #[test]
    fn persisted_search_tracks_mixed_histories(ops in proptest::collection::vec(search_op(),1..25)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let root=tempfile::tempdir().unwrap();
            let store=FileStore::try_new(root.path()).unwrap();
            let mut reader=FileStoreReader::try_new(root.path()).unwrap();
            // Independent model: raw user strings and accepted-write count.
            let mut model=std::collections::BTreeMap::<String,(u64,Vec<String>)>::new();
            let mut previous_cursor:Option<SessionSearchCursor>=None;
            let mut message_cursors=std::collections::BTreeMap::<String,(u64,SessionSearchCursor)>::new();
            for (step,op) in ops.iter().enumerate() {
                let before=disk_tree(root.path());
                let mut changed=false;
                match op {
                    SearchOp::Reopen => { reader=FileStoreReader::try_new(root.path()).unwrap(); }
                    SearchOp::RejectCas(id) => {
                        let id=format!("s{id}");
                        let scope=Scope::try_new(ScopeData {principal:"p".into(),tenant:"t".into(),session:id.clone()}).unwrap();
                        let cp=Checkpoint::try_new(CheckpointData {session_scope:Some(scope.clone()),..Default::default()}).unwrap();
                        let revision=model.get(&id).map_or(0,|v|v.0);
                        assert!(matches!(store.save(&scope.key().unwrap(),revision+1,&cp).await,Err(Error::Conflict)),"step {step}: {op:?}");
                        // Creating a CAS lock on first rejection is a store detail;
                        // no head or revision payload may change.
                        let after=disk_tree(root.path());
                        for (path,bytes) in &before { assert_eq!(after.get(path),Some(bytes),"step {step}: {op:?}"); }
                        assert!(after.keys().filter(|p| !before.contains_key(*p)).all(|p| p.file_name().unwrap()==".lock"));
                    }
                    SearchOp::Replace(id,words) | SearchOp::Append(id,words) => {
                        let id=format!("s{id}");
                        let text=words.iter().map(|w|match w {0=>"red",1=>"blue",_=>"green"}).collect::<Vec<_>>().join(" ");
                        let mut texts=if matches!(op,SearchOp::Append(..)) {model.get(&id).map_or_else(Vec::new,|v|v.1.clone())} else {Vec::new()};
                        texts.push(text);
                        save(&store,&id,&texts.iter().map(String::as_str).collect::<Vec<_>>()).await;
                        let revision=model.get(&id).map_or(1,|v|v.0+1);
                        model.insert(id,(revision,texts));changed=true;
                    }
                    SearchOp::Prune(id) => {
                        let id=format!("s{id}");
                        let mut texts=model.get(&id).map_or_else(Vec::new,|v|v.1.clone());
                        if !texts.is_empty() {texts.remove(0);}
                        save(&store,&id,&texts.iter().map(String::as_str).collect::<Vec<_>>()).await;
                        let revision=model.get(&id).map_or(1,|v|v.0+1);
                        model.insert(id,(revision,texts));changed=true;
                    }
                }
                for (id,(revision,texts)) in &model {
                    let scope=Scope::try_new(ScopeData {principal:"p".into(),tenant:"t".into(),session:id.clone()}).unwrap();
                    let cp=store.load(&scope.key().unwrap()).await.unwrap().unwrap();
                    assert_eq!(cp.revision,*revision,"step {step}: {op:?}");
                    let stored:Vec<_>=cp.messages.iter().map(|m| match m.as_ref() {MessageData::User{text}=>text.clone(),_=>panic!("unexpected stored kind")}).collect();
                    assert_eq!(&stored,texts,"step {step}: {op:?}");
                }
                let before_search=disk_tree(root.path());
                if let Some(cursor)=previous_cursor.take() {
                    let mut q=query("red",1).into_data();q.cursor=Some(cursor);
                    let result=reader.search(&SessionSearchQuery::try_new(q).unwrap()).await;
                    if changed {assert!(matches!(result,Err(Error::Conflict)),"step {step}: {op:?}");}
                    else {assert!(result.is_ok(),"step {step}: {op:?}");}
                }
                let mut expected=Vec::new();
                for (id,(revision,texts)) in &model {
                    let mut candidates:Vec<_>=texts.iter().enumerate().filter_map(|(index,text)| {
                        let count=text.split(' ').filter(|s|*s=="red").count();
                        (count>0).then_some((count,text.len(),index,text.clone()))
                    }).collect();
                    candidates.sort_by_key(|(count,len,index,_)|(std::cmp::Reverse(*count),*len,std::cmp::Reverse(*index)));
                    let message_query = || SessionMessageSearchQueryData {
                        scope: Scope::try_new(ScopeData {principal:"p".into(),tenant:"t".into(),session:id.clone()}).unwrap(),
                        text:"red".into(), kinds:None, limit:1, snippet_chars:240, cursor:None,
                    };
                    if let Some((old_revision,cursor))=message_cursors.remove(id) {
                        let mut raw=message_query(); raw.cursor=Some(cursor);
                        let result=reader.search_messages(&SessionMessageSearchQuery::try_new(raw).unwrap()).await;
                        if old_revision != *revision { assert!(matches!(result,Err(Error::Conflict)),"step {step}: {op:?}"); }
                        else { assert!(result.is_ok(),"step {step}: {op:?}"); }
                    }
                    let mut actual_messages=Vec::new(); let mut cursor=None;
                    loop {
                        let mut raw=message_query(); raw.cursor=cursor;
                        let page=reader.search_messages(&SessionMessageSearchQuery::try_new(raw).unwrap()).await.unwrap().unwrap();
                        assert_eq!(page.session.revision,*revision);
                        for hit in &page.hits { actual_messages.push((hit.match_count,hit.document_chars,hit.message_index,hit.snippet.clone())); }
                        if actual_messages.len()==1 && let Some(c)=&page.next_cursor { message_cursors.insert(id.clone(),(*revision,c.clone())); }
                        cursor=page.next_cursor.clone(); if cursor.is_none() {break;}
                        assert!(actual_messages.len()<=texts.len(),"message cursor failed to progress at step {step}: {op:?}");
                        reader=FileStoreReader::try_new(root.path()).unwrap();
                    }
                    assert_eq!(actual_messages,candidates,"messages at step {step}: {op:?}, model {model:?}");
                    if let Some((count,len,index,text))=candidates.first() {expected.push((id.clone(),*count,*len,*index,text.clone()));}
                }
                expected.sort_by_key(|(id,count,len,index,_)|(std::cmp::Reverse(*count),*len,id.clone(),std::cmp::Reverse(*index)));
                let mut actual=Vec::new();let mut cursor=None;
                loop {
                    let mut q=query("red",1).into_data();q.cursor=cursor;
                    let page=reader.search(&SessionSearchQuery::try_new(q).unwrap()).await.unwrap();
                    for hit in &page.hits {actual.push((hit.session.scope.session.clone(),hit.match_count,hit.document_chars,hit.message_index,hit.snippet.clone()));}
                    if actual.len()==1 {previous_cursor=page.next_cursor.clone();}
                    cursor=page.next_cursor.clone();if cursor.is_none(){break;}
                    reader=FileStoreReader::try_new(root.path()).unwrap();
                    assert!(actual.len()<=3,"cursor failed to progress");
                }
                assert_eq!(actual,expected,"step {step}: {op:?}, model {model:?}");
                assert_eq!(disk_tree(root.path()),before_search,"search wrote files at step {step}: {op:?}");
            }
        });
    }
}

#[test]
fn invalid_cursors_hits_and_pages_cannot_be_constructed_or_deserialized() {
    let cursor = SessionSearchCursorData {
        request_digest: digest("request"),
        corpus_digest: digest("corpus"),
        offset: 1,
    };
    for raw in [
        SessionSearchCursorData {
            offset: 0,
            ..cursor.clone()
        },
        SessionSearchCursorData {
            offset: 250_001,
            ..cursor.clone()
        },
        SessionSearchCursorData {
            request_digest: "BAD".into(),
            ..cursor.clone()
        },
    ] {
        assert!(SessionSearchCursor::try_new(raw.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionSearchCursor>(serde_json::to_value(raw).unwrap())
                .is_err()
        );
    }
    let summary = SessionSummary::try_new(SessionSummaryData {
        scope: Scope::try_new(ScopeData {
            principal: "p".into(),
            tenant: "t".into(),
            session: "s".into(),
        })
        .unwrap(),
        revision: 1,
        turn: 0,
        cwd: None,
        created_at_ms: None,
    })
    .unwrap();
    let hit = SessionSearchHitData {
        session: summary,
        message_index: 0,
        kind: SessionSearchKind::User,
        snippet: "word".into(),
        match_count: 1,
        document_chars: 4,
    };
    for raw in [
        SessionSearchHitData {
            match_count: 0,
            ..hit.clone()
        },
        SessionSearchHitData {
            document_chars: 0,
            ..hit.clone()
        },
        SessionSearchHitData {
            snippet: "\u{fdd0}word".into(),
            ..hit.clone()
        },
        SessionSearchHitData {
            snippet: "x".repeat(2001),
            ..hit.clone()
        },
    ] {
        assert!(SessionSearchHit::try_new(raw.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionSearchHit>(serde_json::to_value(raw).unwrap()).is_err()
        );
    }
    let hit = SessionSearchHit::try_new(hit).unwrap();
    for raw in [
        SessionSearchPageData {
            hits: vec![hit.clone(), hit],
            next_cursor: None,
        },
        SessionSearchPageData {
            hits: vec![],
            next_cursor: Some(SessionSearchCursor::try_new(cursor).unwrap()),
        },
    ] {
        assert!(SessionSearchPage::try_new(raw.clone()).is_err());
        assert!(
            serde_json::from_value::<SessionSearchPage>(serde_json::to_value(raw).unwrap())
                .is_err()
        );
    }
    let mut raw = query("word", 1).into_data();
    raw.text = "\u{feff}".into();
    assert!(SessionSearchQuery::try_new(raw).is_err());
}

#[test]
fn query_construction_rejects_a_cursor_for_different_conditions() {
    let mut raw = query("needle", 1).into_data();
    raw.cursor = Some(
        SessionSearchCursor::try_new(SessionSearchCursorData {
            request_digest: query("other", 1).request_digest(),
            corpus_digest: digest("corpus"),
            offset: 1,
        })
        .unwrap(),
    );
    assert!(SessionSearchQuery::try_new(raw.clone()).is_err());
    assert!(
        serde_json::from_value::<SessionSearchQuery>(serde_json::to_value(raw).unwrap()).is_err()
    );
}

#[tokio::test]
async fn prepared_search_preserves_results_cursors_and_authoritative_source_checks() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let store = FileStore::try_new(&state).unwrap();
    save(&store, "a", &["red"]).await;
    save(&store, "b", &["red red"]).await;
    let cache =
        kirin_search::PreparedSearchCache::try_new(root.path().join("search.sqlite")).unwrap();
    assert!(
        FileStoreReader::try_new(&state)
            .unwrap()
            .try_with_prepared_search(
                kirin_search::PreparedSearchCache::try_new(state.join("index.sqlite")).unwrap()
            )
            .is_err()
    );
    let plain = FileStoreReader::try_new(&state).unwrap();
    let cached = plain
        .clone()
        .try_with_prepared_search(cache.clone())
        .unwrap();
    assert!(!cache.path().exists());
    let expected = plain.search(&query("red", 1)).await.unwrap();
    assert_eq!(cached.search(&query("red", 1)).await.unwrap(), expected);
    assert!(cache.path().is_file());
    let mut next = query("red", 1).into_data();
    next.cursor = expected.next_cursor.clone();
    let next = SessionSearchQuery::try_new(next).unwrap();
    let reopened = FileStoreReader::try_new(&state)
        .unwrap()
        .try_with_prepared_search(cache)
        .unwrap();
    assert_eq!(
        reopened.search(&next).await.unwrap(),
        plain.search(&next).await.unwrap()
    );
    save(&store, "a", &["blue"]).await;
    assert!(matches!(reopened.search(&next).await, Err(Error::Conflict)));
    assert_eq!(
        reopened.search(&query("blue", 10)).await.unwrap(),
        plain.search(&query("blue", 10)).await.unwrap()
    );
    let exact: SessionMessageSearchQuery = serde_json::from_value(serde_json::json!({
        "scope":{"principal":"p","tenant":"t","session":"b"},"text":"red","limit":10,"snippet_chars":240
    }))
    .unwrap();
    assert_eq!(
        reopened.search_messages(&exact).await.unwrap(),
        plain.search_messages(&exact).await.unwrap()
    );
    let red_query = query("red", 10);
    let blue_query = query("blue", 10);
    let (red, blue) = tokio::join!(reopened.search(&red_query), reopened.search(&blue_query));
    assert_eq!(red.unwrap().hits.len(), 1);
    assert_eq!(blue.unwrap().hits.len(), 1);
    // A warm derived index cannot hide source corruption.
    let scope: Scope =
        serde_json::from_value(serde_json::json!({"principal":"p","tenant":"t","session":"a"}))
            .unwrap();
    let head = state.join(digest(scope.key().unwrap())).join("head.json");
    assert!(head.is_file());
    std::fs::write(head, b"corrupt").unwrap();
    assert!(reopened.search(&query("blue", 10)).await.is_err());
}
