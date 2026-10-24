use super::*;
use tokio::sync::mpsc;

struct QueryProbe {
    entered: mpsc::UnboundedSender<&'static str>,
    dropped: mpsc::UnboundedSender<&'static str>,
    release: Semaphore,
}
struct QueryGuard<'a>(&'a QueryProbe, &'static str);
impl Drop for QueryGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.dropped.send(self.1);
    }
}
impl QueryProbe {
    async fn wait<T>(&self, kind: &'static str) -> Result<T> {
        let _guard = QueryGuard(self, kind);
        self.entered.send(kind).unwrap();
        self.release.acquire().await.unwrap().forget();
        Err(Error::Adapter("private query failure".into()))
    }
}
#[async_trait]
impl SessionReader for QueryProbe {
    async fn read(&self, _: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        self.wait("get").await
    }
}
#[async_trait]
impl SessionCatalog for QueryProbe {
    async fn list(&self, _: &SessionListQuery) -> Result<SessionPage> {
        self.wait("list").await
    }
}
#[async_trait]
impl SessionSearch for QueryProbe {
    async fn search(&self, _: &SessionSearchQuery) -> Result<SessionSearchPage> {
        self.wait("search").await
    }
}
#[async_trait]
impl SessionMessageSearch for QueryProbe {
    async fn search_messages(
        &self,
        _: &SessionMessageSearchQuery,
    ) -> Result<Option<SessionMessageSearchPage>> {
        self.wait("search_messages").await
    }
}
#[async_trait]
impl SessionHistoryReader for QueryProbe {
    async fn history(&self, _: &SessionHistoryQuery) -> Result<Option<SessionHistoryPage>> {
        self.wait("history").await
    }
}
async fn event(rx: &mut mpsc::UnboundedReceiver<&'static str>) -> &'static str {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("query future was not released")
        .unwrap()
}
async fn query(wire: &mut Wire, id: u32, kind: &str) {
    let args = match kind {
        "get" | "observe" | "history" => json!({"session":"a"}),
        "observe_many" => json!({"sessions":["a"]}),
        "list" | "list_live" => json!({}),
        "search" | "search_live" => json!({"text":"word"}),
        "search_messages" | "search_messages_live" => json!({"session":"a", "text":"word"}),
        _ => unreachable!(),
    };
    wire.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":format!("kirin_session_{kind}"),"arguments":args}})).await;
}
async fn cancel_query(wire: &mut Wire, id: u32) {
    wire.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id,"reason":"stop query"}})).await;
}
async fn ping(wire: &mut Wire, id: u32) {
    wire.send(json!({"jsonrpc":"2.0","id":id,"method":"ping"}))
        .await;
    let response = wire.recv().await;
    assert_eq!(
        response["id"], id,
        "cancelled query must not publish a late response"
    );
    assert_eq!(response["result"], json!({}));
}
fn probe() -> (
    Arc<QueryProbe>,
    mpsc::UnboundedReceiver<&'static str>,
    mpsc::UnboundedReceiver<&'static str>,
) {
    let (entered_tx, entered) = mpsc::unbounded_channel();
    let (dropped_tx, dropped) = mpsc::unbounded_channel();
    (
        Arc::new(QueryProbe {
            entered: entered_tx,
            dropped: dropped_tx,
            release: Semaphore::new(0),
        }),
        entered,
        dropped,
    )
}

#[tokio::test]
async fn all_session_queries_release_cancelled_futures_and_keep_connection_usable() {
    let (runtime, model, _) = setup();
    let (probe, mut entered, mut dropped) = probe();
    let mut wire = Wire::with_sessions(runtime.clone(), Some(probe.clone())).await;
    for (index, kind) in [
        "get",
        "observe",
        "observe_many",
        "list",
        "list_live",
        "search",
        "search_messages",
        "search_live",
        "search_messages_live",
        "history",
    ]
    .into_iter()
    .enumerate()
    {
        let id = index as u32 + 1;
        query(&mut wire, id, kind).await;
        let backend_kind = match kind {
            "observe" => "get",
            "observe_many" | "list_live" | "search_live" => "list",
            "search_messages_live" => "get",
            _ => kind,
        };
        assert_eq!(event(&mut entered).await, backend_kind);
        cancel_query(&mut wire, id).await;
        assert_eq!(event(&mut dropped).await, backend_kind);
        ping(&mut wire, id + 100).await;
    }
    assert_eq!(model.entered.available_permits(), 0);
    // A later query still completes normally, with sanitized adapter errors.
    query(&mut wire, 10, "get").await;
    assert_eq!(event(&mut entered).await, "get");
    probe.release.add_permits(1);
    let response = wire.recv().await;
    assert_eq!(response["id"], 10);
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(
        response["result"]["structuredContent"]["code"],
        "session_read_failed"
    );
    assert!(!response.to_string().contains("private query failure"));
    assert_eq!(event(&mut dropped).await, "get");
    query(&mut wire, 20, "observe_many").await;
    assert_eq!(event(&mut entered).await, "list");
    probe.release.add_permits(1);
    let response = wire.recv().await;
    assert_eq!(response["id"], 20);
    assert_eq!(response["result"]["isError"], false);
    let entries = response["result"]["structuredContent"]["sessions"]
        .as_array()
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["scope"]["session"], "a");
    assert_eq!(entries[0]["status"], "rejected");
    assert_eq!(entries[0]["error"]["code"], "session_read_failed");
    assert!(!response.to_string().contains("private query failure"));
    assert_eq!(event(&mut dropped).await, "list");
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancellation_is_request_scoped_and_disconnect_releases_remaining_query() {
    let (runtime, _, _) = setup();
    let (probe, mut entered, mut dropped) = probe();
    let mut wire = Wire::with_sessions(runtime.clone(), Some(probe.clone())).await;
    query(&mut wire, 1, "get").await;
    assert_eq!(event(&mut entered).await, "get");
    query(&mut wire, 2, "history").await;
    assert_eq!(event(&mut entered).await, "history");
    cancel_query(&mut wire, 999).await;
    ping(&mut wire, 100).await;
    assert!(dropped.try_recv().is_err());
    cancel_query(&mut wire, 1).await;
    assert_eq!(event(&mut dropped).await, "get");
    cancel_query(&mut wire, 1).await; // stale cancellation is harmless
    ping(&mut wire, 101).await;
    assert!(dropped.try_recv().is_err());
    wire.writer.shutdown().await.unwrap();
    // The SDK drains pending responses on EOF before cancelling handlers.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(8), dropped.recv())
            .await
            .expect("disconnect did not release query")
            .unwrap(),
        "history"
    );
    runtime.shutdown().await.unwrap();
}

#[derive(Clone, Debug)]
enum Operation {
    Start(u8),
    Cancel(u8),
    Complete,
    Ping,
}
fn operations() -> impl proptest::strategy::Strategy<Value = Operation> {
    use proptest::prelude::*;
    prop_oneof![
        3 => (0u8..5).prop_map(Operation::Start),
        2 => any::<u8>().prop_map(Operation::Cancel),
        2 => Just(Operation::Complete),
        1 => Just(Operation::Ping),
    ]
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn query_histories_keep_cancellation_and_settlement_request_scoped(
        history in proptest::collection::vec(operations(), 1..25)
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (runtime, model, store) = setup();
            let (probe, mut entered, mut dropped) = probe();
            let mut wire = Wire::with_sessions(runtime.clone(), Some(probe.clone())).await;
            // Independent model: accepted calls remain in FIFO order until one
            // exact cancellation or one completion removes them.
            let mut active: Vec<(u32, &'static str)> = Vec::new();
            let mut next_id = 1;
            for (step, operation) in history.iter().enumerate() {
                match operation {
                    Operation::Start(kind) => {
                        let kind = ["get", "list", "search", "search_messages", "history"][usize::from(*kind)];
                        query(&mut wire, next_id, kind).await;
                        assert_eq!(event(&mut entered).await, kind, "step {step}: {operation:?}");
                        active.push((next_id, kind));
                        next_id += 1;
                    }
                    Operation::Cancel(index) => {
                        if !active.is_empty() && index % 3 != 0 {
                            let index = usize::from(*index) % active.len();
                            let (id, kind) = active.remove(index);
                            cancel_query(&mut wire, id).await;
                            assert_eq!(event(&mut dropped).await, kind, "step {step}: {operation:?}");
                        } else {
                            cancel_query(&mut wire, 50_000).await;
                        }
                    }
                    Operation::Complete if !active.is_empty() => {
                        let (id, kind) = active.remove(0);
                        probe.release.add_permits(1);
                        let response = wire.recv().await;
                        assert_eq!(response["id"], id, "step {step}: {operation:?}");
                        assert_eq!(response["result"]["structuredContent"]["code"], "session_read_failed");
                        assert_eq!(event(&mut dropped).await, kind);
                        // A completed ID cannot cancel a different outstanding request.
                        cancel_query(&mut wire, id).await;
                    }
                    Operation::Complete | Operation::Ping => {}
                }
                ping(&mut wire, 1000 + step as u32).await;
                assert!(dropped.try_recv().is_err(), "unexpected cancellation at step {step}: {operation:?}");
                assert!(entered.try_recv().is_err());
                assert_eq!(model.entered.available_permits(), 0);
                assert!(store.load(&runtime.scope("a".into()).unwrap().key().unwrap()).await.unwrap().is_none());
            }
            for (id, kind) in active {
                cancel_query(&mut wire, id).await;
                assert_eq!(event(&mut dropped).await, kind);
            }
            ping(&mut wire, 2000).await;
            runtime.shutdown().await.unwrap();
        });
    }
}

#[tokio::test]
async fn wire_observation_reads_live_without_storage_or_tentative_fragments() {
    let (runtime, model, _) = setup_preview(Some("tentative fragment".into()));
    let (probe, mut entered, _) = probe();
    let mut wire = Wire::with_sessions(runtime.clone(), Some(probe)).await;
    wire.call(1, "a", None).await;
    model.entered.acquire().await.unwrap().forget();
    query(&mut wire, 2, "observe").await;
    let response = wire.recv().await;
    assert_eq!(response["id"], 2);
    let cut = &response["result"]["structuredContent"];
    assert_eq!(cut["source"], "live");
    assert_eq!(cut["scope"]["session"], "a");
    assert!(!cut.to_string().contains("tentative fragment"));
    let text = response["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), *cut);
    assert!(entered.try_recv().is_err());
    model.release.add_permits(1);
    let final_result = wire.recv().await;
    assert_eq!(final_result["id"], 1);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn wire_idle_registration_observation_bypasses_storage_until_detachment() {
    let (_, model, store) = setup();
    let runtime = Runtime::try_new_scoped(
        crate::HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        2,
    )
    .unwrap();
    let registration = runtime
        .register_session(
            "a".into(),
            model.clone(),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let (probe, mut entered, mut dropped) = probe();
    let mut wire = Wire::with_sessions(runtime.clone(), Some(probe)).await;
    wire.call(1, "a", None).await;
    model.entered.acquire().await.unwrap().forget();
    model.release.add_permits(1);
    assert_eq!(wire.recv().await["id"], 1);
    query(&mut wire, 2, "observe").await;
    let response = wire.recv().await;
    assert_eq!(response["id"], 2);
    let cut = &response["result"]["structuredContent"];
    assert_eq!(cut["source"], "live");
    assert_eq!(cut["checkpoint"]["turn"], 1);
    assert!(entered.try_recv().is_err());
    registration.dispose().unwrap();
    query(&mut wire, 3, "observe").await;
    assert_eq!(event(&mut entered).await, "get");
    cancel_query(&mut wire, 3).await;
    assert_eq!(event(&mut dropped).await, "get");
    ping(&mut wire, 4).await;
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn wire_corpus_lists_active_and_idle_cuts_and_removes_disposed_generations() {
    let (_, model, store) = setup();
    let runtime = Runtime::try_new_scoped(
        crate::HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        2,
    )
    .unwrap();
    let registration = runtime
        .register_session(
            "a".into(),
            model.clone(),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    // This independent empty catalog deliberately does not report the runtime's
    // memory store. The persisted flag describes the supplied catalog's evidence.
    let root = tempfile::tempdir().unwrap();
    let reader = Arc::new(kirin_store::FileStoreReader::try_new(root.path()).unwrap());
    let mut wire = Wire::with_sessions(runtime.clone(), Some(reader)).await;
    wire.call(1, "a", None).await;
    model.entered.acquire().await.unwrap().forget();
    for id in [2, 3] {
        if id == 3 {
            model.release.add_permits(1);
            assert_eq!(wire.recv().await["id"], 1);
        }
        query(&mut wire, id, "list_live").await;
        let response = wire.recv().await;
        assert_eq!(response["id"], id);
        let page: SessionCorpusPage =
            serde_json::from_value(response["result"]["structuredContent"].clone()).unwrap();
        assert_eq!(page.sessions.len(), 1);
        assert_eq!(page.sessions[0].scope.session, "a");
        assert_eq!(page.sessions[0].turn, 1);
        assert!(page.sessions[0].live);
        assert!(!page.sessions[0].persisted);
    }
    registration.dispose().unwrap();
    query(&mut wire, 4, "list_live").await;
    assert_eq!(
        wire.recv().await["result"]["structuredContent"]["sessions"],
        json!([])
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn wire_searches_active_and_idle_cuts_with_endpoint_bound_cursors() {
    let (_, model, store) = setup();
    let runtime = Runtime::try_new_scoped(
        crate::HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        2,
    )
    .unwrap();
    let registration = runtime
        .register_session(
            "a".into(),
            model.clone(),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let reader = Arc::new(kirin_store::FileStoreReader::try_new(root.path()).unwrap());
    let mut wire = Wire::with_sessions(runtime.clone(), Some(reader)).await;
    wire.call(1, "a", None).await;
    model.entered.acquire().await.unwrap().forget();
    let mut active_revision = None;
    for (id, active) in [(2, true), (3, false)] {
        if !active {
            model.release.add_permits(1);
            assert_eq!(wire.recv().await["id"], 1);
        }
        wire.send(json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"kirin_session_search_live","arguments":{"text":"a"}}})).await;
        let response = wire.recv().await;
        assert_eq!(response["id"], id);
        let page: SessionCorpusSearchPage =
            serde_json::from_value(response["result"]["structuredContent"].clone()).unwrap();
        assert_eq!(page.hits.len(), 1);
        assert!(page.hits[0].session.live);
        assert!(!page.hits[0].session.persisted);
        if active {
            active_revision = Some(page.hits[0].session.revision);
        } else {
            assert!(page.hits[0].session.revision > active_revision.unwrap());
        }
    }
    wire.send(json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"kirin_session_search_messages_live","arguments":{"session":"a","text":"a","limit":1}}})).await;
    let response = wire.recv().await;
    let page: SessionLiveMessageSearchPage =
        serde_json::from_value(response["result"]["structuredContent"].clone()).unwrap();
    assert_eq!(page.hits.len(), 1);
    let cursor = page.next_cursor.as_ref().unwrap();
    wire.send(json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"kirin_session_search_live","arguments":{"text":"a","limit":1,"cursor":cursor}}})).await;
    let response = wire.recv().await;
    assert_eq!(response["id"], 5);
    assert!(response.get("error").is_some() || response["result"]["isError"] == true);
    registration.dispose().unwrap();
    wire.send(json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"kirin_session_search_live","arguments":{"text":"a"}}})).await;
    assert_eq!(
        wire.recv().await["result"]["structuredContent"]["hits"],
        json!([])
    );
    runtime.shutdown().await.unwrap();
}
