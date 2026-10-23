use super::*;
use kirin_core::{ToolPolicy, Toolbox};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Clone)]
struct Remote {
    label: &'static str,
    broken: Arc<AtomicBool>,
    lists: Arc<AtomicUsize>,
    gate: Arc<tokio::sync::Notify>,
    entered: Arc<tokio::sync::Notify>,
    hold: Arc<AtomicBool>,
}
impl ServerHandler for Remote {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(self.label.into());
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        if self.hold.load(Ordering::SeqCst) {
            self.entered.notify_one();
            self.gate.notified().await;
        }
        if self.broken.load(Ordering::SeqCst) {
            return Err(ErrorData::internal_error("not ready", None));
        }
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                "read",
                self.label,
                json!({"type":"object"}).as_object().unwrap().clone(),
            )],
            ..Default::default()
        })
    }
}
struct Fixture {
    remote: Remote,
    url: String,
    task: tokio::task::JoinHandle<()>,
}
impl Fixture {
    async fn start(label: &'static str) -> Self {
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        let remote = Remote {
            label,
            broken: Arc::default(),
            lists: Arc::default(),
            gate: Arc::default(),
            entered: Arc::default(),
            hold: Arc::default(),
        };
        let server = remote.clone();
        let service: StreamableHttpService<Remote, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(server.clone()),
                Default::default(),
                StreamableHttpServerConfig::default(),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let app = axum::Router::new().nest_service("/mcp", service);
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { remote, url, task }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
fn document(url: Option<&str>, poll: bool) -> Value {
    json!({
        "host":{"principal":"local","tenant":"test","system":"help"},
        "model":{"endpoint":"http://127.0.0.1:9/chat","model":"test"},
        "state_dir":"state",
        "mcp":url.map(|url| vec![json!({"transport":"http","name":"primary","url":url,"tools":{"read":{"kind":"read_only","poll":poll}}})]).unwrap_or_default()
    })
}
fn write(path: &std::path::Path, document: &Value) {
    std::fs::write(path, serde_json::to_vec(document).unwrap()).unwrap();
}
async fn setup(path: &std::path::Path) -> (Arc<ReloadableMcpTools>, Monitor) {
    let source = ConfigFile::try_new(path.to_owned()).unwrap();
    let loaded = source.load().await.unwrap();
    let hub = Arc::new(
        ReloadableMcpTools::connect(loaded.mcp, CancellationToken::new())
            .await
            .unwrap(),
    );
    let monitor = Monitor {
        source,
        tools: hub.clone(),
        applied: loaded.key,
    };
    (hub, monitor)
}
async fn observed(hub: &ReloadableMcpTools, source: Option<&str>, poll: bool, revision: u64) {
    assert_eq!(hub.revision().unwrap(), revision);
    assert_eq!(hub.cache_epoch().unwrap(), revision);
    let tools = hub.catalog().await.unwrap();
    assert_eq!(tools.len(), if source.is_some() { 4 } else { 0 });
    if let Some(label) = source {
        let tool = tools
            .iter()
            .find(|tool| tool.name == "primary__read")
            .unwrap();
        assert_eq!(tool.description, label);
        assert_eq!(tool.policy, ToolPolicy::ReadOnly { poll });
        assert!(hub.instructions().unwrap().contains(label));
    } else {
        assert!(hub.instructions().unwrap().is_empty());
    }
}
#[tokio::test]
async fn file_replacements_failures_and_retry_preserve_the_last_good_set() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    write(&path, &document(Some(&a.url), false));
    let (hub, mut monitor) = setup(&path).await;
    let cancel = CancellationToken::new();
    let mut unrelated = document(Some(&a.url), false);
    unrelated["host"]["system"] = json!("restart-only change");
    write(&path, &unrelated);
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Unchanged);
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
    std::fs::write(&path, serde_json::to_vec_pretty(&unrelated).unwrap()).unwrap();
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Unchanged);
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
    for invalid in [
        json!({}),
        json!({"mcp_reconnect":{"unknown":{"enabled":false}}}),
    ] {
        write(&path, &invalid);
        assert!(monitor.scan(&cancel).await.is_err());
        observed(&hub, Some("a"), false, 0).await;
    }
    std::fs::write(&path, b"{\"mcp\": [").unwrap();
    assert!(monitor.scan(&cancel).await.is_err());
    std::fs::remove_file(&path).unwrap();
    assert!(monitor.scan(&cancel).await.is_err());
    observed(&hub, Some("a"), false, 0).await;
    b.remote.broken.store(true, Ordering::SeqCst);
    write(&path, &document(Some(&b.url), true));
    assert!(monitor.scan(&cancel).await.is_err());
    observed(&hub, Some("a"), false, 0).await;
    b.remote.broken.store(false, Ordering::SeqCst);
    // Retry identical file bytes after remote recovery.
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Applied(1));
    observed(&hub, Some("b"), true, 1).await;
    assert_eq!(b.remote.lists.load(Ordering::SeqCst), 2);
    let mut policy_only = document(Some(&b.url), true);
    policy_only["mcp_reconnect"] = json!({"primary":{"enabled":false}});
    write(&path, &policy_only);
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Applied(2));
    observed(&hub, Some("b"), true, 2).await;
    assert_eq!(b.remote.lists.load(Ordering::SeqCst), 3);
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Unchanged);
    let replacement = dir.path().join("new.json");
    write(&replacement, &document(None, false));
    std::fs::rename(replacement, &path).unwrap();
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Applied(3));
    observed(&hub, None, false, 3).await;
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Unchanged);
}
#[tokio::test]
async fn file_admission_bounds_input_and_never_opens_invalid_sets() {
    assert!(ConfigFile::try_new(PathBuf::new()).is_err());
    let a = Fixture::start("a").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let source = ConfigFile::try_new(path.clone()).unwrap();
    std::fs::write(&path, vec![b' '; 1_000_001]).unwrap();
    assert!(source.load().await.is_err());
    let mut invalid = document(Some(&a.url), false);
    invalid["mcp_reconnect"] = json!({"other":{"enabled":false}});
    write(&path, &invalid);
    assert!(source.load().await.is_err());
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 0);
    write(&path, &document(None, false));
    let (hub, mut monitor) = setup(&path).await;
    write(&path, &document(Some(&a.url), false));
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        monitor.scan(&cancelled).await,
        Err(Error::Cancelled)
    ));
    observed(&hub, None, false, 0).await;
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 0);
}

async fn until(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn automatic_observer_retries_and_drop_stops_admission() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    write(&path, &document(Some(&a.url), false));
    let (hub, monitor) = setup(&path).await;
    b.remote.broken.store(true, Ordering::SeqCst);
    let watcher = McpWatcher::try_with_interval(
        monitor.source,
        hub.clone(),
        monitor.applied,
        Duration::from_millis(20),
    )
    .unwrap();
    write(&path, &document(Some(&b.url), true));
    until(|| b.remote.lists.load(Ordering::SeqCst) >= 2).await;
    observed(&hub, Some("a"), false, 0).await;
    b.remote.broken.store(false, Ordering::SeqCst);
    until(|| hub.revision().unwrap() == 1).await;
    observed(&hub, Some("b"), true, 1).await;
    let abort = watcher.task.abort_handle();
    drop(watcher);
    until(|| abort.is_finished()).await;
    write(&path, &document(Some(&a.url), false));
    observed(&hub, Some("b"), true, 1).await;
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn dropping_observer_during_discovery_cannot_publish_late() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    write(&path, &document(Some(&a.url), false));
    let (hub, monitor) = setup(&path).await;
    b.remote.hold.store(true, Ordering::SeqCst);
    write(&path, &document(Some(&b.url), false));
    let watcher = McpWatcher::try_with_interval(
        monitor.source,
        hub.clone(),
        monitor.applied,
        Duration::from_millis(10),
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), b.remote.entered.notified())
        .await
        .unwrap();
    observed(&hub, Some("a"), false, 0).await;
    let abort = watcher.task.abort_handle();
    drop(watcher);
    until(|| abort.is_finished()).await;
    b.remote.hold.store(false, Ordering::SeqCst);
    b.remote.gate.notify_one();
    observed(&hub, Some("a"), false, 0).await;
    // The source itself remains usable; an explicit replacement can recover.
    let loaded = ConfigFile::try_new(path).unwrap().load().await.unwrap();
    assert_eq!(
        hub.reload(loaded.mcp, CancellationToken::new())
            .await
            .unwrap(),
        1
    );
    observed(&hub, Some("b"), false, 1).await;
}

#[tokio::test]
async fn stopping_observer_joins_discovery_and_prevents_late_publication() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    write(&path, &document(Some(&a.url), false));
    let (hub, monitor) = setup(&path).await;
    b.remote.hold.store(true, Ordering::SeqCst);
    write(&path, &document(Some(&b.url), false));
    let watcher = McpWatcher::try_with_interval(
        monitor.source,
        hub.clone(),
        monitor.applied,
        Duration::from_millis(10),
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), b.remote.entered.notified())
        .await
        .unwrap();
    observed(&hub, Some("a"), false, 0).await;
    let abort = watcher.task.abort_handle();
    tokio::time::timeout(Duration::from_secs(5), watcher.stop())
        .await
        .unwrap()
        .unwrap();
    assert!(abort.is_finished());
    b.remote.hold.store(false, Ordering::SeqCst);
    b.remote.gate.notify_one();
    observed(&hub, Some("a"), false, 0).await;
    // The source itself remains usable; an explicit replacement can recover.
    let loaded = ConfigFile::try_new(path).unwrap().load().await.unwrap();
    assert_eq!(
        hub.reload(loaded.mcp, CancellationToken::new())
            .await
            .unwrap(),
        1
    );
    observed(&hub, Some("b"), false, 1).await;
}

#[derive(Clone, Debug)]
enum Command {
    Replace(u8, bool),
    Broken,
    Invalid,
    Partial,
    Remove,
    Unrelated,
    Observe,
}
fn commands() -> impl proptest::strategy::Strategy<Value = Vec<Command>> {
    use proptest::prelude::*;
    proptest::collection::vec(
        prop_oneof![
            6 => (0u8..3, any::<bool>()).prop_map(|(id,poll)| Command::Replace(id,poll)),
            2 => Just(Command::Broken),
            2 => Just(Command::Invalid),
            2 => Just(Command::Partial),
            1 => Just(Command::Remove),
            2 => Just(Command::Unrelated),
            2 => Just(Command::Observe),
        ],
        1..24,
    )
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Desired {
    Valid(u8, bool),
    Broken,
    Invalid,
    Missing,
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]
    #[test]
    fn configuration_files_follow_an_independent_last_good_model(history in commands()) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let a = Fixture::start("a").await;
            let b = Fixture::start("b").await;
            let bad = Fixture::start("broken").await;
            bad.remote.broken.store(true, Ordering::SeqCst);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.json");
            write(&path, &document(None, false));
            let (hub, mut monitor) = setup(&path).await;
            let cancel = CancellationToken::new();
            // Oracle contains only desired/applied source identities and counts;
            // no production config, parser or publication object is retained.
            let mut desired = Desired::Valid(0, false);
            let mut applied = (0u8, false);
            let mut revision = 0;
            let mut discoveries = [0usize;3];
            for (step, command) in history.iter().enumerate() {
                match command {
                    Command::Replace(id, poll) => {
                        let normalized = *id != 0 && *poll;
                        desired = Desired::Valid(*id, normalized);
                        let url = match id { 1 => Some(a.url.as_str()), 2 => Some(b.url.as_str()), _ => None };
                        let raw = document(url, *poll);
                        let replacement = dir.path().join("replacement.json");
                        write(&replacement, &raw);
                        std::fs::rename(replacement, &path).unwrap();
                    }
                    Command::Broken => {
                        desired = Desired::Broken;
                        let raw = document(Some(&bad.url), false);
                        write(&path, &raw);
                    }
                    Command::Invalid => {
                        desired = Desired::Invalid;
                        let mut raw = document(Some(&a.url), false);
                        raw["mcp_reconnect"] = json!({"unknown":{"enabled":false}});
                        write(&path, &raw);
                    }
                    Command::Partial => {
                        desired = Desired::Invalid;
                        std::fs::write(&path, b"{\"mcp\":[").unwrap();
                    }
                    Command::Remove => {
                        desired = Desired::Missing;
                        let _ = std::fs::remove_file(&path);
                    }
                    Command::Unrelated => {
                        // Change a fully valid host setting without changing the
                        // source identity, restoring the applied set if necessary.
                        desired = Desired::Valid(applied.0, applied.1);
                        let url = match applied.0 { 1 => Some(a.url.as_str()), 2 => Some(b.url.as_str()), _ => None };
                        let mut raw = document(url, applied.1);
                        raw["host"]["system"] = json!(format!("restart-only {step}"));
                        write(&path, &raw);
                    }
                    Command::Observe => {},
                }
                let expected = match desired {
                    Desired::Valid(id,poll) if applied == (id,poll) => Ok(Scan::Unchanged),
                    Desired::Valid(id,poll) => {
                        applied = (id,poll);
                        revision += 1;
                        if id != 0 { discoveries[usize::from(id)-1] += 1; }
                        Ok(Scan::Applied(revision))
                    }
                    Desired::Broken => { discoveries[2] += 1; Err(()) },
                    Desired::Invalid | Desired::Missing => Err(()),
                };
                let actual = monitor.scan(&cancel).await.map_err(|_| ());
                proptest::prop_assert_eq!(actual, expected, "step {} {:?}", step, command);
                observed(&hub, match applied.0 { 1=>Some("a"), 2=>Some("b"), _=>None }, applied.1, revision).await;
                proptest::prop_assert_eq!([
                    a.remote.lists.load(Ordering::SeqCst), b.remote.lists.load(Ordering::SeqCst), bad.remote.lists.load(Ordering::SeqCst)
                ], discoveries, "step {} {:?}", step, command);
            }
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn file_observer_reuses_unchanged_entries_and_ignores_semantic_noops() {
    let a = Fixture::start("a").await;
    let b = Fixture::start("b").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut raw = document(Some(&a.url), false);
    write(&path, &raw);
    let (hub, mut monitor) = setup(&path).await;
    let cancel = CancellationToken::new();
    let mut secondary = document(Some(&b.url), false)["mcp"][0].clone();
    secondary["name"] = json!("secondary");
    raw["mcp"].as_array_mut().unwrap().push(secondary);
    write(&path, &raw);
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Applied(1));
    raw["mcp"].as_array_mut().unwrap().reverse();
    raw["mcp_reconnect"] = json!({"primary":{}});
    write(&path, &raw);
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Applied(1));
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Unchanged);
    assert_eq!(hub.cache_epoch().unwrap(), 1);
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
    assert_eq!(b.remote.lists.load(Ordering::SeqCst), 1);
    raw["mcp"].as_array_mut().unwrap().remove(0);
    write(&path, &raw);
    assert_eq!(monitor.scan(&cancel).await.unwrap(), Scan::Applied(2));
    assert_eq!(a.remote.lists.load(Ordering::SeqCst), 1);
    assert_eq!(b.remote.lists.load(Ordering::SeqCst), 1);
    observed(&hub, Some("a"), false, 2).await;
    hub.close().unwrap();
}

#[tokio::test]
async fn startup_overrides_are_validated_and_observed_without_duplicate_connections() {
    let server = Fixture::start("optional").await;
    server.remote.broken.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut config = document(Some(&server.url), false);
    config["mcp_startup"] = json!({"primary":"optional"});
    config["mcp_reconnect"] = json!({"primary":{"enabled":false}});
    write(&path, &config);
    let (hub, mut monitor) = setup(&path).await;
    observed(&hub, None, false, 0).await;
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 1);
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Unchanged
    );
    server.remote.broken.store(false, Ordering::SeqCst);
    config["mcp_startup"] = json!({"primary":"required"});
    write(&path, &config);
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Applied(1)
    );
    observed(&hub, Some("optional"), false, 1).await;
    config["mcp_startup"] = json!({"unknown":"background"});
    write(&path, &config);
    assert!(matches!(
        monitor.scan(&CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    observed(&hub, Some("optional"), false, 1).await;
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 2);
    config["mcp_startup"] = json!({"primary":"invalid"});
    write(&path, &config);
    assert!(monitor.scan(&CancellationToken::new()).await.is_err());
    observed(&hub, Some("optional"), false, 1).await;
    hub.close().unwrap();
}

#[tokio::test]
async fn background_file_update_publishes_config_before_discovery_without_repeated_attempts() {
    let server = Fixture::start("background").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    write(&path, &document(None, false));
    let (hub, mut monitor) = setup(&path).await;
    server.remote.hold.store(true, Ordering::SeqCst);
    let mut config = document(Some(&server.url), false);
    config["mcp_startup"] = json!({"primary":"background"});
    write(&path, &config);
    assert_eq!(
        tokio::time::timeout(
            Duration::from_secs(1),
            monitor.scan(&CancellationToken::new())
        )
        .await
        .unwrap()
        .unwrap(),
        Scan::Applied(1)
    );
    tokio::time::timeout(Duration::from_secs(3), server.remote.entered.notified())
        .await
        .unwrap();
    observed(&hub, None, false, 1).await;
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Unchanged
    );
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 1);
    server.remote.hold.store(false, Ordering::SeqCst);
    server.remote.gate.notify_one();
    tokio::time::timeout(Duration::from_secs(3), async {
        while hub.catalog().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    observed(&hub, Some("background"), false, 1).await;
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 1);
    hub.close().unwrap();
}

#[tokio::test]
async fn request_deadline_updates_are_watched_and_invalid_overrides_preserve_last_good_state() {
    let server = Fixture::start("deadline").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut config = document(Some(&server.url), false);
    write(&path, &config);
    let (hub, mut monitor) = setup(&path).await;
    config["mcp_request_timeout_ms"] = json!({"primary": 60_000});
    write(&path, &config);
    // Explicit default and implicit default are the same admitted configuration.
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Applied(0)
    );
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 1);
    config["mcp_request_timeout_ms"] = json!({"primary": 2500});
    write(&path, &config);
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Applied(1)
    );
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Unchanged
    );
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 2);
    for invalid in [
        json!({"unknown": 100}),
        json!({"primary":0}),
        json!({"primary":2_147_483_648_u64}),
        json!({"primary":1.5}),
        json!({"primary":"100"}),
        json!({"primary":null}),
    ] {
        config["mcp_request_timeout_ms"] = invalid;
        write(&path, &config);
        assert!(monitor.scan(&CancellationToken::new()).await.is_err());
        observed(&hub, Some("deadline"), false, 1).await;
        assert_eq!(server.remote.lists.load(Ordering::SeqCst), 2);
    }
    config
        .as_object_mut()
        .unwrap()
        .remove("mcp_request_timeout_ms");
    write(&path, &config);
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Applied(2)
    );
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 3);
    hub.close().unwrap();
}

#[tokio::test]
async fn protocol_updates_are_watched_and_invalid_overrides_preserve_last_good_state() {
    let server = Fixture::start("protocol").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut config = document(Some(&server.url), false);
    write(&path, &config);
    let (hub, mut monitor) = setup(&path).await;
    for (protocol, revision, lists) in [("legacy", 0, 1), ("auto", 1, 2), ("modern", 2, 3)] {
        config["mcp_protocols"] = json!({"primary": protocol});
        write(&path, &config);
        assert_eq!(
            monitor.scan(&CancellationToken::new()).await.unwrap(),
            Scan::Applied(revision)
        );
        assert_eq!(
            monitor.scan(&CancellationToken::new()).await.unwrap(),
            Scan::Unchanged
        );
        observed(&hub, Some("protocol"), false, revision).await;
        assert_eq!(server.remote.lists.load(Ordering::SeqCst), lists);
    }
    for invalid in [
        json!({"unknown":"auto"}),
        json!({"Primary":"auto"}),
        json!({"primary":"invalid"}),
        json!({"primary":null}),
        json!({"primary":1}),
    ] {
        config["mcp_protocols"] = invalid;
        write(&path, &config);
        assert!(monitor.scan(&CancellationToken::new()).await.is_err());
        observed(&hub, Some("protocol"), false, 2).await;
        assert_eq!(server.remote.lists.load(Ordering::SeqCst), 3);
    }
    config.as_object_mut().unwrap().remove("mcp_protocols");
    write(&path, &config);
    assert_eq!(
        monitor.scan(&CancellationToken::new()).await.unwrap(),
        Scan::Applied(3)
    );
    assert_eq!(server.remote.lists.load(Ordering::SeqCst), 4);
    hub.close().unwrap();
}
