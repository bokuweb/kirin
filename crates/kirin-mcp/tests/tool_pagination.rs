use kirin_core::{Error, ToolCall, ToolPolicy, ToolSpec, Toolbox};
use kirin_mcp::McpTools;
use proptest::prelude::*;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
struct Page {
    names: Vec<u16>,
    next: Option<usize>,
    broken: bool,
}
#[derive(Clone, Debug)]
struct Advertisement {
    pages: Vec<Page>,
    version: u8,
}
fn cursor(node: usize) -> String {
    match node {
        0 => String::new(),
        1 => "雪 /? # opaque".into(),
        255 => "雪".repeat(2731), // 8,193 UTF-8 bytes, not characters.
        _ => format!("opaque {node}"),
    }
}
fn tool(id: u16, version: u8) -> Tool {
    Tool::new(
        format!("t{id}"),
        format!("version {version}"),
        Arc::new(json!({"type":"object"}).as_object().unwrap().clone()),
    )
}
impl Advertisement {
    fn initial() -> Self {
        Self {
            pages: vec![Page {
                names: vec![0, 1, 2],
                next: None,
                broken: false,
            }],
            version: 0,
        }
    }
}
#[derive(Clone)]
struct Server {
    advertised: Arc<Mutex<Advertisement>>,
    trace: Arc<Mutex<Vec<Option<String>>>>,
    executions: Arc<Mutex<Vec<String>>>,
    gate: Arc<Gate>,
}
#[derive(Default)]
struct Gate {
    node: Mutex<Option<usize>>,
    entered: tokio::sync::Notify,
    cancelled: tokio::sync::Notify,
}
impl Server {
    fn new() -> Self {
        Self {
            advertised: Arc::new(Mutex::new(Advertisement::initial())),
            trace: Arc::default(),
            executions: Arc::default(),
            gate: Arc::default(),
        }
    }
}
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.instructions = Some("stable server guidance".into());
        info
    }
    async fn list_tools(
        &self,
        params: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let requested = params.and_then(|params| params.cursor);
        self.trace.lock().unwrap().push(requested.clone());
        let (node, result) = {
            let ad = self.advertised.lock().unwrap();
            let node = match requested {
                None => Some(0),
                Some(value) => (0..ad.pages.len()).find(|node| cursor(*node) == value),
            };
            let page = node
                .and_then(|node| ad.pages.get(node))
                .filter(|page| !page.broken)
                .ok_or_else(|| ErrorData::internal_error("page unavailable", None))?;
            (
                node,
                ListToolsResult {
                    tools: page.names.iter().map(|id| tool(*id, ad.version)).collect(),
                    next_cursor: page.next.map(cursor),
                    ..Default::default()
                },
            )
        };
        let hold = {
            let mut held = self.gate.node.lock().unwrap();
            if node.is_some() && *held == node {
                held.take();
                true
            } else {
                false
            }
        };
        if hold {
            self.gate.entered.notify_one();
            context.ct.cancelled().await;
            self.gate.cancelled.notify_one();
            return Err(ErrorData::internal_error("cancelled", None));
        }
        Ok(result)
    }
    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.executions
            .lock()
            .unwrap()
            .push(params.name.into_owned());
        Ok(CallToolResult::success(vec![ContentBlock::text("ok")]).into())
    }
}
async fn connect(server: impl ServerHandler) -> (McpTools, tokio::task::JoinHandle<()>) {
    let (a, b) = tokio::io::duplex(65536);
    let task = tokio::spawn(async move {
        server.serve(a).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(b).await.unwrap();
    let mut hub = McpTools::default();
    hub.attach(
        "test",
        client,
        (0..3)
            .map(|id| (format!("t{id}"), ToolPolicy::ReadOnly { poll: false }))
            .collect(),
    )
    .await
    .unwrap();
    (hub, task)
}

// The oracle walks abstract node identities, never parses wire cursors, and
// models only publication/execution state. Small generated pages cannot hit the
// byte/item bounds; separate examples exercise those exact boundaries.
fn discover(ad: &Advertisement) -> (Vec<Option<String>>, Option<BTreeMap<u16, u8>>) {
    let mut visits = Vec::new();
    let mut names = BTreeSet::new();
    let mut request = None;
    loop {
        if visits.len() == 64
            || request == Some(255)
            || request.is_some() && visits.contains(&request)
        {
            return (
                visits.into_iter().map(|node| node.map(cursor)).collect(),
                None,
            );
        }
        visits.push(request);
        let Some(page) = ad
            .pages
            .get(request.unwrap_or(0))
            .filter(|page| !page.broken)
        else {
            return (
                visits.into_iter().map(|node| node.map(cursor)).collect(),
                None,
            );
        };
        for name in &page.names {
            if !names.insert(*name) {
                return (
                    visits.into_iter().map(|node| node.map(cursor)).collect(),
                    None,
                );
            }
        }
        match page.next {
            Some(node) => request = Some(node),
            None => {
                return (
                    visits.into_iter().map(|node| node.map(cursor)).collect(),
                    Some(
                        names
                            .into_iter()
                            .filter(|id| *id < 3)
                            .map(|id| (id, ad.version))
                            .collect(),
                    ),
                );
            }
        }
    }
}
#[derive(Clone, Debug)]
enum Command {
    Advertise(Advertisement),
    Refresh,
    Remember(u16),
    Invoke(u16),
}
fn advertisements() -> impl Strategy<Value = Advertisement> {
    let page = (
        prop::collection::vec(0u16..8, 0..5),
        prop_oneof![Just(None), (0usize..8).prop_map(Some), Just(Some(255))],
        any::<bool>(),
    )
        .prop_map(|(names, next, broken)| Page {
            names,
            next,
            broken,
        });
    let arbitrary = (prop::collection::vec(page, 0..7), 0u8..8)
        .prop_map(|(pages, version)| Advertisement { pages, version });
    // Successful multi-page changes remain common, including empty pages,
    // withdrawals and recovery after any preceding malformed graph.
    let valid =
        (prop::collection::btree_set(0u16..8, 0..8), 0u8..8).prop_map(|(names, version)| {
            let mut pages = vec![Page {
                names: vec![],
                next: Some(1),
                broken: false,
            }];
            pages.extend(names.into_iter().map(|name| Page {
                names: vec![name],
                next: None,
                broken: false,
            }));
            for node in 0..pages.len().saturating_sub(1) {
                pages[node].next = Some(node + 1);
            }
            if pages.len() == 1 {
                pages[0].next = None;
            }
            Advertisement { pages, version }
        });
    prop_oneof![valid, arbitrary]
}
fn commands() -> impl Strategy<Value = Command> {
    prop_oneof![
        4 => advertisements().prop_map(Command::Advertise),
        5 => Just(Command::Refresh),
        2 => (0u16..3).prop_map(Command::Remember),
        4 => (0u16..3).prop_map(Command::Invoke),
    ]
}
proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(96)))]
    #[test]
    fn graph_histories_preserve_atomic_publication_and_exact_routes(history in prop::collection::vec(commands(), 1..48)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let fixture = Server::new();
            let (hub, task) = connect(fixture.clone()).await;
            let guidance = hub.instructions().unwrap();
            let mut desired = Advertisement::initial();
            let mut committed = BTreeMap::from([(0, 0), (1, 0), (2, 0)]);
            let mut remembered: BTreeMap<u16, (u8, ToolSpec)> = hub.catalog().await.unwrap().into_iter()
                .filter_map(|spec| (0..3).find(|id| spec.name == format!("test__t{id}")).map(|id| (id, (0, spec)))).collect();
            let mut trace = vec![None];
            let mut executions = Vec::new();
            for (step, command) in history.iter().enumerate() {
                let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
                match command {
                    Command::Advertise(ad) => { desired = ad.clone(); *fixture.advertised.lock().unwrap() = ad.clone(); }
                    Command::Refresh => {
                        let (requests, publication) = discover(&desired);
                        trace.extend(requests);
                        let result = hub.refresh("test").await;
                        if let Some(next) = publication { result.unwrap(); committed = next; }
                        else {
                            assert!(matches!(result, Err(Error::Adapter(_))), "{step}: {command:?}: {result:?}");
                            assert_eq!(serde_json::to_value(hub.catalog().await.unwrap()).unwrap(), before, "rejected refresh at {step}");
                        }
                    }
                    Command::Remember(id) => {
                        if let Some(version) = committed.get(id) {
                            let spec = hub.catalog().await.unwrap().into_iter().find(|spec| spec.name == format!("test__t{id}")).unwrap();
                            remembered.insert(*id, (*version, spec));
                        }
                    }
                    Command::Invoke(id) => {
                        let (version, spec) = &remembered[id];
                        let call = ToolCall::try_call(&format!("step{step}"), &format!("test__t{id}"), json!({})).unwrap();
                        let result = hub.execute_checked(spec, &call, CancellationToken::new()).await;
                        if committed.get(id) == Some(version) {
                            assert!(!result.unwrap().is_error);
                            executions.push(format!("t{id}"));
                        } else { assert!(matches!(result, Err(Error::ToolDefinitionChanged)), "{step}: {command:?}: {result:?}"); }
                    }
                }
                let catalog = hub.catalog().await.unwrap();
                assert_eq!(catalog.len(), 3 + committed.len(), "{step}: {command:?}");
                for id in 0..3 {
                    assert_eq!(catalog.iter().find(|spec| spec.name == format!("test__t{id}")).map(|spec| spec.description.clone()),
                        committed.get(&id).map(|version| format!("version {version}")), "{step}: {command:?}");
                    if let Some(spec) = catalog.iter().find(|spec| spec.name == format!("test__t{id}")) {
                        assert_eq!(spec.input_schema, json!({"type":"object", "required":[]}));
                        assert!(spec.output_schema.is_none());
                        assert!(!spec.local);
                        assert!(matches!(spec.policy, ToolPolicy::ReadOnly { poll: false }));
                    }
                }
                if !matches!(command, Command::Refresh) {
                    assert_eq!(serde_json::to_value(&catalog).unwrap(), before, "{step}: {command:?}");
                }
                assert_eq!(*fixture.trace.lock().unwrap(), trace, "{step}: {command:?}");
                assert_eq!(*fixture.executions.lock().unwrap(), executions, "{step}: {command:?}");
                assert_eq!(hub.instructions().unwrap(), guidance, "{step}: {command:?}");
            }
            hub.close().await;
            task.await.unwrap();
        });
    }
}

#[tokio::test]
async fn exact_page_and_item_boundaries_publish_only_complete_generations() {
    for count in [63, 64, 65] {
        let fixture = Server::new();
        let (hub, task) = connect(fixture.clone()).await;
        let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
        *fixture.advertised.lock().unwrap() = Advertisement {
            pages: (0..count)
                .map(|node| Page {
                    names: if node == 0 { vec![0, 1, 2] } else { vec![] },
                    next: (node + 1 < count).then_some(node + 1),
                    broken: false,
                })
                .collect(),
            version: 1,
        };
        let result = hub.refresh("test").await;
        assert_eq!(fixture.trace.lock().unwrap().len(), 1 + count.min(64));
        if count <= 64 {
            result.unwrap();
            assert!(
                hub.catalog()
                    .await
                    .unwrap()
                    .iter()
                    .any(|spec| spec.description == "version 1")
            );
        } else {
            assert!(matches!(result, Err(Error::Adapter(_))), "{result:?}");
            assert_eq!(
                serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
                before
            );
        }
        hub.close().await;
        task.await.unwrap();
    }
    for count in [2048u16, 2049] {
        let fixture = Server::new();
        let (hub, task) = connect(fixture.clone()).await;
        let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
        *fixture.advertised.lock().unwrap() = Advertisement {
            pages: vec![
                Page {
                    names: (0..1024).collect(),
                    next: Some(1),
                    broken: false,
                },
                Page {
                    names: (1024..count).collect(),
                    next: None,
                    broken: false,
                },
            ],
            version: 1,
        };
        let result = hub.refresh("test").await;
        assert_eq!(fixture.trace.lock().unwrap().len(), 3);
        if count == 2048 {
            result.unwrap();
            assert_eq!(hub.catalog().await.unwrap().len(), 6);
        } else {
            assert!(matches!(result, Err(Error::Adapter(_))), "{result:?}");
            assert_eq!(
                serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
                before
            );
        }
        hub.close().await;
        task.await.unwrap();
    }
}

#[tokio::test]
async fn empty_cursor_is_forwarded_once_and_hidden_duplicates_reject_the_whole_refresh() {
    let fixture = Server::new();
    let (hub, task) = connect(fixture.clone()).await;
    *fixture.advertised.lock().unwrap() = Advertisement {
        pages: vec![Page {
            names: vec![],
            next: Some(0),
            broken: false,
        }],
        version: 1,
    };
    assert!(matches!(hub.refresh("test").await, Err(Error::Adapter(_))));
    assert_eq!(
        *fixture.trace.lock().unwrap(),
        vec![None, None, Some(String::new())]
    );
    let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
    *fixture.advertised.lock().unwrap() = Advertisement {
        pages: vec![
            Page {
                names: vec![0, 3],
                next: Some(1),
                broken: false,
            },
            Page {
                names: vec![3],
                next: None,
                broken: false,
            },
        ],
        version: 1,
    };
    assert!(matches!(hub.refresh("test").await, Err(Error::Adapter(_))));
    assert_eq!(
        serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
        before
    );
    hub.close().await;
    task.await.unwrap();
}

#[tokio::test]
async fn dropped_second_page_cancels_the_wire_request_and_preserves_executable_routes() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let fixture = Server::new();
        let (hub, task) = connect(fixture.clone()).await;
        let hub = Arc::new(hub);
        let before = hub.catalog().await.unwrap();
        let old = before.iter().find(|spec| spec.name == "test__t0").unwrap();
        let guidance = hub.instructions().unwrap();
        *fixture.advertised.lock().unwrap() = Advertisement {
            pages: vec![
                Page {
                    names: vec![0],
                    next: Some(1),
                    broken: false,
                },
                Page {
                    names: vec![1, 2],
                    next: None,
                    broken: false,
                },
            ],
            version: 1,
        };
        *fixture.gate.node.lock().unwrap() = Some(1);
        let refreshing = tokio::spawn({
            let hub = hub.clone();
            async move { hub.refresh("test").await }
        });
        fixture.gate.entered.notified().await;
        assert_eq!(
            serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
            serde_json::to_value(&before).unwrap()
        );
        let call = ToolCall::try_call("during", "test__t0", json!({})).unwrap();
        assert!(
            !hub.execute_checked(old, &call, CancellationToken::new())
                .await
                .unwrap()
                .is_error
        );
        refreshing.abort();
        assert!(refreshing.await.unwrap_err().is_cancelled());
        fixture.gate.cancelled.notified().await;
        assert_eq!(
            serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
            serde_json::to_value(&before).unwrap()
        );
        assert_eq!(hub.instructions().unwrap(), guidance);
        // A fresh traversal can acquire the queue and publish after the drop.
        hub.refresh("test").await.unwrap();
        assert!(matches!(
            hub.execute_checked(old, &call, CancellationToken::new())
                .await,
            Err(Error::ToolDefinitionChanged)
        ));
        assert_eq!(*fixture.executions.lock().unwrap(), vec!["t0"]);
        assert_eq!(
            *fixture.trace.lock().unwrap(),
            vec![None, None, Some(cursor(1)), None, Some(cursor(1))]
        );
        Arc::try_unwrap(hub).ok().unwrap().close().await;
        task.await.unwrap();
    })
    .await
    .unwrap();
}

#[derive(Clone)]
struct BoundaryServer {
    pages: Arc<Mutex<Vec<ListToolsResult>>>,
    trace: Arc<Mutex<Vec<Option<String>>>>,
}
impl ServerHandler for BoundaryServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
    async fn list_tools(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let cursor = params.and_then(|params| params.cursor);
        self.trace.lock().unwrap().push(cursor.clone());
        let pages = self.pages.lock().unwrap();
        let index = match cursor {
            None => Some(0),
            Some(cursor) => pages
                .iter()
                .position(|page| page.next_cursor.as_ref() == Some(&cursor))
                .map(|index| index + 1),
        };
        index
            .and_then(|index| pages.get(index))
            .cloned()
            .ok_or_else(|| ErrorData::internal_error("missing page", None))
    }
}

#[tokio::test]
async fn utf8_cursor_and_aggregate_byte_limits_are_inclusive_and_atomic() {
    let baseline = ListToolsResult {
        tools: (0..3).map(|id| tool(id, 0)).collect(),
        ..Default::default()
    };
    let fixture = BoundaryServer {
        pages: Arc::new(Mutex::new(vec![baseline])),
        trace: Arc::default(),
    };
    let (hub, task) = connect(fixture.clone()).await;
    for bytes in [8192, 8193] {
        let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
        let cursor = format!("{}{}", "雪".repeat(bytes / 3), "x".repeat(bytes % 3));
        assert_eq!(cursor.len(), bytes);
        *fixture.pages.lock().unwrap() = vec![
            ListToolsResult {
                tools: vec![tool(0, 1)],
                next_cursor: Some(cursor.clone()),
                ..Default::default()
            },
            ListToolsResult {
                tools: vec![tool(1, 1), tool(2, 1)],
                ..Default::default()
            },
        ];
        fixture.trace.lock().unwrap().clear();
        let result = hub.refresh("test").await;
        if bytes == 8192 {
            result.unwrap();
            assert_eq!(*fixture.trace.lock().unwrap(), vec![None, Some(cursor)]);
        } else {
            assert!(matches!(result, Err(Error::Adapter(_))), "{result:?}");
            assert_eq!(*fixture.trace.lock().unwrap(), vec![None]);
            assert_eq!(
                serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
                before
            );
        }
    }
    for bytes in [1_999_999, 2_000_000, 2_000_001] {
        let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
        let first = ListToolsResult {
            // This connection negotiates the 2025 protocol. The SDK strips the
            // newer resultType field, so budget the actual negotiated shape.
            result_type: None,
            tools: (0..3).map(|id| tool(id, 2)).collect(),
            next_cursor: Some("next".into()),
            ..Default::default()
        };
        let mut last = ListToolsResult {
            result_type: None,
            tools: vec![tool(3, 2)],
            ..Default::default()
        };
        last.tools[0].description = Some("".into());
        // Serialized MCP results are the adapter's documented aggregate budget;
        // JSON-RPC envelopes are not counted. All padding is on a hidden tool.
        let overhead =
            serde_json::to_vec(&first).unwrap().len() + serde_json::to_vec(&last).unwrap().len();
        last.tools[0].description = Some("x".repeat(bytes - overhead).into());
        assert_eq!(
            serde_json::to_vec(&first).unwrap().len() + serde_json::to_vec(&last).unwrap().len(),
            bytes
        );
        *fixture.pages.lock().unwrap() = vec![first, last];
        fixture.trace.lock().unwrap().clear();
        let result = hub.refresh("test").await;
        assert_eq!(
            *fixture.trace.lock().unwrap(),
            vec![None, Some("next".into())]
        );
        if bytes <= 2_000_000 {
            result.unwrap();
        } else {
            assert!(matches!(result, Err(Error::Adapter(_))), "{result:?}");
            assert_eq!(
                serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
                before
            );
        }
    }
    hub.close().await;
    task.await.unwrap();
}

#[derive(serde::Deserialize)]
struct ReferenceScenario {
    name: String,
    steps: Vec<ReferenceStep>,
}
#[derive(serde::Deserialize)]
struct ReferenceStep {
    #[serde(default)]
    tools: Vec<(u16, u8)>,
    #[serde(default)]
    error: bool,
    accepted: bool,
    expected: Vec<(u16, u8)>,
}
#[derive(Clone)]
struct ReferenceServer(Arc<Mutex<Option<Vec<Tool>>>>);
impl ServerHandler for ReferenceServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self
            .0
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| ErrorData::internal_error("fixture discovery unavailable", None))?;
        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn shared_deepseek_generation_scenarios_preserve_the_same_publication_values() {
    let scenarios: Vec<ReferenceScenario> =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_generations.json")).unwrap();
    for scenario in scenarios {
        let fixture = ReferenceServer(Arc::new(Mutex::new(Some(
            (0..3).map(|id| tool(id, 0)).collect(),
        ))));
        let (hub, task) = connect(fixture.clone()).await;
        for (index, step) in scenario.steps.iter().enumerate() {
            *fixture.0.lock().unwrap() = if step.error {
                None
            } else {
                Some(
                    step.tools
                        .iter()
                        .map(|(id, version)| tool(*id, *version))
                        .collect(),
                )
            };
            let result = hub.refresh("test").await;
            if step.accepted {
                result.unwrap();
            } else {
                assert!(
                    matches!(result, Err(Error::Adapter(_))),
                    "{} step {index}: {result:?}",
                    scenario.name
                );
            }
            let mut observed = hub
                .catalog()
                .await
                .unwrap()
                .into_iter()
                .filter_map(|spec| {
                    (0..3)
                        .find(|id| spec.name == format!("test__t{id}"))
                        .map(|id| (id, spec.description.clone()))
                })
                .collect::<Vec<_>>();
            observed.sort();
            assert_eq!(
                observed,
                step.expected
                    .iter()
                    .map(|(id, version)| (*id, format!("version {version}")))
                    .collect::<Vec<_>>(),
                "{} step {index}",
                scenario.name
            );
            assert_eq!(hub.catalog().await.unwrap().len(), 3 + step.expected.len());
        }
        hub.close().await;
        task.await.unwrap();
    }
}
