#![cfg(unix)]
use kirin_core::{Error, Scope, ScopeData, ToolCall};
use kirin_spill::{LocalSpillStore, SpillRequest, SpillSearch, SpillStore};
use proptest::prelude::*;
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

struct ShortReader;
#[async_trait::async_trait]
impl kirin_spill::SpillReader for ShortReader {
    async fn read_text(
        &self,
        request: &kirin_spill::SpillRead,
    ) -> kirin_core::Result<kirin_spill::SpillPage> {
        kirin_spill::SpillPage::try_new("ab".into(), request.offset(), 10)
    }
}
#[tokio::test]
async fn refuses_to_skip_a_match_when_an_adapter_returns_insufficient_overlap() {
    let request = SpillSearch::try_new(scope("s"), "opaque".into(), "abc".into(), 0, 6).unwrap();
    assert!(matches!(
        request.search(&ShortReader).await,
        Err(Error::Integrity)
    ));
}

fn scope(session: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: session.into(),
    })
    .unwrap()
}
async fn save(store: &LocalSpillStore, text: &str) -> String {
    store
        .save_text(
            &SpillRequest::try_new(
                scope("s"),
                ToolCall::try_call("c", "fetch", json!({})).unwrap(),
                text.into(),
            )
            .unwrap(),
        )
        .await
        .unwrap()
        .locator()
        .into()
}
async fn matches(store: &LocalSpillStore, locator: &str, query: &str, limit: usize) -> Vec<usize> {
    let mut offset = 0;
    let mut found = vec![];
    for _ in 0..2048 {
        let page = SpillSearch::try_new(scope("s"), locator.into(), query.into(), offset, limit)
            .unwrap()
            .search(store)
            .await
            .unwrap();
        assert_eq!(page.offset(), offset);
        if let Some(hit) = page.hit() {
            found.push(hit.start());
            assert_eq!(hit.end(), hit.start() + query.len());
        }
        assert!(page.next_offset() > offset || offset == page.total_bytes());
        if page.is_eof() {
            return found;
        }
        offset = page.next_offset();
    }
    panic!("search failed to terminate")
}
#[tokio::test]
async fn searches_across_unicode_page_boundaries_and_preserves_overlapping_matches() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalSpillStore::try_new(dir.path().join("spills")).unwrap();
    for (text, query) in [
        ("xx日🦀日🦀日zz", "日🦀日"),
        ("aaaaa", "aaa"),
        ("x[.*\\x[.*\\", "[.*\\"),
        ("a\0b\0b", "\0b"),
        ("日本語", "missing"),
        ("", "日"),
    ] {
        let locator = save(&store, text).await;
        let expected: Vec<_> = text
            .char_indices()
            .filter(|(i, _)| text[*i..].starts_with(query))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            matches(&store, &locator, query, (query.len() + 3).max(4)).await,
            expected
        );
        assert_eq!(fs::read_to_string(&locator).unwrap(), text);
        let foreign = SpillSearch::try_new(scope("foreign"), locator, query.into(), 0, 64).unwrap();
        assert!(foreign.search(&store).await.is_err());
    }
}
#[tokio::test]
async fn validates_queries_windows_and_utf8_offsets_before_search() {
    for (query, offset, limit) in [
        ("".into(), 0, 64),
        ("x".repeat(1025), 0, 65536),
        ("日".into(), 0, 5),
        ("x".into(), 0, 65537),
        ("x".into(), 16777217, 64),
    ] {
        assert!(SpillSearch::try_new(scope("s"), "locator".into(), query, offset, limit).is_err());
    }
    let dir = tempfile::tempdir().unwrap();
    let store = LocalSpillStore::try_new(dir.path().join("spills")).unwrap();
    let locator = save(&store, "日本語").await;
    assert!(matches!(
        SpillSearch::try_new(scope("s"), locator, "語".into(), 1, 64)
            .unwrap()
            .search(&store)
            .await,
        Err(Error::Integrity)
    ));
}

#[derive(Clone, Debug)]
enum Op {
    Save(String),
    Search(String, usize),
    Reopen,
    Public(bool),
}
fn text() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        prop_oneof![
            Just('a'),
            Just('b'),
            Just('日'),
            Just('🦀'),
            Just('\0'),
            any::<char>()
        ],
        0..40,
    )
    .prop_map(|v| v.into_iter().collect())
}
fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        text().prop_map(Op::Save),
        (
            prop_oneof![
                Just("a".into()),
                Just("aa".into()),
                Just("日🦀".into()),
                Just("\0".into()),
                text().prop_map(|s| if s.is_empty() { "a".into() } else { s })
            ],
            0usize..16
        )
            .prop_map(|(q, n)| Op::Search(q, n)),
        Just(Op::Reopen),
        any::<bool>().prop_map(Op::Public)
    ]
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn stateful_literal_search_model(ops in proptest::collection::vec(op(),1..21)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let dir=tempfile::tempdir().unwrap(); let root=dir.path().join("spills");
            let mut store=LocalSpillStore::try_new(&root).unwrap();
            let mut artifacts=vec![(save(&store,"aa日🦀日🦀\0seed").await,"aa日🦀日🦀\0seed".to_owned())];
            let session=Path::new(&artifacts[0].0).parent().unwrap().to_owned();
            let mut public=false;
            for command in ops {
                match command {
                    Op::Save(text)=> {
                        let result=store.save_text(&SpillRequest::try_new(scope("s"),ToolCall::try_call("c","fetch",json!({})).unwrap(),text.clone()).unwrap()).await;
                        if public { prop_assert!(matches!(result,Err(Error::Invalid(_)))); }
                        else { artifacts.push((result.unwrap().locator().into(),text)); }
                    }
                    Op::Search(query,n)=> {
                        let limit=(query.len()+3).max(4)+n;
                        for (locator,text) in &artifacts {
                            if public {
                                prop_assert!(matches!(SpillSearch::try_new(scope("s"),locator.clone(),query.clone(),0,limit).unwrap().search(&store).await,Err(Error::Invalid(_))));
                            } else {
                                let expected:Vec<_>=text.char_indices().filter(|(i,_)|text[*i..].starts_with(&query)).map(|(i,_)|i).collect();
                                prop_assert_eq!(matches(&store,locator,&query,limit).await,expected);
                            }
                        }
                    }
                    Op::Reopen=>store=LocalSpillStore::try_new(&root).unwrap(),
                    Op::Public(value)=> { public=value; fs::set_permissions(&session,fs::Permissions::from_mode(if public{0o755}else{0o700})).unwrap(); }
                }
                for (locator,text) in &artifacts { prop_assert_eq!(fs::read_to_string(locator).unwrap(),text.as_str()); }
                prop_assert_eq!(fs::read_dir(&session).unwrap().count(),artifacts.len());
            }
            Ok(())
        })?;
    }
}
