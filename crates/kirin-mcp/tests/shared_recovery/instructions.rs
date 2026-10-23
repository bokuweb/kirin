//! Literal instruction admission shared with the pinned supervisor and SDK.
use super::{events, record};
use kirin_core::{Error, ToolPolicy, Toolbox};
use kirin_mcp::{
    Connection, McpConfiguration, McpProtocol, McpResourceProvider, McpResourceScope, McpTools,
    ReconnectPolicy, ScopedMcpResources,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, io::Write, net::TcpListener, path::Path, sync::Arc};

#[derive(Deserialize)]
pub struct Segment {
    text: String,
    repeat: usize,
}
#[derive(Deserialize)]
pub struct Case {
    name: String,
    raw: Option<Vec<Segment>>,
    expected: Option<Vec<Segment>>,
}
fn expand(segments: &[Segment]) -> String {
    segments.iter().map(|s| s.text.repeat(s.repeat)).collect()
}
pub fn cases() -> Vec<Case> {
    serde_json::from_str(include_str!("../fixtures/instructions.json")).unwrap()
}
pub fn serve(name: &str, modern: bool, directory: &Path, address: &str) {
    let case = cases().into_iter().find(|case| case.name == name).unwrap();
    let _lease = TcpListener::bind(address).unwrap();
    let mut output = std::io::stdout().lock();
    for line in std::io::stdin().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        record(directory, json!({"request":request}));
        let Some(id) = request.get("id") else {
            continue;
        };
        let method = request["method"].as_str().unwrap();
        let mut result = match method {
            "server/discover" if modern => json!({
                "resultType":"complete", "supportedVersions":["2026-07-28"],
                "capabilities":{"tools":{}},"ttlMs":0,"cacheScope":"private"
            }),
            "server/discover" => {
                writeln!(
                    output,
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"legacy"}})
                )
                .unwrap();
                output.flush().unwrap();
                continue;
            }
            "initialize" if !modern => json!({
                "protocolVersion":request["params"]["protocolVersion"],
                "serverInfo":{"name":"instructions-fixture","version":"1"},
                "capabilities":{"tools":{}}
            }),
            "tools/list" => {
                json!({"tools":[{"name":"read","description":"fixture","inputSchema":{"type":"object"}}]})
            }
            _ => panic!("unexpected request: {method}"),
        };
        if matches!(method, "initialize" | "server/discover")
            && let Some(raw) = &case.raw
        {
            result["instructions"] = json!(expand(raw));
        }
        if modern && method == "tools/list" {
            result["resultType"] = json!("complete");
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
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
    for case in cases() {
        for modern in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let socket = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = socket.local_addr().unwrap().to_string();
            drop(socket);
            let config = McpConfiguration::try_new(
                vec![Connection::Stdio {
                    name: "server".into(),
                    command: std::env::current_exe().unwrap().to_str().unwrap().into(),
                    args: vec![
                        "--instructions-server".into(),
                        case.name.clone(),
                        modern.to_string(),
                        directory.path().to_str().unwrap().into(),
                        address.clone(),
                    ],
                    env: BTreeMap::new(),
                    tools: BTreeMap::from([("read".into(), ToolPolicy::ReadOnly { poll: false })]),
                }],
                BTreeMap::from([(
                    "server".into(),
                    ReconnectPolicy::try_new(false, 10, 30000, 2).unwrap(),
                )]),
            )
            .unwrap()
            .try_with_protocols(BTreeMap::from([(
                "server".into(),
                if modern {
                    McpProtocol::Auto
                } else {
                    McpProtocol::Legacy
                },
            )]))
            .unwrap();
            let result = McpTools::connect_configuration(config).await;
            assert_eq!(
                result.is_ok(),
                case.expected.is_some(),
                "{} modern={modern}",
                case.name
            );
            if case.expected.is_none() {
                assert!(
                    matches!(&result, Err(Error::Invalid(message)) if message == "MCP server instructions too large")
                );
            }
            if let Ok(hub) = result {
                let expected = expand(case.expected.as_ref().unwrap());
                assert_eq!(
                    hub.server_instructions("server").unwrap().as_str(),
                    expected,
                    "{} modern={modern}",
                    case.name
                );
                let hub = Arc::new(hub);
                let registry = ScopedMcpResources::try_new(1).unwrap();
                let scope = McpResourceScope::try_new(vec![]).unwrap();
                let view = registry.view(scope.clone()).unwrap();
                let _registration = registry.register(scope, "server", hub.clone()).unwrap();
                let heading = "## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: [\"server\"].";
                let rendered = if expected.is_empty() {
                    heading.to_owned()
                } else {
                    format!("{heading}\n\n{expected}")
                };
                assert_eq!(view.instructions().unwrap(), rendered);
                registry.close().unwrap();
                assert!(view.instructions().unwrap().is_empty());
                Arc::try_unwrap(hub).ok().unwrap().close().await;
            }
            let before = events(directory.path());
            assert_eq!(
                before
                    .iter()
                    .filter(|event| event["request"]["method"] == "tools/list")
                    .count(),
                usize::from(case.expected.is_some())
            );
            let _released = TcpListener::bind(address)
                .expect("admission failure and close must reap the fixture");
            println!(
                "test shared_instructions::{} modern={modern} ... ok",
                case.name
            );
        }
    }
}
