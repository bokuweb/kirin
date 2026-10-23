//! This executable is both the test runner and its real stdio child fixture.
//! `harness = false` keeps test-runner output off the child's JSON-RPC stdout.
use kirin_core::{ToolCall, ToolPolicy, Toolbox, Verification, VerificationData};
use kirin_mcp::{
    Connection, McpConfiguration, McpProtocol, McpStartup, McpTools, ReconnectPolicy,
    ReloadableMcpTools,
};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn record(path: &Path, event: &str) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{event}").unwrap();
}

struct ChildServer {
    generation: usize,
    journal: PathBuf,
}
impl ServerHandler for ChildServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some(format!("stdio-generation-{}", self.generation));
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: ["read", "write"]
                .into_iter()
                .map(|name| {
                    Tool::new(
                        name,
                        format!("generation-{}", self.generation),
                        json!({"type":"object"}).as_object().unwrap().clone(),
                    )
                })
                .collect(),
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if request.name == "write" {
            record(&self.journal, "accepted-mutation");
            // The mutation was accepted, but the caller never receives a reply.
            std::process::exit(23);
        }
        Ok(CallToolResult::structured(json!({"generation":self.generation})).into())
    }
}

async fn child(journal: PathBuf, address: &str, mode: &str) {
    let generation = std::fs::read_to_string(&journal)
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == "spawn")
        .count()
        + 1;
    record(&journal, "spawn");
    // Every generation owns the same listening address. An overlapping old child
    // makes the new fixture fail and records evidence, even if discovery retries.
    let listener = match TcpListener::bind(address) {
        Ok(listener) => listener,
        Err(_) => {
            record(&journal, "overlap");
            std::process::exit(24);
        }
    };
    if generation == 1 && mode == "initial-crash" {
        std::process::exit(23);
    }
    if generation > 1 && mode == "crash-loop" {
        std::process::exit(23);
    }
    if generation > 1 && mode == "stall-handshake" {
        record(&journal, "stalled-handshake");
        std::future::pending::<()>().await;
    }
    ChildServer {
        generation,
        journal: journal.clone(),
    }
    .serve(rmcp::transport::stdio())
    .await
    .unwrap()
    .waiting()
    .await
    .unwrap();
    if mode == "ignore-eof" {
        record(&journal, "ignored-eof");
        std::future::pending::<()>().await;
    }
    drop(listener);
}

struct Fixture {
    directory: tempfile::TempDir,
    address: String,
}
impl Fixture {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Self {
            directory: tempfile::tempdir().unwrap(),
            address: listener.local_addr().unwrap().to_string(),
        }
    }
    fn journal(&self) -> PathBuf {
        self.directory.path().join("events")
    }
    fn events(&self) -> Vec<String> {
        std::fs::read_to_string(self.journal())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
    fn count(&self, event: &str) -> usize {
        self.events().iter().filter(|line| *line == event).count()
    }
    async fn wait_for(&self, event: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.count(event) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("missing {event}: {:?}", self.events()));
    }
    fn connection(&self, mode: &str) -> Connection {
        Connection::Stdio {
            name: "child".into(),
            command: std::env::current_exe().unwrap().to_str().unwrap().into(),
            args: vec![
                "--mcp-fixture".into(),
                self.journal().to_str().unwrap().into(),
                self.address.clone(),
                mode.into(),
            ],
            env: BTreeMap::new(),
            tools: BTreeMap::from([
                ("read".into(), ToolPolicy::ReadOnly { poll: false }),
                (
                    "write".into(),
                    ToolPolicy::Mutation {
                        approval: true,
                        verification: Verification::try_new(VerificationData {
                            tool: "child__read".into(),
                            arguments: json!({}),
                            expected: BTreeMap::from([("/generation".into(), json!(1))]),
                        })
                        .unwrap(),
                    },
                ),
            ]),
        }
    }
    async fn connect(&self, mode: &str, attempts: u32) -> McpTools {
        let configuration = McpConfiguration::try_new(
            vec![self.connection(mode)],
            BTreeMap::from([(
                "child".into(),
                ReconnectPolicy::try_new(true, 10, 1_000, attempts).unwrap(),
            )]),
        )
        .unwrap()
        // These histories count live legacy session generations, excluding discovery siblings.
        .try_with_protocols(BTreeMap::from([("child".into(), McpProtocol::Legacy)]))
        .unwrap();
        McpTools::connect_configuration(configuration)
            .await
            .unwrap()
    }
    fn assert_all_children_gone(&self) {
        let _listener = TcpListener::bind(&self.address).expect("child still owns its socket");
        assert_eq!(self.count("overlap"), 0, "{:?}", self.events());
    }
}

async fn crash(hub: &McpTools) {
    assert!(
        hub.execute(
            &ToolCall::try_call("crash", "child__write", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .is_err()
    );
}

async fn crash_recovers_without_replaying_the_accepted_mutation() {
    let fixture = Fixture::new();
    let hub = fixture.connect("recover", 2).await;
    crash(&hub).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !hub.instructions().unwrap().contains("stdio-generation-2") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let result = hub
        .execute(
            &ToolCall::try_call("read", "child__read", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.data()["generation"], json!(2));
    hub.close().await;
    assert_eq!(fixture.count("spawn"), 2);
    assert_eq!(fixture.count("accepted-mutation"), 1);
    fixture.assert_all_children_gone();
}

async fn child_startup_crash_loop_exhausts_and_stays_terminal() {
    let fixture = Fixture::new();
    let hub = fixture.connect("crash-loop", 2).await;
    crash(&hub).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !hub.catalog().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(hub.instructions().unwrap(), "");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fixture.count("spawn"), 3);
    hub.close().await;
    fixture.assert_all_children_gone();
}

async fn close_kills_a_child_that_ignores_stdin_eof() {
    let fixture = Fixture::new();
    let hub = fixture.connect("ignore-eof", 2).await;
    tokio::time::timeout(Duration::from_secs(5), hub.close())
        .await
        .expect("uncooperative child exceeded the shutdown bound");
    assert_eq!(fixture.count("ignored-eof"), 1);
    assert_eq!(fixture.count("spawn"), 1);
    fixture.assert_all_children_gone();
}

async fn close_kills_a_replacement_stalled_before_handshake() {
    let fixture = Fixture::new();
    let hub = fixture.connect("stall-handshake", 2).await;
    crash(&hub).await;
    fixture.wait_for("stalled-handshake").await;
    tokio::time::timeout(Duration::from_secs(5), hub.close())
        .await
        .expect("stalled child exceeded the shutdown bound");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fixture.count("spawn"), 2);
    assert_eq!(fixture.count("accepted-mutation"), 1);
    fixture.assert_all_children_gone();
}

async fn optional_initial_child_crash_recovers_without_overlapping_processes() {
    let fixture = Fixture::new();
    let configuration = McpConfiguration::try_with_startup(
        vec![fixture.connection("initial-crash")],
        BTreeMap::from([(
            "child".into(),
            ReconnectPolicy::try_new(true, 10, 1_000, 2).unwrap(),
        )]),
        BTreeMap::from([("child".into(), McpStartup::Optional)]),
    )
    .unwrap()
    .try_with_protocols(BTreeMap::from([("child".into(), McpProtocol::Legacy)]))
    .unwrap();
    let hub = McpTools::connect_configuration(configuration)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !hub.instructions().unwrap().contains("stdio-generation-2") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture.count("spawn"), 2);
    assert_eq!(fixture.count("accepted-mutation"), 0);
    assert!(
        hub.catalog()
            .await
            .unwrap()
            .iter()
            .any(|tool| tool.name == "child__read")
    );
    hub.close().await;
    fixture.assert_all_children_gone();
}

async fn reloadable_shutdown_joins_current_and_retired_children() {
    let retired = Fixture::new();
    let current = Fixture::new();
    let configuration = |fixture: &Fixture| {
        McpConfiguration::try_new(vec![fixture.connection("ignore-eof")], BTreeMap::new())
            .unwrap()
            .try_with_protocols(BTreeMap::from([("child".into(), McpProtocol::Legacy)]))
            .unwrap()
    };
    let hub = ReloadableMcpTools::connect(configuration(&retired), CancellationToken::new())
        .await
        .unwrap();
    assert!(TcpListener::bind(&retired.address).is_err());
    hub.reload(configuration(&current), CancellationToken::new())
        .await
        .unwrap();
    assert!(TcpListener::bind(&current.address).is_err());
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(5), hub.shutdown())
            .await
            .unwrap()
            .unwrap();
        retired.assert_all_children_gone();
        current.assert_all_children_gone();
    }
    assert_eq!(retired.count("spawn"), 1);
    assert_eq!(current.count("spawn"), 1);
}

#[tokio::main]
async fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--mcp-fixture") {
        child(PathBuf::from(&args[2]), &args[3], &args[4]).await;
        return;
    }
    optional_initial_child_crash_recovers_without_overlapping_processes().await;
    println!("test optional_initial_child_crash_recovers_without_overlapping_processes ... ok");
    crash_recovers_without_replaying_the_accepted_mutation().await;
    println!("test crash_recovers_without_replaying_the_accepted_mutation ... ok");
    child_startup_crash_loop_exhausts_and_stays_terminal().await;
    println!("test child_startup_crash_loop_exhausts_and_stays_terminal ... ok");
    close_kills_a_child_that_ignores_stdin_eof().await;
    println!("test close_kills_a_child_that_ignores_stdin_eof ... ok");
    close_kills_a_replacement_stalled_before_handshake().await;
    println!("test close_kills_a_replacement_stalled_before_handshake ... ok");
    reloadable_shutdown_joins_current_and_retired_children().await;
    println!("test reloadable_shutdown_joins_current_and_retired_children ... ok");
}
