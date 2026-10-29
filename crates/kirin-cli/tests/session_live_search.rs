use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
struct ModelStub;
#[async_trait]
impl Model for ModelStub {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: "reply".into(),
            ..Default::default()
        })
    }
}
use kirin_store::{FileStore, FileStoreReader};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn query(text: &str, limit: usize) -> SessionCorpusSearchQuery {
    serde_json::from_value(serde_json::json!({
        "search":{"sessions":{"principal":"p","tenant":"t","limit":limit},
                  "text":text,"snippet_chars":240}
    }))
    .unwrap()
}
fn message_query(id: &str, text: &str, limit: usize) -> SessionLiveMessageSearchQuery {
    serde_json::from_value(serde_json::json!({"search":{
        "scope":{"principal":"p","tenant":"t","session":id},
        "text":text,"limit":limit,"snippet_chars":240
    }}))
    .unwrap()
}
fn runtime(store: Arc<FileStore>) -> Runtime {
    Runtime::try_new_scoped(
        HostData {
            principal: "p".into(),
            tenant: "t".into(),
            system: "help".into(),
            budget: Budget::default(),
        },
        store,
        4,
    )
    .unwrap()
}
async fn invoke(runtime: &Runtime, id: &str, text: &str) {
    runtime
        .invoke(
            InvocationData {
                session: id.into(),
                prompt: Some(text.into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn live_and_cold_search_share_ranking_and_detached_continuation() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(root.path()).unwrap());
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let runtime = runtime(store.clone());
    let a = runtime
        .register_session(
            "a".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let b = runtime
        .register_session(
            "b".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&runtime, "a", "café noir").await;
    invoke(&runtime, "b", "cafe noir cafe noir").await;
    a.dispose().unwrap();
    let page = runtime
        .search_session_corpus(&query("cafe noir", 1), Some(&reader))
        .await
        .unwrap();
    assert_eq!(page.hits[0].session.scope.session, "b");
    assert!(page.hits[0].session.live && page.hits[0].session.persisted);
    assert_eq!(page.hits[0].match_count, 2);
    let mut next = query("cafe noir", 1).to_data();
    next.cursor = page.next_cursor.clone();
    let next = SessionCorpusSearchQuery::try_new(next).unwrap();
    let second = runtime
        .search_session_corpus(&next, Some(&reader))
        .await
        .unwrap();
    assert_eq!(second.hits[0].session.scope.session, "a");
    assert!(!second.hits[0].session.live);
    // An initialized attached session remains searchable without persistence.
    let live_only = runtime
        .search_session_corpus(&query("cafe noir", 20), None)
        .await
        .unwrap();
    assert_eq!(live_only.hits.len(), 1);
    assert!(!live_only.hits[0].session.persisted);
    // Source availability is part of continuation identity, even with equal text.
    b.dispose().unwrap();
    assert!(matches!(
        runtime.search_session_corpus(&next, Some(&reader)).await,
        Err(Error::Conflict)
    ));
    assert!(page.hits[0].session.live);
    // Committed search semantics remain unchanged.
    let committed = reader.search(&query("cafe noir", 20).search).await.unwrap();
    assert_eq!(committed.hits.len(), 2);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn exact_live_message_search_uses_the_selected_cut_and_endpoint_bound_cursor() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(root.path()).unwrap());
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let runtime = runtime(store);
    let a = runtime
        .register_session(
            "a".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&runtime, "a", "word").await;
    invoke(&runtime, "a", "word").await;
    let q = message_query("a", "word", 1);
    let first = runtime
        .search_live_session_messages(&q, Some(&reader))
        .await
        .unwrap()
        .unwrap();
    assert!(first.session.live);
    assert_eq!(first.hits.len(), 1);
    let mut data = q.to_data();
    data.cursor = first.next_cursor.clone();
    let next = SessionLiveMessageSearchQuery::try_new(data).unwrap();
    let second = runtime
        .search_live_session_messages(&next, Some(&reader))
        .await
        .unwrap()
        .unwrap();
    assert!(second.hits[0].message_index < first.hits[0].message_index);
    invoke(&runtime, "a", "other").await;
    assert!(matches!(
        runtime
            .search_live_session_messages(&next, Some(&reader))
            .await,
        Err(Error::Conflict)
    ));
    a.dispose().unwrap();
    let cold = runtime
        .search_live_session_messages(&q, Some(&reader))
        .await
        .unwrap()
        .unwrap();
    assert!(!cold.session.live && cold.session.persisted);
    assert!(
        runtime
            .search_live_session_messages(&message_query("missing", "word", 1), Some(&reader))
            .await
            .unwrap()
            .is_none()
    );
    runtime.shutdown().await.unwrap();
}

fn scope(id: &str) -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: id.into(),
    })
    .unwrap()
}
async fn replace(store: &FileStore, id: &str, text: &str, legacy: bool) {
    let scope = scope(id);
    let key = scope.key().unwrap();
    let old = store.load(&key).await.unwrap();
    let revision = old.as_ref().map_or(0, |c| c.revision);
    let mut data = old.map_or_else(CheckpointData::default, |c| c.into_data());
    data.session_scope = (!legacy).then_some(scope);
    data.created_at_ms = Some(123);
    data.run_journal = None;
    data.messages =
        vec![Message::try_new(MessageData::User { text: text.into() }).expect("valid message")];
    store
        .save(&key, revision, &Checkpoint::try_new(data).unwrap())
        .await
        .unwrap();
}
struct Broken;
#[async_trait]
impl SessionCatalog for Broken {
    async fn list(&self, _: &SessionListQuery) -> Result<SessionPage> {
        Err(Error::Adapter("unavailable".into()))
    }
}
#[async_trait]
impl SessionReader for Broken {
    async fn read(&self, _: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        Err(Error::Adapter("unavailable".into()))
    }
}
#[tokio::test]
async fn exact_live_bypasses_failures_legacy_cold_reads_and_corpus_is_all_or_nothing() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(root.path()).unwrap());
    let reader = FileStoreReader::try_new(root.path()).unwrap();
    let runtime = runtime(store.clone());
    let _a = runtime
        .register_session(
            "a".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&runtime, "a", "red").await;
    assert!(
        runtime
            .search_live_session_messages(&message_query("a", "red", 20), Some(&Broken))
            .await
            .unwrap()
            .unwrap()
            .session
            .live
    );
    assert!(matches!(
        runtime
            .search_session_corpus(&query("red", 20), Some(&Broken))
            .await,
        Err(Error::Adapter(_))
    ));
    replace(&store, "legacy", "red red", true).await;
    let _lease = store
        .acquire(&scope("legacy").key().unwrap())
        .await
        .unwrap();
    let page = runtime
        .search_live_session_messages(&message_query("legacy", "red", 20), Some(&reader))
        .await
        .unwrap()
        .unwrap();
    assert!(!page.session.live && page.session.persisted);
    assert_eq!(page.hits[0].match_count, 2);
    assert_eq!(
        runtime
            .search_session_corpus(&query("red", 20), Some(&reader))
            .await
            .unwrap()
            .hits
            .len(),
        1
    );
    let mut foreign = query("red", 20).to_data();
    let mut inner = foreign.search.to_data();
    let mut sessions = inner.sessions.to_data();
    sessions.tenant = "other".into();
    inner.sessions = SessionListQuery::try_new(sessions).unwrap();
    foreign.search = SessionSearchQuery::try_new(inner).unwrap();
    assert!(matches!(
        runtime
            .search_session_corpus(
                &SessionCorpusSearchQuery::try_new(foreign).unwrap(),
                Some(&Broken)
            )
            .await,
        Err(Error::Invalid(_))
    ));
    let mut foreign = message_query("a", "red", 20).to_data();
    let mut inner = foreign.search.to_data();
    let mut s = inner.scope.to_data();
    s.tenant = "other".into();
    inner.scope = Scope::try_new(s).unwrap();
    foreign.search = SessionMessageSearchQuery::try_new(inner).unwrap();
    assert!(matches!(
        runtime
            .search_live_session_messages(
                &SessionLiveMessageSearchQuery::try_new(foreign).unwrap(),
                Some(&Broken)
            )
            .await,
        Err(Error::Invalid(_))
    ));
    runtime.shutdown().await.unwrap();
}
struct Delayed {
    reader: FileStoreReader,
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
}
#[async_trait]
impl SessionCatalog for Delayed {
    async fn list(&self, q: &SessionListQuery) -> Result<SessionPage> {
        self.reader.list(q).await
    }
}
#[async_trait]
impl SessionReader for Delayed {
    async fn read(&self, _: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        Err(Error::Adapter("cold failure".into()))
    }
}
#[tokio::test]
async fn corpus_rechecks_live_admission_after_a_failed_cold_read() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(root.path()).unwrap());
    replace(&store, "a", "old", false).await;
    let reader = Arc::new(Delayed {
        reader: FileStoreReader::try_new(root.path()).unwrap(),
        entered: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
    });
    let runtime = runtime(store);
    let read = tokio::spawn({
        let r = runtime.clone();
        let reader = reader.clone();
        async move {
            r.search_session_corpus(&query("red", 20), Some(reader.as_ref()))
                .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), reader.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let _a = runtime
        .register_session(
            "a".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&runtime, "a", "red").await;
    reader.release.add_permits(1);
    let page = read.await.unwrap().unwrap();
    assert_eq!(page.hits.len(), 1);
    assert!(page.hits[0].session.live && page.hits[0].session.persisted);
    runtime.shutdown().await.unwrap();
}

#[derive(Clone, Debug)]
enum Op {
    Attach(u8),
    Dispose(u8),
    Run(u8, Vec<u8>),
    Replace(u8, Vec<u8>),
    Reopen,
}
fn op() -> impl proptest::strategy::Strategy<Value = Op> {
    use proptest::prelude::*;
    prop_oneof![2=>(0u8..3).prop_map(Op::Attach),2=>(0u8..3).prop_map(Op::Dispose),5=>(0u8..3,proptest::collection::vec(0u8..3,1..5)).prop_map(|(id,w)|Op::Run(id,w)),2=>(0u8..3,proptest::collection::vec(0u8..3,1..5)).prop_map(|(id,w)|Op::Replace(id,w)),1=>Just(Op::Reopen)]
}
fn words(w: &[u8]) -> String {
    w.iter()
        .map(|w| match w {
            0 => "red",
            1 => "blue",
            _ => "green",
        })
        .collect::<Vec<_>>()
        .join(" ")
}
#[derive(Default, Debug)]
struct ModelState {
    saved: Option<Vec<(bool, String)>>,
    live: Option<Vec<(bool, String)>>,
    attached: bool,
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config {cases:32,..Default::default()})]
    #[test]
    fn live_search_tracks_mixed_attachment_invocation_and_persistence_histories(ops in proptest::collection::vec(op(),1..20)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            for prepared in [false,true] {
            let root=tempfile::tempdir().unwrap();let store=Arc::new(FileStore::try_new(root.path()).unwrap());
            let cache_root=tempfile::tempdir().unwrap();
            let cache=prepared.then(||kirin_search::PreparedSearchCache::try_new(cache_root.path().join("search.sqlite")).unwrap());
            let make_reader=||{let reader=FileStoreReader::try_new(root.path()).unwrap();match &cache{Some(cache)=>reader.try_with_prepared_search(cache.clone()).unwrap(),None=>reader}};
            let mut reader=make_reader();let runtime=runtime(store.clone());
            let runtime=match &cache{Some(cache)=>runtime.try_with_prepared_search(cache.clone()).unwrap(),None=>runtime};
            let mut handles=std::collections::BTreeMap::new();let mut model=std::collections::BTreeMap::<String,ModelState>::new();
            for (step,op) in ops.iter().enumerate() {
                match op {
                    Op::Attach(id)=>{
                        let id=format!("s{id}");let state=model.entry(id.clone()).or_default();
                        let result=runtime.register_session(id.clone(),Arc::new(ModelStub),Arc::new(McpTools::default()),None);
                        if state.attached {assert!(matches!(result,Err(Error::Conflict)),"step {step} {op:?}");}else{handles.insert(id,result.unwrap());state.attached=true;}
                    }
                    Op::Dispose(id)=>{let id=format!("s{id}");if let Some(handle)=handles.remove(&id){handle.dispose().unwrap();}let state=model.entry(id).or_default();state.attached=false;state.live=None;}
                    Op::Run(id,w)=>{
                        let id=format!("s{id}");let state=model.entry(id.clone()).or_default();let text=words(w);
                        let result=runtime.invoke(InvocationData {session:id,prompt:Some(text.clone()),..Default::default()},CancellationToken::new()).await;
                        if state.attached {result.unwrap();let mut messages=state.saved.clone().unwrap_or_default();messages.push((true,text));messages.push((false,"reply".into()));state.saved=Some(messages.clone());state.live=Some(messages);}else{assert!(matches!(result,Err(Error::Invalid(_))),"step {step} {op:?}");}
                    }
                    Op::Replace(id,w)=>{
                        let id=format!("s{id}");let state=model.entry(id.clone()).or_default();let text=words(w);
                        // Keep immutable creation metadata if the runtime made it.
                        let key=scope(&id).key().unwrap();let old=store.load(&key).await.unwrap();let rev=old.as_ref().map_or(0,|c|c.revision);
                        let mut data=old.map_or_else(CheckpointData::default,|c|c.into_data());data.session_scope=Some(scope(&id));if data.created_at_ms.is_none(){data.created_at_ms=Some(123);}data.run_journal=None;data.messages=vec![Message::try_new(MessageData::User{text:text.clone()}).expect("valid message")];
                        store.save(&key,rev,&Checkpoint::try_new(data).unwrap()).await.unwrap();state.saved=Some(vec![(true,text)]);
                    }
                    Op::Reopen=>{reader=make_reader();}
                }
                let mut expected=Vec::new();
                for (id,state) in &model {
                    let selected=state.live.as_ref().or(state.saved.as_ref());
                    let actual=store.load(&scope(id).key().unwrap()).await.unwrap();
                    let raw=actual.as_ref().map(|c|c.messages.iter().map(|m|match m.as_ref() {MessageData::User{text}=>(true,text.clone()),MessageData::Assistant{text,..}=>(false,text.clone()),_=>panic!("unexpected message")}).collect::<Vec<_>>());
                    assert_eq!(raw,state.saved,"step {step} {op:?} {id} {state:?}");
                    if let Some(messages)=selected {
                        let mut matches=messages.iter().enumerate().filter(|(_, (user,_))|*user).filter_map(|(i,(_,text))|{let count=text.split(' ').filter(|w|*w=="red").count();(count>0).then(||(count,text.chars().count(),i,text.clone()))}).collect::<Vec<_>>();
                        matches.sort_by(|a,b|b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(b.2.cmp(&a.2)));
                        let mut q=message_query(id,"red",100).to_data();let mut inner=q.search.to_data();inner.kinds=Some(vec![SessionSearchKind::User]);q.search=SessionMessageSearchQuery::try_new(inner).unwrap();
                        let page=runtime.search_live_session_messages(&SessionLiveMessageSearchQuery::try_new(q).unwrap(),Some(&reader)).await.unwrap().unwrap();
                        let actual=page.hits.iter().map(|h|(h.match_count,h.document_chars,h.message_index,h.snippet.clone())).collect::<Vec<_>>();
                        assert_eq!(actual,matches,"step {step} {op:?} {id} {state:?}");assert_eq!(page.session.live,state.live.is_some());assert_eq!(page.session.persisted,state.live.is_none());
                        if let Some(best)=matches.first(){expected.push((id.clone(),best.clone(),state.live.is_some()));}
                    } else {assert!(runtime.search_live_session_messages(&message_query(id,"red",100),Some(&reader)).await.unwrap().is_none());}
                }
                expected.sort_by(|a,b|b.1.0.cmp(&a.1.0).then(a.1.1.cmp(&b.1.1)).then(a.0.cmp(&b.0)).then(b.1.2.cmp(&a.1.2)));
                for live_filter in [None,Some(true),Some(false)] {
                    let filtered=expected.iter().filter(|e|live_filter.is_none_or(|l|e.2==l)).cloned().collect::<Vec<_>>();
                    let mut q=query("red",1).to_data();q.live=live_filter;
                    let mut actual=Vec::new();let mut pages=0;
                    loop {
                        let page=runtime.search_session_corpus(&SessionCorpusSearchQuery::try_new(q.clone()).unwrap(),Some(&reader)).await.unwrap();
                        pages+=1;assert!(pages<=filtered.len().max(1),"nonterminating continuation at step {step}");
                        actual.extend(page.hits.iter().map(|h|(h.session.scope.session.clone(),(h.match_count,h.document_chars,h.message_index,h.snippet.clone()),h.session.live)));
                        q.cursor=page.next_cursor.clone();if q.cursor.is_none(){break;}
                    }
                    assert_eq!(actual,filtered,"step {step} {op:?} {model:?}");
                }
            }
            drop(handles);runtime.shutdown().await.unwrap();
            }
        });
    }
}

struct MissingRevision(FileStoreReader);
#[async_trait]
impl SessionCatalog for MissingRevision {
    async fn list(&self, q: &SessionListQuery) -> Result<SessionPage> {
        self.0.list(q).await
    }
}
#[async_trait]
impl SessionReader for MissingRevision {
    async fn read(&self, _: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        Ok(None)
    }
}
#[tokio::test]
async fn excluded_cold_rows_still_require_an_exact_readable_revision() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(root.path()).unwrap());
    replace(&store, "a", "red", false).await;
    let runtime = runtime(store);
    let reader = MissingRevision(FileStoreReader::try_new(root.path()).unwrap());
    let mut q = query("blue", 20).to_data();
    q.live = Some(true);
    assert!(matches!(
        runtime
            .search_session_corpus(
                &SessionCorpusSearchQuery::try_new(q).unwrap(),
                Some(&reader)
            )
            .await,
        Err(Error::Integrity)
    ));
    runtime.shutdown().await.unwrap();
}

#[test]
fn corpus_search_outside_tokio_returns_a_checked_error() {
    let root = tempfile::tempdir().unwrap();
    let runtime = runtime(Arc::new(FileStore::try_new(root.path()).unwrap()));
    let result =
        futures::executor::block_on(runtime.search_session_corpus(&query("red", 20), None));
    assert!(matches!(result, Err(Error::Invalid(_))));
}

#[tokio::test]
async fn configured_prepared_search_handles_live_cold_and_detached_sources() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let store = Arc::new(FileStore::try_new(&state).unwrap());
    let cache =
        kirin_search::PreparedSearchCache::try_new(root.path().join("search.sqlite")).unwrap();
    let reader = FileStoreReader::try_new(&state)
        .unwrap()
        .try_with_prepared_search(cache.clone())
        .unwrap();
    let runtime = runtime(store)
        .try_with_prepared_search(cache.clone())
        .unwrap();
    let copy = runtime.clone();
    assert!(copy.try_with_prepared_search(cache.clone()).is_err());
    let registration = runtime
        .register_session(
            "a".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&runtime, "a", "red").await;
    assert!(!cache.path().exists());
    let live = runtime
        .search_session_corpus(&query("red", 10), Some(&reader))
        .await
        .unwrap();
    assert!(live.hits[0].session.live);
    assert!(cache.path().exists());
    let exact = runtime
        .search_live_session_messages(&message_query("a", "red", 10), Some(&reader))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(exact.hits.len(), 1);
    registration.dispose().unwrap();
    let cold = runtime
        .search_session_corpus(&query("red", 10), Some(&reader))
        .await
        .unwrap();
    assert!(!cold.hits[0].session.live);
    assert_eq!(cold.hits[0].snippet, live.hits[0].snippet);
    assert_eq!(
        reader
            .search(&query("red", 10).search)
            .await
            .unwrap()
            .hits
            .len(),
        1
    );
    runtime.shutdown().await.unwrap();
}
