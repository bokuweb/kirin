use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use std::sync::{Arc, Mutex};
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
#[derive(Default)]
struct Catalog {
    rows: Mutex<Vec<SessionSummary>>,
    calls: Mutex<Vec<SessionListQuery>>,
}
#[async_trait]
impl SessionCatalog for Catalog {
    async fn list(&self, query: &SessionListQuery) -> Result<SessionPage> {
        self.calls.lock().unwrap().push(query.clone());
        let mut rows: Vec<_> = self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| query.matches(r))
            .cloned()
            .collect();
        rows.sort_by(|a, b| a.scope.session.cmp(&b.scope.session));
        let more = rows.len() > query.limit;
        rows.truncate(query.limit);
        SessionPage::try_new(SessionPageData {
            next_after: more.then(|| rows.last().unwrap().scope.session.clone()),
            sessions: rows,
            order: SessionOrder::SessionId,
            next_after_created_at_ms: None,
        })
    }
}
fn runtime() -> (Runtime, Arc<MemoryStore>) {
    let store = Arc::new(MemoryStore::default());
    let runtime = Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "help".into(),
            budget: Budget::default(),
        },
        store.clone(),
        4,
    )
    .unwrap();
    (runtime, store)
}
fn query() -> SessionCorpusQuery {
    SessionCorpusQuery::try_new(SessionCorpusQueryData {
        sessions: SessionListQuery::try_new(SessionListQueryData {
            principal: "alice".into(),
            tenant: "team".into(),
            session_ids: None,
            cwds: None,
            min_turn: None,
            max_turn: None,
            created_from_ms: None,
            created_to_ms: None,
            order: SessionOrder::SessionId,
            after: None,
            after_created_at_ms: None,
            limit: 20,
        })
        .unwrap(),
        live: None,
        persisted: None,
    })
    .unwrap()
}
fn summary(id: &str, turn: u64, time: Option<u64>) -> SessionSummary {
    SessionSummary::try_new(SessionSummaryData {
        scope: Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: id.into(),
        })
        .unwrap(),
        revision: 1,
        turn,
        cwd: None,
        created_at_ms: time,
    })
    .unwrap()
}
async fn invoke(runtime: &Runtime, id: &str) {
    runtime
        .invoke(
            InvocationData {
                session: id.into(),
                prompt: Some("hello".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
}
#[tokio::test]
async fn attached_catalog_merges_before_filtering_and_checks_headers_even_for_excluded_rows() {
    let (runtime, store) = runtime();
    let registered = runtime
        .register_session(
            "s".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    assert!(
        runtime
            .list_session_corpus(&query(), None)
            .await
            .unwrap()
            .sessions
            .is_empty()
    );
    invoke(&runtime, "s").await;
    let cp = store
        .load(&registered.session().scope().key().unwrap())
        .await
        .unwrap()
        .unwrap();
    let catalog = Catalog::default();
    catalog.rows.lock().unwrap().extend([
        summary("s", 0, cp.created_at_ms),
        summary("cold", 3, Some(1)),
    ]);
    let mut data = query().to_data();
    let mut filters = data.sessions.to_data();
    filters.min_turn = Some(1);
    data.sessions = SessionListQuery::try_new(filters).unwrap();
    let page = runtime
        .list_session_corpus(
            &SessionCorpusQuery::try_new(data.clone()).unwrap(),
            Some(&catalog),
        )
        .await
        .unwrap();
    assert_eq!(
        page.sessions
            .iter()
            .map(|r| (r.scope.session.as_str(), r.turn, r.live, r.persisted))
            .collect::<Vec<_>>(),
        [("cold", 3, false, true), ("s", 1, true, true)]
    );
    assert_eq!(catalog.calls.lock().unwrap()[0].min_turn, None);
    catalog.rows.lock().unwrap()[0] = summary("s", 0, Some(cp.created_at_ms.unwrap() + 1));
    data.live = Some(false);
    assert!(matches!(
        runtime
            .list_session_corpus(&SessionCorpusQuery::try_new(data).unwrap(), Some(&catalog))
            .await,
        Err(Error::Integrity)
    ));
    registered.dispose().unwrap();
    assert_eq!(page.sessions[1].turn, 1);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn corpus_pages_merge_live_only_durable_only_and_overlap_before_applying_cursors() {
    let (runtime, store) = runtime();
    let registered = runtime
        .register_session(
            "b".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&runtime, "b").await;
    let cp = store
        .load(&registered.session().scope().key().unwrap())
        .await
        .unwrap()
        .unwrap();
    let catalog = Catalog::default();
    catalog.rows.lock().unwrap().extend([
        summary("a", 1, None),
        summary("c", 2, Some(1)),
        summary("b", 0, cp.created_at_ms),
    ]);
    let mut q = query().to_data();
    let mut base = q.sessions.to_data();
    base.limit = 1;
    base.order = SessionOrder::CreatedNewest;
    q.sessions = SessionListQuery::try_new(base).unwrap();
    let mut ids = Vec::new();
    loop {
        let page = runtime
            .list_session_corpus(
                &SessionCorpusQuery::try_new(q.clone()).unwrap(),
                Some(&catalog),
            )
            .await
            .unwrap();
        ids.extend(page.sessions.iter().map(|r| r.scope.session.clone()));
        if page.next_after.is_none() {
            break;
        }
        let mut base = q.sessions.into_data();
        base.after = page.next_after.clone();
        base.after_created_at_ms = page.next_after_created_at_ms;
        q.sessions = SessionListQuery::try_new(base).unwrap();
    }
    assert_eq!(ids, ["b", "c", "a"]);
    let live = runtime.list_session_corpus(&query(), None).await.unwrap();
    assert!(live.sessions[0].live);
    assert!(!live.sessions[0].persisted);
    let mut q = query().to_data();
    q.live = Some(false);
    q.persisted = Some(true);
    let cold = runtime
        .list_session_corpus(&SessionCorpusQuery::try_new(q).unwrap(), Some(&catalog))
        .await
        .unwrap();
    assert_eq!(
        cold.sessions
            .iter()
            .map(|r| r.scope.session.as_str())
            .collect::<Vec<_>>(),
        ["a", "c"]
    );
    registered.dispose().unwrap();
    runtime.shutdown().await.unwrap();
}

struct GatedCatalog {
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
    fail: bool,
}
#[async_trait]
impl SessionCatalog for GatedCatalog {
    async fn list(&self, _: &SessionListQuery) -> Result<SessionPage> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        if self.fail {
            return Err(Error::Adapter("private failure".into()));
        }
        SessionPage::try_new(SessionPageData {
            sessions: vec![],
            next_after: None,
            next_after_created_at_ms: None,
            order: SessionOrder::SessionId,
        })
    }
}
#[tokio::test]
async fn listing_captures_current_generation_after_storage_and_never_returns_partial_success() {
    for fail in [false, true] {
        let (runtime, _) = runtime();
        let old = runtime
            .register_session(
                "s".into(),
                Arc::new(ModelStub),
                Arc::new(McpTools::default()),
                None,
            )
            .unwrap();
        invoke(&runtime, "s").await;
        let gate = Arc::new(GatedCatalog {
            entered: tokio::sync::Semaphore::new(0),
            release: tokio::sync::Semaphore::new(0),
            fail,
        });
        let task = tokio::spawn({
            let runtime = runtime.clone();
            let gate = gate.clone();
            async move {
                runtime
                    .list_session_corpus(&query(), Some(gate.as_ref()))
                    .await
            }
        });
        gate.entered.acquire().await.unwrap().forget();
        old.dispose().unwrap();
        let replacement = runtime
            .register_session(
                "s".into(),
                Arc::new(ModelStub),
                Arc::new(McpTools::default()),
                None,
            )
            .unwrap();
        // The replacement is uninitialized: the old generation's cut must not leak.
        gate.release.add_permits(1);
        let result = task.await.unwrap();
        if fail {
            assert!(matches!(result, Err(Error::Adapter(_))));
        } else {
            assert!(result.unwrap().sessions.is_empty());
        }
        invoke(&runtime, "s").await;
        let task = tokio::spawn({
            let runtime = runtime.clone();
            let gate = gate.clone();
            async move {
                runtime
                    .list_session_corpus(&query(), Some(gate.as_ref()))
                    .await
            }
        });
        gate.entered.acquire().await.unwrap().forget();
        replacement.dispose().unwrap();
        // This is an unowned read: aborting it leaves the runtime usable.
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(
            runtime
                .list_session_corpus(&query(), None)
                .await
                .unwrap()
                .sessions
                .is_empty()
        );
        runtime.shutdown().await.unwrap();
    }
}

struct FixedCatalog(SessionPage);
#[async_trait]
impl SessionCatalog for FixedCatalog {
    async fn list(&self, _: &SessionListQuery) -> Result<SessionPage> {
        Ok(self.0.clone())
    }
}
#[tokio::test]
async fn invalid_catalog_scope_order_and_repeated_continuations_are_rejected() {
    let (runtime, _) = runtime();
    for kind in 0..3 {
        let mut row = summary("s", 1, Some(1)).into_data();
        if kind == 0 {
            let mut scope = row.scope.into_data();
            scope.tenant = "other".into();
            row.scope = Scope::try_new(scope).unwrap();
        }
        let adapter = FixedCatalog(
            SessionPage::try_new(SessionPageData {
                sessions: vec![SessionSummary::try_new(row).unwrap()],
                next_after: (kind == 2).then(|| "s".into()),
                next_after_created_at_ms: None,
                order: if kind == 1 {
                    SessionOrder::CreatedNewest
                } else {
                    SessionOrder::SessionId
                },
            })
            .unwrap(),
        );
        assert!(matches!(
            runtime.list_session_corpus(&query(), Some(&adapter)).await,
            Err(Error::Integrity)
        ));
    }
    let catalog = Catalog::default();
    let mut foreign = query().into_data();
    let mut filters = foreign.sessions.into_data();
    filters.principal = "other".into();
    foreign.sessions = SessionListQuery::try_new(filters).unwrap();
    assert!(matches!(
        runtime
            .list_session_corpus(
                &SessionCorpusQuery::try_new(foreign).unwrap(),
                Some(&catalog)
            )
            .await,
        Err(Error::Invalid(_))
    ));
    assert!(catalog.calls.lock().unwrap().is_empty());
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn durable_scan_is_bounded_and_fully_paged_before_filtering() {
    let (runtime, _) = runtime();
    let catalog = Catalog::default();
    *catalog.rows.lock().unwrap() = (0..10_001)
        .map(|n| summary(&format!("s{n:05}"), n, Some(n)))
        .collect();
    let mut data = query().into_data();
    let mut filters = data.sessions.into_data();
    filters.session_ids = Some(vec!["s00000".into()]);
    data.sessions = SessionListQuery::try_new(filters).unwrap();
    assert!(matches!(
        runtime
            .list_session_corpus(&SessionCorpusQuery::try_new(data).unwrap(), Some(&catalog))
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(catalog.calls.lock().unwrap().len(), 11);
    catalog.rows.lock().unwrap().pop();
    let mut data = query().into_data();
    let mut filters = data.sessions.into_data();
    filters.min_turn = Some(9999);
    data.sessions = SessionListQuery::try_new(filters).unwrap();
    let page = runtime
        .list_session_corpus(&SessionCorpusQuery::try_new(data).unwrap(), Some(&catalog))
        .await
        .unwrap();
    assert_eq!(page.sessions.len(), 1);
    assert_eq!(page.sessions[0].scope.session, "s09999");
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn file_catalog_merges_attached_and_cold_records_without_taking_writer_leases() {
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(kirin_store::FileStore::try_new(root.path()).unwrap());
    let reader = kirin_store::FileStoreReader::try_new(root.path()).unwrap();
    let runtime = Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "help".into(),
            budget: Budget::default(),
        },
        store.clone(),
        4,
    )
    .unwrap();
    let live = runtime
        .register_session(
            "live".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let cold = runtime
        .register_session(
            "cold".into(),
            Arc::new(ModelStub),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    invoke(&runtime, "live").await;
    invoke(&runtime, "cold").await;
    cold.dispose().unwrap();
    let key = live.session().scope().key().unwrap();
    let lease = store.acquire(&key).await.unwrap();
    let saved = store.load(&key).await.unwrap().unwrap();
    let page = runtime
        .list_session_corpus(&query(), Some(&reader))
        .await
        .unwrap();
    assert_eq!(
        page.sessions
            .iter()
            .map(|r| (r.scope.session.as_str(), r.turn, r.live, r.persisted))
            .collect::<Vec<_>>(),
        [("cold", 1, false, true), ("live", 1, true, true)]
    );
    assert_eq!(store.load(&key).await.unwrap().unwrap(), saved);
    assert!(matches!(store.acquire(&key).await, Err(Error::Conflict)));
    drop(lease);
    live.dispose().unwrap();
    runtime.shutdown().await.unwrap();
}

#[derive(Clone, Debug)]
enum Command {
    Register(usize),
    Dispose(usize),
    Invoke(usize),
    ToggleCold(usize),
    ToggleConflict(usize),
    ColdTurn(usize, u64),
}
fn commands() -> impl proptest::strategy::Strategy<Value = Command> {
    use proptest::prelude::*;
    prop_oneof![
        1 => (0usize..3).prop_map(Command::Register),
        1 => (0usize..3).prop_map(Command::Dispose),
        3 => (0usize..3).prop_map(Command::Invoke),
        1 => (0usize..3).prop_map(Command::ToggleCold),
        1 => (0usize..3).prop_map(Command::ToggleConflict),
        1 => (0usize..3,0u64..6).prop_map(|(i,n)|Command::ColdTurn(i,n)),
    ]
}
#[derive(Default)]
struct Expected {
    registered: bool,
    cut: Option<u64>,
    completed: u64,
    time: Option<u64>,
    cold: bool,
    conflict: bool,
    cold_turn: u64,
}
async fn check_history(history: Vec<(Command, u8)>) {
    let (runtime, store) = runtime();
    let catalog = Catalog::default();
    let ids = ["a", "b", "c"];
    let mut handles = vec![None, None, None];
    let mut model: Vec<Expected> = (0..3).map(|_| Expected::default()).collect();
    for (step, (command, options)) in history.iter().enumerate() {
        match *command {
            Command::Register(i) => {
                let result = runtime.register_session(
                    ids[i].into(),
                    Arc::new(ModelStub),
                    Arc::new(McpTools::default()),
                    None,
                );
                if model[i].registered {
                    assert!(matches!(result, Err(Error::Conflict)));
                } else {
                    handles[i] = Some(result.unwrap());
                    model[i].registered = true;
                    model[i].cut = None;
                }
            }
            Command::Dispose(i) => {
                drop(handles[i].take());
                model[i].registered = false;
                model[i].cut = None;
            }
            Command::Invoke(i) if model[i].registered => {
                invoke(&runtime, ids[i]).await;
                model[i].completed += 1;
                model[i].cut = Some(model[i].completed);
                // Timestamp is a clock fixture; progress and availability
                // are modeled solely from commands, never from SUT records.
                if model[i].time.is_none() {
                    let key = handles[i]
                        .as_ref()
                        .unwrap()
                        .session()
                        .scope()
                        .key()
                        .unwrap();
                    model[i].time = store.load(&key).await.unwrap().unwrap().created_at_ms;
                }
            }
            Command::Invoke(i) => {
                assert!(
                    runtime
                        .invoke(
                            InvocationData {
                                session: ids[i].into(),
                                prompt: Some("rejected".into()),
                                ..Default::default()
                            },
                            CancellationToken::new()
                        )
                        .await
                        .is_err()
                );
            }
            Command::ToggleCold(i) => model[i].cold = !model[i].cold,
            Command::ToggleConflict(i) => model[i].conflict = !model[i].conflict,
            Command::ColdTurn(i, n) => model[i].cold_turn = n,
        }
        *catalog.rows.lock().unwrap() = model
            .iter()
            .enumerate()
            .filter(|(_, m)| m.cold)
            .map(|(i, m)| {
                summary(
                    ids[i],
                    m.cold_turn,
                    Some(m.time.unwrap_or(1) + u64::from(m.conflict)),
                )
            })
            .collect();
        let conflict = model
            .iter()
            .any(|m| m.cold && m.cut.is_some() && m.conflict);
        let mut q = query().into_data();
        q.live = match options % 3 {
            0 => None,
            1 => Some(true),
            _ => Some(false),
        };
        q.persisted = match (options / 3) % 3 {
            0 => None,
            1 => Some(true),
            _ => Some(false),
        };
        let mut filters = q.sessions.to_data();
        filters.min_turn = Some(u64::from(options % 4));
        filters.limit = 1 + usize::from(options % 3);
        filters.order = if options % 2 == 0 {
            SessionOrder::SessionId
        } else {
            SessionOrder::CreatedNewest
        };
        if options % 5 == 0 {
            filters.session_ids = Some(vec!["a".into(), "c".into()]);
        }
        q.sessions = SessionListQuery::try_new(filters.clone()).unwrap();
        let actual = runtime
            .list_session_corpus(
                &SessionCorpusQuery::try_new(q.clone()).unwrap(),
                Some(&catalog),
            )
            .await;
        if conflict {
            assert!(
                matches!(actual, Err(Error::Integrity)),
                "step {step}: {command:?}"
            );
            continue;
        }
        let mut expected: Vec<_> = model
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let live = m.cut.is_some();
                let turn = m.cut.or_else(|| m.cold.then_some(m.cold_turn))?;
                if q.live.is_some_and(|v| v != live)
                    || q.persisted.is_some_and(|v| v != m.cold)
                    || turn < u64::from(options % 4)
                    || (options % 5 == 0 && i == 1)
                {
                    return None;
                }
                Some((
                    ids[i],
                    turn,
                    live,
                    m.cold,
                    Some(m.time.unwrap_or(1) + u64::from(!live && m.conflict)),
                ))
            })
            .collect();
        expected.sort_by(|a, b| {
            if options % 2 == 0 {
                a.0.cmp(b.0)
            } else {
                b.4.cmp(&a.4).then_with(|| a.0.cmp(b.0))
            }
        });
        let more = expected.len() > filters.limit;
        expected.truncate(filters.limit);
        let actual = actual.unwrap();
        assert_eq!(
            actual
                .sessions
                .iter()
                .map(|r| (
                    r.scope.session.as_str(),
                    r.turn,
                    r.live,
                    r.persisted,
                    r.created_at_ms
                ))
                .collect::<Vec<_>>(),
            expected,
            "step {step}: {command:?}"
        );
        assert_eq!(
            actual.next_after.as_deref(),
            if more {
                expected.last().map(|r| r.0)
            } else {
                None
            }
        );
        assert_eq!(
            actual.next_after_created_at_ms,
            if more && options % 2 != 0 {
                expected.last().and_then(|r| r.4)
            } else {
                None
            }
        );
    }
    drop(handles);
    runtime.shutdown().await.unwrap();
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn corpus_histories_resolve_generations_sources_and_filters(
        history in proptest::collection::vec((commands(),proptest::prelude::any::<u8>()),1..25)
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(check_history(history));
    }
}
