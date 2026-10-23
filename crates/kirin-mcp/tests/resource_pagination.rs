use kirin_core::{ToolCall, Toolbox};
use kirin_mcp::McpTools;
use proptest::prelude::*;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
struct Page {
    next: Option<usize>,
    items: usize,
    broken: bool,
    metadata: Option<String>,
}
fn cursor(node: usize) -> String {
    format!("opaque 雪 /? page={node}")
}
#[derive(Clone)]
struct Graph {
    pages: Arc<Vec<Page>>,
    trace: Arc<Mutex<Vec<Option<usize>>>>,
}
impl Graph {
    fn response(
        &self,
        params: Option<PaginatedRequestParams>,
        templates: bool,
    ) -> Result<serde_json::Value, ErrorData> {
        let node = params.and_then(|params| params.cursor).map(|value| {
            value
                .strip_prefix("opaque 雪 /? page=")
                .unwrap()
                .parse::<usize>()
                .unwrap()
        });
        self.trace.lock().unwrap().push(node);
        let index = node.unwrap_or(0);
        let page = self
            .pages
            .get(index)
            .filter(|page| !page.broken)
            .ok_or_else(|| ErrorData::internal_error("page unavailable", None))?;
        let items: Vec<_> = (0..page.items)
            .map(|item| {
                let name = format!("{index}-{item}");
                if templates {
                    json!({"uriTemplate":format!("note://{{id}}/{index}/{item}"),"name":name})
                } else {
                    json!({"uri":format!("note://{index}/{item}"),"name":name})
                }
            })
            .collect();
        let key = if templates {
            "resourceTemplates"
        } else {
            "resources"
        };
        let mut result = json!({key:items});
        if let Some(next) = page.next {
            result["nextCursor"] = json!(cursor(next));
        }
        if let Some(revision) = &page.metadata {
            result["_meta"] = json!({"revision": revision});
        }
        Ok(result)
    }
}
impl ServerHandler for Graph {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_resources().build();
        info
    }
    async fn list_resources(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(serde_json::from_value(self.response(params, false)?).unwrap())
    }
    async fn list_resource_templates(
        &self,
        params: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(serde_json::from_value(self.response(params, true)?).unwrap())
    }
}

type Expected = (Vec<Option<usize>>, Option<(Vec<String>, Option<String>)>);

// Walk node identities independently of the adapter's wire-cursor collection.
// None (the first request) and Some(0) are distinct protocol requests.
fn expected(pages: &[Page], start: Option<usize>) -> Expected {
    let mut trace = Vec::new();
    let mut names = Vec::new();
    let mut request = start;
    loop {
        if trace.len() == 64 || request.is_some() && trace.contains(&request) {
            return (trace, None);
        }
        trace.push(request);
        let index = request.unwrap_or(0);
        let Some(page) = pages.get(index).filter(|page| !page.broken) else {
            return (trace, None);
        };
        if names.len() + page.items > 2048 {
            return (trace, None);
        }
        names.extend((0..page.items).map(|item| format!("{index}-{item}")));
        if start.is_some() || page.next.is_none() {
            return (
                trace,
                Some((
                    names,
                    if start.is_some() {
                        page.next.map(cursor)
                    } else {
                        None
                    },
                )),
            );
        }
        request = page.next;
    }
}

async fn check(pages: Vec<Page>, start: Option<usize>) {
    let (expected_trace, expected_result) = expected(&pages, start);
    let expected_metadata = pages
        .get(start.unwrap_or(0))
        .and_then(|page| page.metadata.as_ref())
        .map(|revision| json!({"revision": revision}));
    let graph = Graph {
        pages: Arc::new(pages),
        trace: Arc::default(),
    };
    let (a, b) = tokio::io::duplex(65536);
    let remote = graph.clone();
    let server =
        tokio::spawn(async move { remote.serve(a).await.unwrap().waiting().await.unwrap() });
    let mut hub = McpTools::default();
    hub.attach("graph", ().serve(b).await.unwrap(), BTreeMap::new())
        .await
        .unwrap();
    for (tool, key) in [
        ("list_mcp_resources", "resources"),
        ("list_mcp_resource_templates", "resourceTemplates"),
    ] {
        graph.trace.lock().unwrap().clear();
        let mut args = json!({"server":"graph"});
        if let Some(start) = start {
            args["cursor"] = json!(cursor(start));
        }
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            hub.execute(
                &ToolCall::try_call("request", tool, args).unwrap(),
                CancellationToken::new(),
            ),
        )
        .await
        .expect("resource traversal stalled");
        assert_eq!(
            *graph.trace.lock().unwrap(),
            expected_trace,
            "{tool}: wrong wire traversal"
        );
        match &expected_result {
            None => assert!(
                result.is_err(),
                "{tool}: partial traversal became a successful result"
            ),
            Some((names, next)) => {
                let data = result.unwrap().data();
                assert_eq!(
                    data.get("_meta"),
                    expected_metadata.as_ref(),
                    "{tool}: wrong page metadata"
                );
                let actual: Vec<_> = data[key]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| item["name"].as_str().unwrap().to_owned())
                    .collect();
                assert_eq!(&actual, names, "{tool}: items reordered or lost");
                assert_eq!(
                    data.get("nextCursor").and_then(|value| value.as_str()),
                    next.as_deref()
                );
            }
        }
    }
    hub.close().await;
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn resources_and_templates_enforce_exact_page_and_aggregate_item_boundaries() {
    for length in [63, 64, 65] {
        check(
            (0..length)
                .map(|index| Page {
                    next: (index + 1 < length).then_some(index + 1),
                    items: 1,
                    broken: false,
                    metadata: None,
                })
                .collect(),
            None,
        )
        .await;
    }
    for second in [1024, 1025] {
        check(
            vec![
                Page {
                    next: Some(1),
                    items: 1024,
                    broken: false,
                    metadata: None,
                },
                Page {
                    next: None,
                    items: second,
                    broken: false,
                    metadata: None,
                },
            ],
            None,
        )
        .await;
    }
    // The first cursor can legitimately point back to the initial page once.
    check(
        vec![Page {
            next: Some(0),
            items: 1,
            broken: false,
            metadata: None,
        }],
        None,
    )
    .await;
    check(
        vec![Page {
            next: Some(99),
            items: 1,
            broken: false,
            metadata: None,
        }],
        Some(0),
    )
    .await;
}

#[tokio::test]
async fn completed_projection_byte_limit_excludes_the_consumed_cursor() {
    let empty = json!({"resourceTemplates":[{
        "uriTemplate":"note://{id}/1/0", "name":"1-0"
    }], "_meta":{"revision":""}});
    let attribution = "MCP server: graph\n".len();
    let padding = 2_000_000 - attribution - serde_json::to_vec(&empty).unwrap().len();
    // The template projection, including server attribution, is exactly 2 MB.
    // Its canonical aggregate and both initial pages also fit the byte budget.
    check(
        vec![
            Page {
                next: Some(1),
                items: 0,
                broken: false,
                metadata: Some("x".repeat(padding)),
            },
            Page {
                next: None,
                items: 1,
                broken: false,
                metadata: None,
            },
        ],
        None,
    )
    .await;
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn resource_and_template_graphs_match_an_independent_model(
        raw in proptest::collection::vec((
            prop_oneof![1 => Just(None), 5 => (0usize..80).prop_map(Some)],
            0usize..40,
            0u8..16,
            proptest::option::of(any::<u8>()),
        ), 1..71),
        start in proptest::option::of(0usize..80),
        chain in any::<bool>(),
    ) {
        let length = raw.len();
        let pages = raw.into_iter().enumerate().map(|(index, (next, items, failure, metadata))| Page {
            next: if chain && index + 1 < length { Some(index + 1) } else { next },
            items,
            broken: !chain && failure == 0,
            metadata: metadata.map(|value| value.to_string()),
        }).collect();
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
            .block_on(check(pages, start));
    }
}
