use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::{FileStore, FileStoreReader};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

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
fn query(ids: &[&str], concurrency: usize) -> SessionProjectionQuery {
    SessionProjectionQuery::try_new(SessionProjectionQueryData {
        principal: "p".into(),
        tenant: "t".into(),
        sessions: ids.iter().map(|id| (*id).into()).collect(),
        concurrency,
    })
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
async fn invoke(rt: &Runtime, id: &str) {
    rt.invoke(
        InvocationData {
            session: id.into(),
            prompt: Some(id.into()),
            ..Default::default()
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
}
struct Reader {
    inner: FileStoreReader,
    lists: AtomicUsize,
    reads: Mutex<Vec<SessionQuery>>,
    fail_list: bool,
    fail_id: Option<String>,
}
impl Reader {
    fn try_new(root: &std::path::Path) -> Result<Self> {
        Ok(Self {
            inner: FileStoreReader::try_new(root)?,
            lists: AtomicUsize::new(0),
            reads: Mutex::new(vec![]),
            fail_list: false,
            fail_id: None,
        })
    }
}
#[async_trait]
impl SessionCatalog for Reader {
    async fn list(&self, q: &SessionListQuery) -> Result<SessionPage> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        if self.fail_list {
            return Err(Error::Adapter("listing".into()));
        }
        self.inner.list(q).await
    }
}
#[async_trait]
impl SessionReader for Reader {
    async fn read(&self, q: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        self.reads.lock().unwrap().push(q.clone());
        if self.fail_id.as_deref() == Some(&q.scope.session) {
            return Err(Error::Integrity);
        }
        self.inner.read(q).await
    }
}
#[tokio::test]
async fn batch_is_live_first_deduplicated_ordered_and_projects_failures_per_id() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(root.path()).unwrap());
    let rt = runtime(store);
    let reader = Reader::try_new(root.path()).unwrap();
    let a = rt
        .register_session(
            "a".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let b = rt
        .register_session(
            "b".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&rt, "a").await;
    invoke(&rt, "b").await;
    b.dispose().unwrap();
    let visits = Mutex::new(vec![]);
    let results = rt
        .project_sessions(
            &query(&["b", "a", "b", "missing"], 2),
            Some(&reader),
            |source, scope, cp| {
                visits.lock().unwrap().push(scope.session.clone());
                Ok((source, cp.turn, cp.messages.len()))
            },
        )
        .await
        .unwrap();
    assert_eq!(
        results
            .iter()
            .map(|r| r.scope().session.as_str())
            .collect::<Vec<_>>(),
        ["b", "a", "missing"]
    );
    assert_eq!(visits.lock().unwrap()[0], "a");
    assert_eq!(
        results[0].result().as_ref().unwrap().as_ref().unwrap().0,
        SessionObservationSource::Durable
    );
    assert_eq!(
        results[1].result().as_ref().unwrap().as_ref().unwrap().0,
        SessionObservationSource::Live
    );
    assert!(results[2].result().as_ref().unwrap().is_none());
    assert_eq!(reader.lists.load(Ordering::SeqCst), 1);
    assert_eq!(reader.reads.lock().unwrap().len(), 1);
    assert!(reader.reads.lock().unwrap()[0].revision.is_none());
    let mut broken = Reader::try_new(root.path()).unwrap();
    broken.fail_list = true;
    let results = rt
        .project_sessions(
            &query(&["a", "b", "missing"], 4),
            Some(&broken),
            |_, _, cp| Ok(cp.turn),
        )
        .await
        .unwrap();
    assert!(results[0].result().is_ok());
    for r in &results[1..] {
        assert!(matches!(r.result(),Err(e) if matches!(e.as_ref(),Error::Adapter(_))));
    }
    let all_live = rt
        .project_sessions(&query(&["a", "a"], 1), Some(&broken), |_, _, _| {
            Err::<(), _>(Error::Conflict)
        })
        .await
        .unwrap();
    assert!(matches!(all_live[0].result(),Err(e) if matches!(e.as_ref(),Error::Conflict)));
    assert_eq!(broken.lists.load(Ordering::SeqCst), 1);
    a.dispose().unwrap();
}

#[tokio::test]
async fn foreign_empty_and_absent_batches_do_not_touch_persistence() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(Arc::new(FileStore::try_new(root.path()).unwrap()));
    let mut reader = Reader::try_new(root.path()).unwrap();
    reader.fail_list = true;
    assert!(
        rt.project_sessions(&query(&[], 4), Some(&reader), |_, _, _| Ok(()))
            .await
            .unwrap()
            .is_empty()
    );
    let mut foreign = query(&["a"], 1).to_data();
    foreign.tenant = "other".into();
    assert!(matches!(
        rt.project_sessions(
            &SessionProjectionQuery::try_new(foreign).unwrap(),
            Some(&reader),
            |_, _, _| Ok(())
        )
        .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(reader.lists.load(Ordering::SeqCst), 0);
    let missing = rt
        .project_sessions(&query(&["a", "a", "b"], 4), None, |_, _, _| Ok(()))
        .await
        .unwrap();
    assert_eq!(missing.len(), 2);
    assert!(missing.iter().all(|r| matches!(r.result(), Ok(None))));
}

struct GatedReader {
    inner: Reader,
    entered: tokio::sync::mpsc::UnboundedSender<String>,
    dropped: tokio::sync::mpsc::UnboundedSender<String>,
    release: tokio::sync::Semaphore,
}
struct ReadGuard<'a>(&'a GatedReader, String);
impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        self.0.dropped.send(self.1.clone()).unwrap();
    }
}
#[async_trait]
impl SessionCatalog for GatedReader {
    async fn list(&self, q: &SessionListQuery) -> Result<SessionPage> {
        self.inner.list(q).await
    }
}
#[async_trait]
impl SessionReader for GatedReader {
    async fn read(&self, q: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        let _guard = ReadGuard(self, q.scope.session.clone());
        self.entered.send(q.scope.session.clone()).unwrap();
        self.release.acquire().await.unwrap().forget();
        self.inner.read(q).await
    }
}
async fn event(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
    tokio::time::timeout(std::time::Duration::from_secs(3), rx.recv())
        .await
        .expect("read did not settle")
        .unwrap()
}
fn gate(
    root: &std::path::Path,
) -> (
    GatedReader,
    tokio::sync::mpsc::UnboundedReceiver<String>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (entered, events) = tokio::sync::mpsc::unbounded_channel();
    let (dropped, drops) = tokio::sync::mpsc::unbounded_channel();
    (
        GatedReader {
            inner: Reader::try_new(root).unwrap(),
            entered,
            dropped,
            release: tokio::sync::Semaphore::new(0),
        },
        events,
        drops,
    )
}
async fn seed(rt: &Runtime, ids: &[&str]) {
    for id in ids {
        let handle = rt
            .register_session(
                (*id).into(),
                Arc::new(ModelStub),
                Arc::new(McpTools::default()),
                None,
            )
            .unwrap();
        invoke(rt, id).await;
        handle.dispose().unwrap();
    }
}
#[tokio::test]
async fn cold_reads_obey_concurrency_and_drop_all_pending_work_on_cancellation() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(Arc::new(FileStore::try_new(root.path()).unwrap()));
    seed(&rt, &["a", "b", "c", "d"]).await;
    let (reader, mut events, mut drops) = gate(root.path());
    let reader = Arc::new(reader);
    let worker = tokio::spawn({
        let rt = rt.clone();
        let reader = reader.clone();
        async move {
            rt.project_sessions(
                &query(&["a", "b", "c", "d"], 2),
                Some(reader.as_ref()),
                |_, _, cp| Ok(cp.turn),
            )
            .await
        }
    });
    assert_eq!(event(&mut events).await, "a");
    assert_eq!(event(&mut events).await, "b");
    assert!(events.try_recv().is_err());
    reader.release.add_permits(1);
    assert_eq!(event(&mut drops).await, "a");
    assert_eq!(event(&mut events).await, "c");
    assert!(events.try_recv().is_err());
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    let mut cancelled = vec![event(&mut drops).await, event(&mut drops).await];
    cancelled.sort();
    assert_eq!(cancelled, ["b", "c"]);
    assert!(events.try_recv().is_err());
    assert_eq!(reader.inner.lists.load(Ordering::SeqCst), 1);
    // No writer lease was retained by the cancelled batch.
    seed(&rt, &["a"]).await;
    rt.shutdown().await.unwrap();
}
#[tokio::test]
async fn successful_cold_reads_recheck_live_attachment_but_failed_reads_settle_locally() {
    for fail in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let rt = runtime(Arc::new(FileStore::try_new(root.path()).unwrap()));
        seed(&rt, &["a", "b"]).await;
        let (mut reader, mut events, mut drops) = gate(root.path());
        if fail {
            reader.inner.fail_id = Some("a".into());
        }
        let reader = Arc::new(reader);
        let worker = tokio::spawn({
            let rt = rt.clone();
            let reader = reader.clone();
            async move {
                rt.project_sessions(
                    &query(&["a", "b"], 1),
                    Some(reader.as_ref()),
                    |source, _, cp| Ok((source, cp.turn)),
                )
                .await
            }
        });
        assert_eq!(event(&mut events).await, "a");
        let handle = rt
            .register_session(
                "a".into(),
                Arc::new(ModelStub),
                Arc::new(McpTools::default()),
                None,
            )
            .unwrap();
        invoke(&rt, "a").await;
        reader.release.add_permits(2);
        let results = worker.await.unwrap().unwrap();
        if fail {
            assert!(matches!(results[0].result(),Err(e) if matches!(e.as_ref(),Error::Integrity)));
        } else {
            assert_eq!(
                results[0].result().as_ref().unwrap(),
                &Some((SessionObservationSource::Live, 2))
            );
        }
        assert_eq!(
            results[1].result().as_ref().unwrap(),
            &Some((SessionObservationSource::Durable, 1))
        );
        assert_eq!(event(&mut events).await, "b");
        assert_eq!(event(&mut drops).await, "a");
        assert_eq!(event(&mut drops).await, "b");
        handle.dispose().unwrap();
        rt.shutdown().await.unwrap();
    }
}

#[derive(Clone, Debug)]
enum Op {
    Attach(u8),
    Dispose(u8),
    Run(u8),
    Reopen,
    ListFailure(bool),
    ReadFailure(Option<u8>),
    ProjectFailure(Option<u8>),
    Batch(Vec<u8>, usize),
}
fn operation() -> impl proptest::strategy::Strategy<Value = Op> {
    use proptest::prelude::*;
    prop_oneof![2=>(0u8..3).prop_map(Op::Attach),2=>(0u8..3).prop_map(Op::Dispose),5=>(0u8..3).prop_map(Op::Run),1=>Just(Op::Reopen),1=>any::<bool>().prop_map(Op::ListFailure),1=>proptest::option::of(0u8..3).prop_map(Op::ReadFailure),1=>proptest::option::of(0u8..3).prop_map(Op::ProjectFailure),3=>(proptest::collection::vec(0u8..4,0..8),1usize..5).prop_map(|(ids,n)|Op::Batch(ids,n))]
}
#[derive(Default, Debug)]
struct State {
    attached: bool,
    live: Option<u64>,
    saved: u64,
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn projections_follow_mixed_attachment_failure_and_reopen_histories(ops in proptest::collection::vec(operation(),1..21)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let root = tempfile::tempdir().unwrap();
            let store = Arc::new(FileStore::try_new(root.path()).unwrap());
            let rt = runtime(store);
            let mut reader = Reader::try_new(root.path()).unwrap();
            let mut states: [State; 3] = Default::default();
            let mut handles = std::collections::BTreeMap::new();
            let mut project_failure = None;
            let mut ids = vec![2, 0, 1, 0, 3];
            let mut concurrency = 2;
            for (step, op) in ops.iter().enumerate() {
                match op {
                    Op::Attach(id) => {
                        let state = &mut states[*id as usize];
                        let result = rt.register_session(
                            format!("s{id}"),
                            Arc::new(ModelStub),
                            Arc::new(McpTools::default()),
                            None,
                        );
                        if state.attached {
                            assert!(matches!(result, Err(Error::Conflict)), "step {step} {op:?}");
                        } else {
                            handles.insert(*id, result.unwrap());
                            state.attached = true;
                        }
                    }
                    Op::Dispose(id) => {
                        if let Some(h) = handles.remove(id) {
                            h.dispose().unwrap();
                        }
                        let state = &mut states[*id as usize];
                        state.attached = false;
                        state.live = None;
                    }
                    Op::Run(id) => {
                        let result = rt
                            .invoke(
                                InvocationData {
                                    session: format!("s{id}"),
                                    prompt: Some(format!("s{id}")),
                                    ..Default::default()
                                },
                                CancellationToken::new(),
                            )
                            .await;
                        let state = &mut states[*id as usize];
                        if state.attached {
                            result.unwrap();
                            state.saved += 1;
                            state.live = Some(state.saved);
                        } else {
                            assert!(
                                matches!(result, Err(Error::Invalid(_))),
                                "step {step} {op:?}"
                            );
                        }
                    }
                    Op::Reopen => {
                        reader = Reader {
                            inner: FileStoreReader::try_new(root.path()).unwrap(),
                            ..reader
                        };
                    }
                    Op::ListFailure(fail) => reader.fail_list = *fail,
                    Op::ReadFailure(id) => reader.fail_id = id.map(|id| format!("s{id}")),
                    Op::ProjectFailure(id) => project_failure = *id,
                    Op::Batch(selected, n) => {
                        ids = selected.clone();
                        concurrency = *n;
                    }
                }
                let names = ids.iter().map(|id| format!("s{id}")).collect::<Vec<_>>();
                let request = query(
                    &names.iter().map(String::as_str).collect::<Vec<_>>(),
                    concurrency,
                );
                let lists_before = reader.lists.load(Ordering::SeqCst);
                let reads_before = reader.reads.lock().unwrap().len();
                let actual = rt
                    .project_sessions(&request, Some(&reader), |source, scope, cp| {
                        if project_failure.map(|id| format!("s{id}")).as_ref() == Some(&scope.session) {
                            return Err(Error::Conflict);
                        }
                        Ok((source, cp.turn, cp.messages.len()))
                    })
                    .await
                    .unwrap();
                let mut unique = Vec::new();
                for id in &ids {
                    if !unique.contains(id) {
                        unique.push(*id);
                    }
                }
                assert_eq!(actual.len(), unique.len(), "step {step} {op:?}");
                let needs_list = unique
                    .iter()
                    .any(|id| states.get(*id as usize).and_then(|s| s.live).is_none());
                assert_eq!(
                    reader.lists.load(Ordering::SeqCst) - lists_before,
                    usize::from(needs_list),
                    "step {step} {op:?}"
                );
                let mut expected_reads = 0;
                for (item, id) in actual.iter().zip(unique) {
                    assert_eq!(item.scope().session, format!("s{id}"));
                    let state = states.get(id as usize);
                    let live = state.and_then(|s| s.live);
                    let saved = state.map_or(0, |s| s.saved);
                    let expected = if live.is_none() && reader.fail_list {
                        Err("listing")
                    } else if live.is_none() && saved > 0 {
                        expected_reads += 1;
                        if reader.fail_id.as_deref() == Some(format!("s{id}").as_str()) {
                            Err("integrity")
                        } else if project_failure == Some(id) {
                            Err("project")
                        } else {
                            Ok(Some((
                                SessionObservationSource::Durable,
                                saved,
                                2 * saved as usize,
                            )))
                        }
                    } else if let Some(turn) = live {
                        if project_failure == Some(id) {
                            Err("project")
                        } else {
                            Ok(Some((
                                SessionObservationSource::Live,
                                turn,
                                2 * turn as usize,
                            )))
                        }
                    } else {
                        Ok(None)
                    };
                    let observed = item
                        .result()
                        .as_ref()
                        .copied()
                        .map_err(|e| match e.as_ref() {
                            Error::Adapter(_) => "listing",
                            Error::Integrity => "integrity",
                            Error::Conflict => "project",
                            _ => "unexpected",
                        });
                    assert_eq!(observed, expected, "step {step} {op:?} id {id} {states:?}");
                }
                assert_eq!(
                    reader.reads.lock().unwrap().len() - reads_before,
                    expected_reads,
                    "step {step} {op:?}"
                );
                // Independently verify real persisted turns and contents after every command.
                for (id, state) in states.iter().enumerate() {
                    let scope = Scope::try_new(ScopeData {
                        principal: "p".into(),
                        tenant: "t".into(),
                        session: format!("s{id}"),
                    })
                    .unwrap();
                    let persisted = reader
                        .inner
                        .read(
                            &SessionQuery::try_new(SessionQueryData {
                                scope,
                                revision: None,
                            })
                            .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert_eq!(
                        persisted.as_ref().map(|v| v.checkpoint.turn),
                        (state.saved > 0).then_some(state.saved),
                        "step {step} {op:?}"
                    );
                    if let Some(persisted) = persisted {
                        assert_eq!(
                            persisted.checkpoint.messages.len(),
                            2 * state.saved as usize
                        );
                        for pair in persisted.checkpoint.messages.chunks_exact(2) {
                            assert!(matches!(pair[0].as_ref(),MessageData::User{text} if text==&format!("s{id}")));
                            assert!(matches!(pair[1].as_ref(),MessageData::Assistant{text,..} if text=="reply"));
                        }
                    }
                }
            }
            drop(handles);
            rt.shutdown().await.unwrap();
        });
    }
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    Missing,
    Scope,
    Cwd,
    Created,
}
struct FaultyReader {
    inner: Reader,
    fault: Fault,
}
#[async_trait]
impl SessionCatalog for FaultyReader {
    async fn list(&self, q: &SessionListQuery) -> Result<SessionPage> {
        self.inner.list(q).await
    }
}
#[async_trait]
impl SessionReader for FaultyReader {
    async fn read(&self, q: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        let loaded = self.inner.read(q).await?;
        if q.scope.session != "a" {
            return Ok(loaded);
        }
        if matches!(self.fault, Fault::Missing) {
            return Ok(None);
        }
        let mut snapshot = loaded.ok_or(Error::Integrity)?.into_data();
        let mut checkpoint = snapshot.checkpoint.into_data();
        match self.fault {
            Fault::Scope => {
                let mut scope = snapshot.scope.into_data();
                scope.tenant = "foreign".into();
                snapshot.scope = Scope::try_new(scope)?;
                checkpoint.session_scope = Some(snapshot.scope.clone());
            }
            Fault::Cwd => {
                checkpoint.session_binding = Some(SessionBinding::try_new(SessionBindingData {
                    cwd: "/changed".into(),
                    profile: "0".repeat(64),
                })?)
            }
            Fault::Created => {
                checkpoint.created_at_ms =
                    Some(checkpoint.created_at_ms.ok_or(Error::Integrity)? + 1)
            }
            Fault::Missing => unreachable!(),
        }
        snapshot.checkpoint = Checkpoint::try_new(checkpoint)?;
        SessionSnapshot::try_new(snapshot).map(Some)
    }
}
#[tokio::test]
async fn missing_or_incompatible_cold_heads_reject_only_the_affected_id() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(Arc::new(FileStore::try_new(root.path()).unwrap()));
    seed(&rt, &["a", "b"]).await;
    for fault in [Fault::Missing, Fault::Scope, Fault::Cwd, Fault::Created] {
        let reader = FaultyReader {
            inner: Reader::try_new(root.path()).unwrap(),
            fault,
        };
        let visited = Mutex::new(vec![]);
        let results = rt
            .project_sessions(&query(&["a", "b"], 2), Some(&reader), |_, scope, cp| {
                visited.lock().unwrap().push(scope.session.clone());
                Ok(cp.turn)
            })
            .await
            .unwrap();
        assert!(
            matches!(results[0].result(),Err(e) if matches!(e.as_ref(),Error::Integrity)),
            "{fault:?}: {results:?}"
        );
        assert_eq!(results[1].result().as_ref().unwrap(), &Some(1));
        assert_eq!(*visited.lock().unwrap(), ["b"]);
    }
    rt.shutdown().await.unwrap();
}
#[tokio::test]
async fn cold_projection_accepts_current_head_progress_since_listing() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(Arc::new(FileStore::try_new(root.path()).unwrap()));
    seed(&rt, &["a"]).await;
    let (reader, mut events, mut drops) = gate(root.path());
    let reader = Arc::new(reader);
    let worker = tokio::spawn({
        let rt = rt.clone();
        let reader = reader.clone();
        async move {
            rt.project_sessions(&query(&["a"], 1), Some(reader.as_ref()), |source, _, cp| {
                Ok((source, cp.turn))
            })
            .await
        }
    });
    assert_eq!(event(&mut events).await, "a");
    seed(&rt, &["a"]).await;
    reader.release.add_permits(1);
    let results = worker.await.unwrap().unwrap();
    assert_eq!(
        results[0].result().as_ref().unwrap(),
        &Some((SessionObservationSource::Durable, 2))
    );
    assert_eq!(event(&mut drops).await, "a");
    rt.shutdown().await.unwrap();
}

struct GatedCatalog {
    inner: Reader,
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
}
#[async_trait]
impl SessionCatalog for GatedCatalog {
    async fn list(&self, q: &SessionListQuery) -> Result<SessionPage> {
        let page = self.inner.list(q).await?;
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        Ok(page)
    }
}
#[async_trait]
impl SessionReader for GatedCatalog {
    async fn read(&self, q: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        self.inner.read(q).await
    }
}
#[tokio::test]
async fn targets_absent_from_listing_recheck_attachment_without_cold_reads() {
    let root = tempfile::tempdir().unwrap();
    let rt = runtime(Arc::new(FileStore::try_new(root.path()).unwrap()));
    let reader = Arc::new(GatedCatalog {
        inner: Reader::try_new(root.path()).unwrap(),
        entered: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
    });
    let worker = tokio::spawn({
        let rt = rt.clone();
        let reader = reader.clone();
        async move {
            rt.project_sessions(&query(&["a"], 1), Some(reader.as_ref()), |source, _, cp| {
                Ok((source, cp.turn))
            })
            .await
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), reader.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let handle = rt
        .register_session(
            "a".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&rt, "a").await;
    reader.release.add_permits(1);
    let results = worker.await.unwrap().unwrap();
    assert_eq!(
        results[0].result().as_ref().unwrap(),
        &Some((SessionObservationSource::Live, 1))
    );
    assert!(reader.inner.reads.lock().unwrap().is_empty());
    handle.dispose().unwrap();
    rt.shutdown().await.unwrap();
}
