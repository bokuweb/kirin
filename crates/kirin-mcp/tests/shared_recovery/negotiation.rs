//! Disposable stdio negotiation against a raw server shared with SDK 2.2.0.
use super::{events, record};
use kirin_core::{ToolCall, ToolPolicy, Toolbox};
use kirin_mcp::{Connection, McpConfiguration, McpProtocol, McpTools, ReconnectPolicy};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    net::TcpListener,
    path::Path,
};
use tokio_util::sync::CancellationToken;

pub fn cases() -> Vec<String> {
    serde_json::from_str(include_str!("../fixtures/stdio_negotiation.json")).unwrap()
}

pub fn serve(mode: &str, directory: &Path, address: &str) {
    let _lease = TcpListener::bind(address).unwrap_or_else(|error| {
        record(directory, json!({"event":"overlap"}));
        panic!("overlapping negotiation children: {error}");
    });
    let pid = std::process::id();
    record(directory, json!({"event":"spawn","pid":pid}));
    let mut output = std::io::stdout().lock();
    let mut discoveries = 0;
    for line in std::io::stdin().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        record(directory, json!({"pid":pid,"request":message}));
        let Some(id) = message.get("id") else {
            continue;
        };
        let method = message["method"].as_str().unwrap();
        if matches!(mode, "modern" | "corrective") || method == "server/discover" {
            let meta = &message["params"]["_meta"];
            assert_eq!(
                meta["io.modelcontextprotocol/protocolVersion"],
                "2026-07-28"
            );
            assert!(meta["io.modelcontextprotocol/clientInfo"].is_object());
            assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
        }
        let mut result = match method {
            "server/discover" => {
                discoveries += 1;
                if mode == "legacy_close" {
                    return;
                }
                let error = match mode {
                    "legacy_error" => Some(json!({"code":-32601,"message":"legacy"})),
                    "unsupported_legacy" => Some(
                        json!({"code":-32022,"message":"unsupported","data":{"supported":["2025-11-25"]}}),
                    ),
                    "reject_modern" => Some(
                        json!({"code":-32022,"message":"unsupported","data":{"supported":["2099-01-01"]}}),
                    ),
                    "corrective" if discoveries == 1 => Some(
                        json!({"code":-32022,"message":"retry","data":{"supported":["2026-07-28"]}}),
                    ),
                    "repeated_corrective" => Some(
                        json!({"code":-32022,"message":"retry","data":{"supported":["2026-07-28"]}}),
                    ),
                    _ => None,
                };
                if let Some(error) = error {
                    writeln!(output, "{}", json!({"jsonrpc":"2.0","id":id,"error":error})).unwrap();
                    output.flush().unwrap();
                    continue;
                }
                if mode == "malformed" {
                    json!({"supportedVersions":"invalid"})
                } else {
                    json!({"resultType":"complete","supportedVersions":[if mode == "no_overlap" {"2025-11-25"} else {"2026-07-28"}],"capabilities":{"tools":{}},"instructions":"negotiated guidance","ttlMs":0,"cacheScope":"private"})
                }
            }
            "initialize" => {
                assert!(!matches!(mode, "modern" | "corrective"));
                json!({"protocolVersion":message["params"]["protocolVersion"],"serverInfo":{"name":"negotiation-fixture","version":"1"},"capabilities":{"tools":{}},"instructions":"negotiated guidance"})
            }
            "tools/list" => {
                json!({"tools":[{"name":"read","description":"negotiated tool","inputSchema":{"type":"object"}}]})
            }
            "tools/call" => {
                assert_eq!(message["params"]["name"], "read");
                assert_eq!(message["params"]["arguments"], json!({}));
                json!({"content":[],"structuredContent":{"negotiated":true}})
            }
            method => panic!("unexpected request: {method}"),
        };
        if matches!(mode, "modern" | "corrective") && method != "server/discover" {
            result["resultType"] = json!("complete");
            if method == "tools/list" {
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

pub async fn check_all() {
    for mode in cases() {
        let mode = mode.as_str();
        let directory = tempfile::tempdir().unwrap();
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = socket.local_addr().unwrap().to_string();
        drop(socket);
        let connection = Connection::Stdio {
            name: "server".into(),
            command: std::env::current_exe().unwrap().to_str().unwrap().into(),
            args: vec![
                "--negotiation-server".into(),
                mode.into(),
                directory.path().to_str().unwrap().into(),
                address.clone(),
            ],
            env: BTreeMap::new(),
            tools: BTreeMap::from([("read".into(), ToolPolicy::ReadOnly { poll: false })]),
        };
        let config = McpConfiguration::try_new(
            vec![connection],
            BTreeMap::from([(
                "server".into(),
                ReconnectPolicy::try_new(false, 10, 30000, 2).unwrap(),
            )]),
        )
        .unwrap()
        .try_with_protocols(BTreeMap::from([("server".into(), McpProtocol::Auto)]))
        .unwrap();
        let result = McpTools::connect_configuration(config).await;
        if matches!(mode, "reject_modern" | "repeated_corrective") {
            assert!(result.is_err());
        } else {
            let hub = result.unwrap_or_else(|e| panic!("mode {mode}: {e}"));
            assert!(hub.instructions().unwrap().contains("negotiated guidance"));
            assert_eq!(hub.catalog().await.unwrap().len(), 4);
            let value = hub
                .execute(
                    &ToolCall::try_call("read", "server__read", json!({})).unwrap(),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(value.data(), json!({"negotiated":true}));
            hub.close().await;
        }
        let before = events(directory.path());
        assert!(!before.iter().any(|e| e["event"] == "overlap"));
        let pids: Vec<_> = before
            .iter()
            .filter(|e| e["event"] == "spawn")
            .map(|e| e["pid"].clone())
            .collect();
        assert_eq!(
            pids.len(),
            if matches!(mode, "reject_modern" | "repeated_corrective") {
                1
            } else {
                2
            },
            "{mode}: disposable probe must precede the session"
        );
        for (index, pid) in pids.iter().enumerate() {
            let requests: Vec<_> = before
                .iter()
                .filter(|e| e["pid"] == *pid && e["request"].get("id").is_some())
                .map(|e| &e["request"])
                .collect();
            let expected = if index == 0 {
                if matches!(mode, "corrective" | "repeated_corrective") {
                    vec!["server/discover", "server/discover"]
                } else {
                    vec!["server/discover"]
                }
            } else if matches!(mode, "modern" | "corrective") {
                vec!["tools/list", "tools/call"]
            } else {
                vec!["initialize", "tools/list", "tools/call"]
            };
            assert_eq!(
                requests
                    .iter()
                    .map(|r| r["method"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                expected,
                "{mode}"
            );
            assert_eq!(
                requests
                    .iter()
                    .map(|r| r["id"].to_string())
                    .collect::<BTreeSet<_>>()
                    .len(),
                requests.len()
            );
        }
        let _released =
            TcpListener::bind(&address).expect("all children reaped before close completes");
        println!("test shared_stdio_negotiation::{mode} ... ok");
    }
}
