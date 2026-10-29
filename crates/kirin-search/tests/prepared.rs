use kirin_core::*;
use kirin_search::{PreparedSearchCache, SearchIndex};
use proptest::strategy::Strategy;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn checkpoint(id: &str, text: &str) -> Checkpoint {
    Checkpoint::try_new(CheckpointData {
        revision: 1,
        session_scope: Some(
            Scope::try_new(ScopeData {
                principal: "p".into(),
                tenant: "t".into(),
                session: id.into(),
            })
            .unwrap(),
        ),
        messages: vec![
            Message::try_new(MessageData::User { text: text.into() }).expect("valid message"),
        ],
        ..Default::default()
    })
    .unwrap()
}
fn durable(cp: &Checkpoint) -> SessionRecord {
    let mut data = SessionRecord::try_live(cp, true).unwrap().into_data();
    data.live = false;
    SessionRecord::try_new(data).unwrap()
}
fn open(cache: &PreparedSearchCache) -> SearchIndex {
    SearchIndex::try_prepared(cache, Arc::new(|| Ok(()))).unwrap()
}
fn insert(index: &mut SearchIndex, id: &str, text: &str) {
    let cp = checkpoint(id, text);
    index.insert(&cp, durable(&cp), None).unwrap();
}
fn hits(index: &SearchIndex, text: &str) -> Vec<String> {
    let mut hits = vec![];
    index
        .visit_matches(text, 80, |h| hits.push(h.session.scope.session.clone()))
        .unwrap();
    hits.sort();
    hits
}
fn manifest(path: &std::path::Path) -> Vec<(String, String)> {
    let db = rusqlite::Connection::open(path).unwrap();
    db.prepare("SELECT session_id, fingerprint FROM prepared_sessions ORDER BY session_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap()
}

#[test]
fn cache_reuses_unchanged_sources_and_atomically_replaces_and_removes() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("search.sqlite");
    let cache = PreparedSearchCache::try_new(&path).unwrap();
    assert!(!path.exists());
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "red");
        insert(&mut index, "b", "red red");
        assert_eq!(hits(&index, "red"), ["a", "b"]);
        let stats = index.prepared_stats().unwrap();
        assert_eq!(
            (
                stats.inserted(),
                stats.replaced(),
                stats.reused(),
                stats.removed()
            ),
            (2, 0, 0, 0)
        );
        assert!(matches!(
            index.insert(
                &checkpoint("c", "red"),
                durable(&checkpoint("c", "red")),
                None
            ),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            index.visit_matches("red", 80, |_| {}),
            Err(Error::Invalid(_))
        ));
    }
    let saved = manifest(&path);
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "red");
        insert(&mut index, "b", "red red");
        assert_eq!(hits(&index, "red"), ["a", "b"]);
        assert_eq!(index.prepared_stats().unwrap().reused(), 2);
    }
    assert_eq!(manifest(&path), saved);
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "blue");
        assert!(hits(&index, "red").is_empty());
        let stats = index.prepared_stats().unwrap();
        assert_eq!(
            (
                stats.inserted(),
                stats.replaced(),
                stats.reused(),
                stats.removed()
            ),
            (0, 1, 0, 1)
        );
    }
    let mut index = open(&cache);
    insert(&mut index, "a", "blue");
    assert_eq!(hits(&index, "blue"), ["a"]);
    assert_eq!(manifest(&path).len(), 1);
}

#[test]
fn cancelled_or_dropped_reconciliation_keeps_last_committed_cache() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("search.sqlite");
    let cache = PreparedSearchCache::try_new(&path).unwrap();
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "red");
        hits(&index, "red");
    }
    let saved = manifest(&path);
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let flag = cancelled.clone();
        let mut index = SearchIndex::try_prepared(
            &cache,
            Arc::new(move || {
                if flag.load(Ordering::Acquire) {
                    Err(Error::Cancelled)
                } else {
                    Ok(())
                }
            }),
        )
        .unwrap();
        insert(&mut index, "a", "blue");
        cancelled.store(true, Ordering::Release);
        assert!(matches!(
            index.visit_matches("blue", 80, |_| {}),
            Err(Error::Cancelled)
        ));
    }
    assert_eq!(manifest(&path), saved);
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "blue");
    }
    assert_eq!(manifest(&path), saved);
    let mut index = open(&cache);
    insert(&mut index, "a", "red");
    assert_eq!(hits(&index, "red"), ["a"]);
    assert_eq!(index.prepared_stats().unwrap().reused(), 1);
}

#[test]
fn cache_is_checked_and_never_overwrites_an_unrelated_database() {
    let root = tempfile::tempdir().unwrap();
    assert!(PreparedSearchCache::try_new("").is_err());
    assert!(PreparedSearchCache::try_new(root.path()).is_err());
    assert!(PreparedSearchCache::try_new(root.path().join("missing/index.sqlite")).is_err());
    let path = root.path().join("other.sqlite");
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE private(value TEXT); INSERT INTO private VALUES('keep')")
            .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let cache = PreparedSearchCache::try_new(&path).unwrap();
    assert!(matches!(
        SearchIndex::try_prepared(&cache, Arc::new(|| Ok(()))),
        Err(Error::Integrity)
    ));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    #[cfg(unix)]
    {
        let link = root.path().join("link.sqlite");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(PreparedSearchCache::try_new(link).is_err());
    }
}

#[test]
fn cached_text_tampering_is_rejected_even_when_fts_is_consistent() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("search.sqlite");
    let cache = PreparedSearchCache::try_new(&path).unwrap();
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "red");
        hits(&index, "red");
    }
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE documents SET text='injected' WHERE session_id='a'",
            [],
        )
        .unwrap();
    }
    let mut index = open(&cache);
    let cp = checkpoint("a", "red");
    assert!(matches!(
        index.insert(&cp, durable(&cp), None),
        Err(Error::Integrity)
    ));
}

#[test]
fn simultaneous_handles_cannot_publish_mixed_corpora() {
    let root = tempfile::tempdir().unwrap();
    let cache = PreparedSearchCache::try_new(root.path().join("search.sqlite")).unwrap();
    let mut first = open(&cache);
    insert(&mut first, "a", "red");
    assert!(SearchIndex::try_prepared(&cache, Arc::new(|| Ok(()))).is_err());
    assert_eq!(hits(&first, "red"), ["a"]);
    let mut second = open(&cache);
    insert(&mut second, "b", "blue");
    assert_eq!(hits(&second, "blue"), ["b"]);
}

#[derive(Clone, Debug)]
enum Op {
    Put(u8, bool),
    Remove(u8),
    Reopen,
    Cancel(u8),
    Empty,
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn prepared_cache_follows_replacement_removal_and_rollback_histories(
        ops in proptest::collection::vec(proptest::prop_oneof![
            5=>(0u8..3,proptest::bool::ANY).prop_map(|(id,blue)|Op::Put(id,blue)),
            2=>(0u8..3).prop_map(Op::Remove),
            1=>proptest::strategy::Just(Op::Reopen),
            2=>(0u8..3).prop_map(Op::Cancel),
            1=>proptest::strategy::Just(Op::Empty),
        ],1..25)
    ) {
        let root=tempfile::tempdir().unwrap();
        let path=root.path().join("search.sqlite");
        let mut cache=PreparedSearchCache::try_new(&path).unwrap();
        let mut model=BTreeMap::new();
        {let index=open(&cache);hits(&index,"red");}
        for (step,op) in ops.iter().enumerate() {
            match op {
                Op::Put(id,blue)=>{model.insert(*id,*blue);},
                Op::Remove(id)=>{model.remove(id);},
                Op::Empty=>model.clear(),
                Op::Reopen=>cache=PreparedSearchCache::try_new(&path).unwrap(),
                Op::Cancel(id)=>{
                    let before=manifest(&path);
                    {let mut index=open(&cache);insert(&mut index,&format!("s{id}"),"unpublished");}
                    proptest::prop_assert_eq!(manifest(&path),before,"step {} {:?}",step,op);
                }
            }
            for blue in [false,true] {
                let text=if blue{"blue"}else{"red"};
                let mut index=open(&cache);
                for (id,blue) in &model {insert(&mut index,&format!("s{id}"),if *blue{"blue"}else{"red"});}
                let expected=model.iter().filter(|(_,b)|**b==blue).map(|(id,_)|format!("s{id}")).collect::<Vec<_>>();
                proptest::prop_assert_eq!(hits(&index,text),expected,"step {} {:?}",step,op);
                let persisted=manifest(&path).into_iter().map(|(id,_)|id).collect::<Vec<_>>();
                let expected_ids=model.keys().map(|id|format!("s{id}")).collect::<Vec<_>>();
                proptest::prop_assert_eq!(persisted,expected_ids,"step {} {:?}",step,op);
            }
        }
    }
}

#[test]
fn live_text_is_searchable_but_never_stored_in_the_persistent_index() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("search.sqlite");
    let cache = PreparedSearchCache::try_new(&path).unwrap();
    let cp = checkpoint("live", "unsaved_secret");
    let mut index = open(&cache);
    insert(&mut index, "saved", "red");
    index
        .insert(&cp, SessionRecord::try_live(&cp, true).unwrap(), None)
        .unwrap();
    assert_eq!(hits(&index, "unsaved_secret"), ["live"]);
    drop(index);
    assert_eq!(
        manifest(&path).into_iter().map(|r| r.0).collect::<Vec<_>>(),
        ["saved"]
    );
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM documents WHERE session_id='live'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    let bytes = std::fs::read(path).unwrap();
    assert!(
        !bytes
            .windows(b"unsaved_secret".len())
            .any(|w| w == b"unsaved_secret")
    );
}

#[test]
fn cancellation_after_matching_rolls_back_replacements_and_removals() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("search.sqlite");
    let cache = PreparedSearchCache::try_new(&path).unwrap();
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "red");
        insert(&mut index, "b", "red");
        hits(&index, "red");
    }
    let saved = manifest(&path);
    let flag = Arc::new(AtomicBool::new(false));
    {
        let cancelled = flag.clone();
        let mut index = SearchIndex::try_prepared(
            &cache,
            Arc::new(move || {
                if cancelled.load(Ordering::Acquire) {
                    Err(Error::Cancelled)
                } else {
                    Ok(())
                }
            }),
        )
        .unwrap();
        insert(&mut index, "a", "blue");
        assert!(matches!(
            index.visit_matches("blue", 80, |_| flag.store(true, Ordering::Release)),
            Err(Error::Cancelled)
        ));
    }
    assert_eq!(manifest(&path), saved);
    let mut index = open(&cache);
    insert(&mut index, "a", "red");
    insert(&mut index, "b", "red");
    assert_eq!(hits(&index, "red"), ["a", "b"]);
}

#[test]
fn a_corrupted_document_mapping_is_rejected_before_reuse() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("index.sqlite");
    let cache = PreparedSearchCache::try_new(&path).unwrap();
    {
        let mut index = open(&cache);
        insert(&mut index, "a", "red");
        hits(&index, "red");
    }
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("UPDATE prepared_documents SET message_index=100", [])
            .unwrap();
    }
    assert!(matches!(
        SearchIndex::try_prepared(&cache, Arc::new(|| Ok(()))),
        Err(Error::Integrity)
    ));
}
