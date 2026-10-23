//! One wire fixture is used by Kirin and the pinned upstream SDK executor.
//! `harness = false` also lets this binary serve newline-delimited JSON-RPC.
use kirin_core::{Error, ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpRequestTimeout, McpTools};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Write, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
struct Scenario {
    name: String,
    tool: String,
    method: String,
    mode: String,
    timeout_ms: u64,
    expected_requests: usize,
    expected_cancellations: usize,
}

fn journal(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

// This fixture deliberately leaves the first requested operation pending. It
// records raw cancellation IDs; no SDK or adapter implements the server side.
fn serve(method: &str, path: &Path) {
    let mut held = false;
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{message}").unwrap();
        let Some(id) = message.get("id") else {
            continue;
        };
        let requested = message["method"].as_str().unwrap();
        if requested == method && !held {
            held = true;
            continue;
        }
        let response = match requested {
            "server/discover" => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"legacy fixture"}})
            }
            "initialize" => json!({"jsonrpc":"2.0","id":id,"result":{
                "protocolVersion":message["params"]["protocolVersion"],
                "serverInfo":{"name":"deadline-fixture","version":"1"},
                "capabilities":{"tools":{},"resources":{}}
            }}),
            "tools/list" => json!({"jsonrpc":"2.0","id":id,"result":{"tools":[{
                "name":"wait","description":"wait","inputSchema":{"type":"object"}
            }]}}),
            "tools/call" => {
                json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"done"}]}})
            }
            "resources/list" => json!({"jsonrpc":"2.0","id":id,"result":{"resources":[]}}),
            "resources/templates/list" => {
                json!({"jsonrpc":"2.0","id":id,"result":{"resourceTemplates":[]}})
            }
            "resources/read" => json!({"jsonrpc":"2.0","id":id,"result":{"contents":[{
                "uri":message["params"]["uri"],"text":"done"
            }]}}),
            _ => panic!("unexpected request: {message}"),
        };
        writeln!(output, "{response}").unwrap();
        output.flush().unwrap();
    }
}

async fn wait_for(path: &Path, predicate: impl Fn(&[Value]) -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !predicate(&journal(path)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("wire observation must arrive");
}

async fn check(scenario: &Scenario) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wire.jsonl");
    let configuration = McpConfiguration::try_with_timeouts(
        vec![Connection::Stdio {
            name: "alpha".into(),
            command: std::env::current_exe().unwrap().to_str().unwrap().into(),
            args: vec![
                "--wire-server".into(),
                scenario.method.clone(),
                path.to_str().unwrap().into(),
            ],
            env: BTreeMap::new(),
            tools: BTreeMap::from([("wait".into(), ToolPolicy::ReadOnly { poll: false })]),
        }],
        BTreeMap::new(),
        BTreeMap::new(),
        BTreeMap::from([(
            "alpha".into(),
            McpRequestTimeout::try_new(scenario.timeout_ms).unwrap(),
        )]),
    )
    .unwrap();
    let hub = McpTools::connect_configuration(configuration)
        .await
        .unwrap();
    let arguments = if scenario.tool == "wait" {
        json!({})
    } else if scenario.tool == "read_mcp_resource" {
        json!({"server":"alpha","uri":"note://value"})
    } else {
        json!({"server":"alpha"})
    };
    let name = if scenario.tool == "wait" {
        "alpha__wait"
    } else {
        &scenario.tool
    };
    let call = ToolCall::try_call("call", name, arguments).unwrap();
    let cancel = CancellationToken::new();
    let stop = async {
        if scenario.mode == "cancel" {
            wait_for(&path, |events| {
                events.iter().any(|e| e["method"] == scenario.method)
            })
            .await;
            cancel.cancel();
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(hub.execute(&call, cancel.clone()), stop)
    })
    .await
    .unwrap();
    assert!(match scenario.mode.as_str() {
        "cancel" => matches!(result, Err(Error::Cancelled)),
        "timeout" => matches!(result, Err(Error::Transient)),
        _ => panic!("unknown scenario mode"),
    });
    wait_for(&path, |events| {
        events
            .iter()
            .any(|e| e["method"] == "notifications/cancelled")
    })
    .await;
    assert!(hub.execute(&call, CancellationToken::new()).await.is_ok());
    hub.close().await;
    let events = journal(&path);
    let calls: Vec<_> = events
        .iter()
        .filter(|e| e["method"] == scenario.method)
        .collect();
    let cancellations: Vec<_> = events
        .iter()
        .filter(|e| e["method"] == "notifications/cancelled")
        .collect();
    assert_eq!(calls.len(), scenario.expected_requests, "{}", scenario.name);
    assert_eq!(cancellations.len(), scenario.expected_cancellations);
    assert_eq!(cancellations[0]["params"]["requestId"], calls[0]["id"]);
    assert_ne!(calls[0]["id"], calls[1]["id"]);
    assert_eq!(
        events
            .iter()
            .filter(|e| e["method"] == "initialize")
            .count(),
        1,
        "timeout/cancel must not reconnect"
    );
    println!("test shared_request_deadlines::{} ... ok", scenario.name);
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "--wire-server") {
        serve(&args[2], Path::new(&args[3]));
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let scenarios: Vec<Scenario> =
                serde_json::from_str(include_str!("fixtures/request_deadlines.json")).unwrap();
            println!("running {} tests", scenarios.len());
            for scenario in &scenarios {
                check(scenario).await;
            }
            println!(
                "test result: ok. {} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
                scenarios.len()
            );
        });
}
