//! Raw stdio recovery histories shared with the actual upstream supervisor/SDK.
//! File barriers hold replacement discovery so publication is observed explicitly.
use kirin_core::{ToolCall, ToolPolicy, Toolbox, Verification, VerificationData};
use kirin_mcp::{
    Connection, McpConfiguration, McpProtocol, McpResourceScope, McpTools, ReconnectPolicy,
    ScopedMcpResourceView, ScopedMcpResources,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    net::TcpListener,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
#[path = "shared_recovery/http.rs"]
mod http;
#[path = "shared_recovery/http_negotiation.rs"]
mod http_negotiation;
#[path = "shared_recovery/instructions.rs"]
mod instructions;
#[path = "shared_recovery/negotiation.rs"]
mod negotiation;

#[derive(Deserialize)]
struct Scenario {
    name: String,
    #[serde(default)]
    modern: bool,
    enabled: bool,
    rejected_generations: Vec<usize>,
    outcome: String,
    expected_initializations: usize,
}
fn scenarios() -> Vec<Scenario> {
    serde_json::from_str(include_str!("fixtures/recovery.json")).unwrap()
}
fn events(directory: &Path) -> Vec<Value> {
    std::fs::read_to_string(directory.join("wire.jsonl"))
        .unwrap_or_default()
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn record(directory: &Path, value: Value) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("wire.jsonl"))
        .unwrap();
    writeln!(file, "{value}").unwrap();
}
fn serve(scenario: &Scenario, directory: &Path, address: &str) {
    // This socket is held for the complete process lifetime, including SDK
    // negotiation probes. A replacement cannot hide an overlapping old child.
    let _lease = TcpListener::bind(address).unwrap_or_else(|error| {
        record(directory, json!({"event":"overlap"}));
        panic!("overlapping fixture children: {error}");
    });
    record(directory, json!({"event":"spawn"}));
    let mut generation = 0;
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if message["method"] == "initialize"
            || (scenario.modern && (message["method"] == "server/discover" || generation == 0))
        {
            generation = events(directory)
                .iter()
                .filter(|event| {
                    event["request"]["method"]
                        == if scenario.modern {
                            "tools/list"
                        } else {
                            "initialize"
                        }
                })
                .count()
                + 1;
        }
        record(
            directory,
            json!({"generation":generation,"pid":std::process::id(),"request":message}),
        );
        let Some(id) = message.get("id") else {
            continue;
        };
        if scenario.modern {
            let meta = &message["params"]["_meta"];
            assert_eq!(
                meta["io.modelcontextprotocol/protocolVersion"],
                "2026-07-28"
            );
            assert!(meta["io.modelcontextprotocol/clientInfo"].is_object());
            assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
        }
        let mut result = match message["method"].as_str().unwrap() {
            "server/discover" if scenario.modern => json!({
                "resultType":"complete", "supportedVersions":["2026-07-28"],
                "capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private",
                "instructions":format!("guidance-{generation}"),
                "_meta":{"io.modelcontextprotocol/serverInfo":{"name":"recovery-fixture","version":"1"}}
            }),
            "server/discover" => {
                writeln!(
                    output,
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{
                        "code":-32601,"message":"legacy fixture"
                    }})
                )
                .unwrap();
                output.flush().unwrap();
                continue;
            }
            "initialize" if !scenario.modern => json!({
                "protocolVersion":message["params"]["protocolVersion"],
                "serverInfo":{"name":"recovery-fixture","version":"1"},
                "capabilities":{"tools":{}},
                "instructions":format!("guidance-{generation}")
            }),
            "tools/list" => {
                if generation > 1 {
                    record(
                        directory,
                        json!({"event":"catalog-held","generation":generation}),
                    );
                    while !directory.join(format!("release-{generation}")).exists() {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                if scenario.rejected_generations.contains(&generation) {
                    writeln!(
                        output,
                        "{}",
                        json!({"jsonrpc":"2.0","id":id,"error":{
                            "code":-32603,"message":"catalog unavailable"
                        }})
                    )
                    .unwrap();
                    output.flush().unwrap();
                    continue;
                }
                json!({"tools":(["read","write"].map(|name|json!({
                    "name":name,"description":format!("generation-{generation}"),
                    "inputSchema":{"type":"object"}
                })))})
            }
            "tools/call" => match message["params"]["name"].as_str().unwrap() {
                "write" => {
                    // Accepted mutation with a lost response. Replay would be
                    // visible as an additional tools/call in this journal.
                    std::process::exit(23);
                }
                "read" => json!({"content":[],"structuredContent":{"generation":generation}}),
                name => panic!("unexpected tool: {name}"),
            },
            method => panic!("unexpected request: {method}"),
        };
        if scenario.modern {
            result["resultType"] = json!("complete");
            if message["method"] == "tools/list" {
                result["ttlMs"] = json!(0);
                result["cacheScope"] = json!("private");
            }
        }
        writeln!(
            output,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"result":result})
        )
        .unwrap();
        output.flush().unwrap();
    }
}
// Negotiation itself permits 60 seconds. Observations must also leave room for
// old-child cleanup and process scheduling on a busy host; they are not latency
// assertions. Successful observations still return immediately.
const RECOVERY_OBSERVATION_LIMIT: Duration = Duration::from_secs(90);
async fn wait_for(mut predicate: impl FnMut() -> bool) {
    tokio::time::timeout(RECOVERY_OBSERVATION_LIMIT, async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("recovery observation exceeded outer bound");
}
async fn snapshot(hub: &McpTools, generation: usize) {
    let catalog = hub.catalog().await.unwrap();
    assert_eq!(
        catalog.len(),
        5,
        "two remote tools and three resource bridge tools"
    );
    let actual: BTreeMap<_, _> = catalog
        .iter()
        .filter(|tool| tool.name.starts_with("server__"))
        .map(|tool| (tool.name.as_str(), tool.description.as_str()))
        .collect();
    let description = format!("generation-{generation}");
    assert_eq!(
        actual,
        BTreeMap::from([
            ("server__read", description.as_str()),
            ("server__write", description.as_str())
        ])
    );
    assert_eq!(
        hub.instructions().unwrap(),
        format!(
            "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: [\"server\"].\n\n### MCP server: server\n\nguidance-{generation}"
        )
    );
}
fn scoped_snapshot(view: &ScopedMcpResourceView, generation: Option<usize>) {
    let body = generation
        .map(|generation| format!("### MCP server: server\n\nguidance-{generation}"))
        .unwrap_or_default();
    assert_eq!(
        view.instructions().unwrap(),
        format!(
            "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: [\"server\"].{}",
            if body.is_empty() {
                String::new()
            } else {
                format!("\n\n{body}")
            }
        ),
        "a configured server retains its resource registration when its body is withdrawn"
    );
}
async fn check(scenario: &Scenario) {
    let directory = tempfile::tempdir().unwrap();
    struct FailureJournal<'a>(&'a str, &'a Path);
    impl Drop for FailureJournal<'_> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                eprintln!("recovery scenario {} journal: {:?}", self.0, events(self.1));
            }
        }
    }
    let _journal = FailureJournal(&scenario.name, directory.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    drop(listener);
    let config = McpConfiguration::try_new(
        vec![Connection::Stdio {
            name: "server".into(),
            command: std::env::current_exe().unwrap().to_str().unwrap().into(),
            args: vec![
                "--wire-server".into(),
                scenario.name.clone(),
                directory.path().to_str().unwrap().into(),
                address.clone(),
            ],
            env: BTreeMap::new(),
            tools: BTreeMap::from([
                ("read".into(), ToolPolicy::ReadOnly { poll: false }),
                (
                    "write".into(),
                    ToolPolicy::Mutation {
                        approval: true,
                        verification: Verification::try_new(VerificationData {
                            tool: "server__read".into(),
                            arguments: json!({}),
                            expected: BTreeMap::from([("/generation".into(), json!(1))]),
                        })
                        .unwrap(),
                    },
                ),
            ]),
        }],
        BTreeMap::from([(
            "server".into(),
            ReconnectPolicy::try_new(scenario.enabled, 10, 30_000, 2).unwrap(),
        )]),
    )
    .unwrap()
    .try_with_protocols(BTreeMap::from([(
        "server".into(),
        if scenario.modern {
            McpProtocol::Auto
        } else {
            McpProtocol::Legacy
        },
    )]))
    .unwrap();
    let hub = Arc::new(McpTools::connect_configuration(config).await.unwrap());
    let registry = ScopedMcpResources::try_new(1).unwrap();
    let scope = McpResourceScope::try_new(vec![]).unwrap();
    let view = registry.view(scope.clone()).unwrap();
    let _registration = registry.register(scope, "server", hub.clone()).unwrap();
    snapshot(&hub, 1).await;
    scoped_snapshot(&view, Some(1));
    let failed = hub
        .execute(
            &ToolCall::try_call("uncertain", "server__write", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await;
    assert!(failed.is_err(), "accepted call without a reply must fail");
    if scenario.enabled {
        for generation in 2..=scenario.expected_initializations {
            wait_for(|| {
                events(directory.path()).iter().any(|event| {
                    event["event"] == "catalog-held" && event["generation"] == generation
                })
            })
            .await;
            snapshot(&hub, 1).await;
            scoped_snapshot(&view, Some(1));
            if scenario.outcome == "disposed" {
                break;
            }
            std::fs::write(directory.path().join(format!("release-{generation}")), b"").unwrap();
        }
    }
    match scenario.outcome.as_str() {
        "recovered" => {
            let generation = scenario.expected_initializations;
            wait_for(|| {
                hub.instructions()
                    .unwrap()
                    .contains(&format!("guidance-{generation}"))
            })
            .await;
            snapshot(&hub, generation).await;
            scoped_snapshot(&view, Some(generation));
            let result = hub
                .execute(
                    &ToolCall::try_call("fresh", "server__read", json!({})).unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(result.data(), json!({"generation":generation}));
        }
        "withdrawn" => {
            tokio::time::timeout(RECOVERY_OBSERVATION_LIMIT, async {
                while !hub.catalog().await.unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(hub.catalog().await.unwrap().is_empty());
            assert_eq!(hub.instructions().unwrap(), "");
            scoped_snapshot(&view, None);
        }
        "retained" => {
            tokio::time::sleep(Duration::from_millis(100)).await;
            snapshot(&hub, 1).await;
            scoped_snapshot(&view, Some(1));
            assert!(
                hub.execute(
                    &ToolCall::try_call("stale", "server__read", json!({})).unwrap(),
                    CancellationToken::new()
                )
                .await
                .is_err()
            );
        }
        "disposed" => {}
        outcome => panic!("unknown outcome: {outcome}"),
    }
    registry.close().unwrap();
    assert!(view.instructions().unwrap().is_empty());
    let hub = Arc::try_unwrap(hub).ok().unwrap();
    tokio::time::timeout(RECOVERY_OBSERVATION_LIMIT, hub.close())
        .await
        .unwrap();
    let before = events(directory.path());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        events(directory.path()),
        before,
        "closed supervisor must remain quiescent"
    );
    let _released = TcpListener::bind(&address).expect("child still alive after close");
    assert!(!before.iter().any(|event| event["event"] == "overlap"));
    let requests: Vec<_> = before
        .iter()
        .filter_map(|event| event.get("request"))
        .collect();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r["method"]
                == if scenario.modern {
                    "server/discover"
                } else {
                    "initialize"
                })
            .count(),
        scenario.expected_initializations
    );
    if scenario.modern {
        assert!(!requests.iter().any(|r| r["method"] == "initialize"));
    }
    assert_eq!(
        requests
            .iter()
            .filter(|r| r["method"] == "tools/list")
            .count(),
        scenario.expected_initializations
    );
    let calls: Vec<_> = requests
        .iter()
        .filter(|r| r["method"] == "tools/call")
        .map(|r| r["params"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        calls,
        if scenario.outcome == "recovered" {
            vec!["write", "read"]
        } else {
            vec!["write"]
        }
    );
    for generation in 1..=scenario.expected_initializations {
        let generation_requests: Vec<_> = before
            .iter()
            .filter(|event| {
                event["generation"] == generation && event["request"].get("id").is_some()
            })
            .map(|event| &event["request"])
            .collect();
        let methods: Vec<_> = generation_requests
            .iter()
            .map(|request| request["method"].as_str().unwrap())
            .collect();
        let handshake = if scenario.modern {
            "server/discover"
        } else {
            "initialize"
        };
        let has_call = generation == 1
            || (scenario.outcome == "recovered" && generation == scenario.expected_initializations);
        assert_eq!(
            methods,
            if has_call {
                vec![handshake, "tools/list", "tools/call"]
            } else {
                vec![handshake, "tools/list"]
            }
        );
    }
    // Auto stdio discovery runs in a different process/transport from the
    // session; both SDKs may restart request numbering on the new transport.
    let pids: BTreeSet<_> = before
        .iter()
        .filter(|event| event["request"].get("id").is_some())
        .map(|event| event["pid"].as_u64().unwrap())
        .collect();
    for pid in pids {
        let requests: Vec<_> = before
            .iter()
            .filter(|event| event["pid"] == pid && event["request"].get("id").is_some())
            .map(|event| &event["request"])
            .collect();
        assert_eq!(
            requests
                .iter()
                .map(|request| request["id"].to_string())
                .collect::<BTreeSet<_>>()
                .len(),
            requests.len()
        );
    }
    let call_trace: Vec<_> = before
        .iter()
        .filter(|event| event["request"]["method"] == "tools/call")
        .map(|event| {
            json!([
                event["generation"],
                event["request"]["params"]["name"],
                event["request"]["params"]["arguments"]
            ])
        })
        .collect();
    let mut expected_trace = vec![json!([1, "write", {}])];
    if scenario.outcome == "recovered" {
        expected_trace.push(json!([scenario.expected_initializations, "read", {}]));
    }
    assert_eq!(call_trace, expected_trace);
    println!("test shared_recovery::{} ... ok", scenario.name);
}
fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args
        .get(1)
        .is_some_and(|arg| arg == "--http-notifications-only")
    {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http::check_notifications());
        return;
    }
    if args.get(1).is_some_and(|arg| arg == "--http-terminal-only") {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http::check_terminal());
        return;
    }
    if args.get(1).is_some_and(|arg| arg == "--http-404-only") {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http::check_not_found());
        return;
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == "--http-content-types-only")
    {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http::check_content_types());
        return;
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == "--instructions-server")
    {
        instructions::serve(
            &args[2],
            args[3].parse().unwrap(),
            Path::new(&args[4]),
            &args[5],
        );
        return;
    }
    if args.get(1).is_some_and(|arg| arg == "--instructions-only") {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(instructions::check_all());
        return;
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == "--http-negotiation-only")
    {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http_negotiation::check_all());
        return;
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == "--http-sse-fields-only")
    {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http::check_sse_fields());
        return;
    }
    if args.get(1).is_some_and(|arg| arg == "--negotiation-server") {
        negotiation::serve(&args[2], Path::new(&args[3]), &args[4]);
        return;
    }
    if args
        .get(1)
        .is_some_and(|arg| arg == "--http-negotiation-server")
    {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http_negotiation::serve(&args[2..]));
        return;
    }
    let scenarios = scenarios();
    if args.get(1).is_some_and(|arg| arg == "--wire-server") {
        let scenario = scenarios
            .iter()
            .find(|scenario| scenario.name == args[2])
            .unwrap();
        serve(scenario, Path::new(&args[3]), &args[4]);
        return;
    }
    if args.get(1).is_some_and(|arg| arg == "--http-server") {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(http::serve(&args[2..]));
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let count = scenarios.len()
                + http::count()
                + negotiation::cases().len()
                + http_negotiation::count();
            let count = count + instructions::cases().len() * 2;
            println!("running {count} tests");
            for scenario in &scenarios {
                check(scenario).await;
            }
            http::check_all().await;
            negotiation::check_all().await;
            http_negotiation::check_all().await;
            instructions::check_all().await;
            println!(
                "test result: ok. {} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
                count
            );
        });
}
