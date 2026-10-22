use kirin_core::*;
use kirin_mcp::*;
use proptest::prelude::*;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[test]
fn clean_names_remain_unchanged_and_lossy_names_use_an_identity_hash() {
    let clean = McpToolIdentity::try_new("notes", "get_note").unwrap();
    assert_eq!(clean.public_name(), "notes__get_note");
    let a = McpToolIdentity::try_new("部署/notes", "get.note").unwrap();
    let b = McpToolIdentity::try_new("部署/notes", "get note").unwrap();
    assert_ne!(a.public_name(), b.public_name());
    assert_eq!(a.namespace(), "部署/notes");
    assert_eq!(a.raw_name(), "get.note");
    let expected = digest(serde_json::to_vec(&("部署/notes", "get.note")).unwrap());
    assert!(a.public_name().ends_with(&expected[..12]));
    for length in [1, 54, 55, 58, 59, 64, 128, 8192] {
        let id = McpToolIdentity::try_new("test", "x".repeat(length)).unwrap();
        assert!(valid_tool_name(id.public_name()));
        assert!(id.public_name().len() <= 64);
        if length <= 58 {
            assert_eq!(id.public_name(), format!("test__{}", "x".repeat(length)));
        } else {
            assert_eq!(id.public_name().len(), 64);
        }
    }
    for (server, raw) in [
        ("", "x"),
        (" \t", "x"),
        ("line\nbreak", "x"),
        ("line\u{2028}break", "x"),
        ("line\u{2029}break", "x"),
        ("test", ""),
    ] {
        assert!(McpToolIdentity::try_new(server, raw).is_err());
    }
    assert!(McpToolIdentity::try_new("x".repeat(257), "x").is_err());
    assert!(McpToolIdentity::try_new("test", "x".repeat(8193)).is_err());
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]
    #[test]
    fn public_names_are_bounded_deterministic_and_qualified(
        server in "[a-zA-Z0-9./_-]{1,200}",
        raw in proptest::collection::vec(any::<char>(), 1..256)
    ) {
        let raw: String = raw.into_iter().collect();
        let a = McpToolIdentity::try_new(&server, &raw).unwrap();
        let b = McpToolIdentity::try_new(&server, &raw).unwrap();
        prop_assert_eq!(a.public_name(), b.public_name());
        prop_assert!(a.public_name().len() <= 64);
        prop_assert!(valid_tool_name(a.public_name()));
        prop_assert_eq!(a.raw_name(), raw.as_str());
        let other = McpToolIdentity::try_new(format!("other-{server}"), &raw).unwrap();
        prop_assert_ne!(a.public_name(), other.public_name());
    }
}

#[derive(Clone)]
struct NamedServer {
    names: Arc<Mutex<Vec<String>>>,
    calls: Arc<Mutex<Vec<String>>>,
    guidance: String,
}
impl ServerHandler for NamedServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        // Remote serverInfo must never determine the local namespace.
        info.server_info.name = "untrusted-remote-name".into();
        info.instructions = Some(self.guidance.clone());
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: self
                .names
                .lock()
                .unwrap()
                .iter()
                .map(|name| {
                    Tool::new(
                        name.clone(),
                        "named",
                        json!({"type":"object"}).as_object().unwrap().clone(),
                    )
                })
                .collect(),
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        params: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        self.calls.lock().unwrap().push(params.name.to_string());
        Ok(CallToolResult::success(vec![ContentBlock::text("ok")]).into())
    }
    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::default())
    }
}
async fn attach(
    hub: &mut McpTools,
    server: &str,
    fixture: NamedServer,
    names: &[String],
) -> Result<tokio::task::JoinHandle<()>> {
    let (a, b) = tokio::io::duplex(65536);
    let task = tokio::spawn(async move {
        fixture.serve(a).await.unwrap().waiting().await.unwrap();
    });
    let client = ().serve(b).await.unwrap();
    let result = hub
        .attach(
            server,
            client,
            names
                .iter()
                .map(|name| (name.clone(), ToolPolicy::ReadOnly { poll: false }))
                .collect::<BTreeMap<_, _>>(),
        )
        .await;
    if let Err(error) = result {
        task.await.unwrap();
        return Err(error);
    }
    Ok(task)
}
#[tokio::test]
async fn normalization_preserves_raw_wire_names_and_names_survive_refresh_and_other_servers() {
    let names = vec![
        "read.note".into(),
        "read note".into(),
        "長いツール名".repeat(40),
    ];
    let fixture = NamedServer {
        names: Arc::new(Mutex::new(names.clone())),
        calls: Default::default(),
        guidance: String::new(),
    };
    let mut hub = McpTools::default();
    let one = attach(&mut hub, "部署/notes", fixture.clone(), &names)
        .await
        .unwrap();
    let before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
    for (index, raw) in names.iter().enumerate() {
        let id = McpToolIdentity::try_new("部署/notes", raw).unwrap();
        let spec = hub
            .catalog()
            .await
            .unwrap()
            .into_iter()
            .find(|spec| spec.name == id.public_name())
            .unwrap();
        hub.execute_checked(
            &spec,
            &ToolCall::try_call(&format!("call-{index}"), id.public_name(), json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    }
    assert_eq!(*fixture.calls.lock().unwrap(), names);
    *fixture.names.lock().unwrap() = vec![];
    hub.refresh("部署/notes").await.unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 3);
    *fixture.names.lock().unwrap() = names.clone();
    hub.refresh("部署/notes").await.unwrap();
    assert_eq!(
        serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
        before
    );
    let two = attach(&mut hub, "other.notes", fixture.clone(), &names)
        .await
        .unwrap();
    assert_eq!(hub.catalog().await.unwrap().len(), 3 + 2 * names.len());
    hub.refresh("部署/notes").await.unwrap();
    for raw in &names {
        let a = McpToolIdentity::try_new("部署/notes", raw).unwrap();
        let b = McpToolIdentity::try_new("other.notes", raw).unwrap();
        assert_ne!(a.public_name(), b.public_name());
    }
    hub.close().await;
    one.await.unwrap();
    two.await.unwrap();
}
#[tokio::test]
async fn an_adversarial_clean_name_cannot_overwrite_a_normalized_name() {
    let id = McpToolIdentity::try_new("test", "bad name").unwrap();
    let clean_raw = id.public_name().strip_prefix("test__").unwrap().to_owned();
    let names = vec!["bad name".into(), clean_raw];
    let fixture = NamedServer {
        names: Arc::new(Mutex::new(names.clone())),
        calls: Default::default(),
        guidance: String::new(),
    };
    let mut hub = McpTools::default();
    assert!(matches!(
        attach(&mut hub, "test", fixture, &names).await,
        Err(Error::Invalid(_))
    ));
    assert!(hub.catalog().await.unwrap().is_empty());
    assert!(hub.instructions().unwrap().is_empty());
    hub.close().await;
}

#[tokio::test]
async fn resource_tools_accept_the_same_namespace_bounds_as_remote_tools() {
    let namespace = "部署/".to_owned() + &"x".repeat(249);
    assert_eq!(namespace.len(), 256);
    let names = vec!["read".into()];
    let fixture = NamedServer {
        names: Arc::new(Mutex::new(names.clone())),
        calls: Default::default(),
        guidance: String::new(),
    };
    let mut hub = McpTools::default();
    let task = attach(&mut hub, &namespace, fixture, &names).await.unwrap();
    for spec in hub.catalog().await.unwrap() {
        if matches!(
            spec.name.as_str(),
            "list_mcp_resources" | "list_mcp_resource_templates" | "read_mcp_resource"
        ) {
            let arguments = if spec.name == "read_mcp_resource" {
                json!({"server":namespace,"uri":"test://entry"})
            } else {
                json!({"server":namespace})
            };
            validate_arguments(&spec, &arguments).unwrap();
        }
    }
    hub.execute(
        &ToolCall::try_call("list", "list_mcp_resources", json!({"server":namespace})).unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    hub.close().await;
    task.await.unwrap();
}

#[tokio::test]
async fn escaped_namespace_labels_cannot_overflow_the_complete_guidance_budget() {
    let mut hub = McpTools::default();
    let mut tasks = Vec::new();
    let mut rejected = false;
    for index in 0..64 {
        let namespace = format!("{index:03}{}", "\\".repeat(253));
        let names = vec!["read".into()];
        let fixture = NamedServer {
            names: Arc::new(Mutex::new(names.clone())),
            calls: Default::default(),
            guidance: if index < 6 {
                "x".repeat(31_000)
            } else {
                String::new()
            },
        };
        let before = hub.instructions().unwrap();
        let catalog_before = serde_json::to_value(hub.catalog().await.unwrap()).unwrap();
        match attach(&mut hub, &namespace, fixture, &names).await {
            Ok(task) => {
                tasks.push(task);
                assert!(hub.instructions().unwrap().len() <= 200_000);
            }
            Err(Error::Invalid(_)) => {
                rejected = true;
                assert_eq!(hub.instructions().unwrap(), before);
                assert_eq!(
                    serde_json::to_value(hub.catalog().await.unwrap()).unwrap(),
                    catalog_before
                );
                break;
            }
            Err(error) => panic!("unexpected attachment error: {error}"),
        }
    }
    assert!(
        rejected,
        "the aggregate prompt must be checked before publishing"
    );
    hub.close().await;
    for task in tasks {
        task.await.unwrap();
    }
}
