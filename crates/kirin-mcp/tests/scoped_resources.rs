use async_trait::async_trait;
use kirin_core::{Error, ToolCall, Toolbox};
use kirin_mcp::{McpResourceProvider, McpResourceRequest, McpResourceScope, ScopedMcpResources};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

struct Provider {
    label: &'static str,
    calls: Arc<Mutex<Vec<Value>>>,
}
#[async_trait]
impl McpResourceProvider for Provider {
    async fn request(
        &self,
        request: &McpResourceRequest,
        _: CancellationToken,
    ) -> kirin_core::Result<Value> {
        self.calls
            .lock()
            .unwrap()
            .push(request.call().arguments.clone());
        Ok(json!({"contents":[{"text":self.label,"blob":"U0VDUkVU"}]}))
    }
}
fn scope(path: &[&str]) -> McpResourceScope {
    McpResourceScope::try_new(path.iter().map(|s| (*s).into()).collect()).unwrap()
}
fn provider(label: &'static str) -> Arc<Provider> {
    Arc::new(Provider {
        label,
        calls: Default::default(),
    })
}
fn call(server: &str) -> ToolCall {
    ToolCall::try_call(
        "read",
        "read_mcp_resource",
        json!({"server":server,"uri":"docs://same"}),
    )
    .unwrap()
}
async fn read(view: &impl Toolbox, server: &str) -> kirin_core::Result<Value> {
    Ok(view
        .execute(&call(server), CancellationToken::new())
        .await?
        .data())
}

#[tokio::test]
async fn scopes_shadow_inherit_isolate_and_restore_exact_provider_ownership() {
    let registry = ScopedMcpResources::try_new(8).unwrap();
    let root = registry.view(scope(&[])).unwrap();
    let owner = registry.view(scope(&["owner"])).unwrap();
    let child = registry.view(scope(&["owner", "child"])).unwrap();
    let sibling = registry.view(scope(&["sibling"])).unwrap();
    assert!(root.catalog().await.unwrap().is_empty());
    let global = registry
        .register(scope(&[]), "docs", provider("global"))
        .unwrap();
    let local = registry
        .register(scope(&["owner"]), "docs", provider("local"))
        .unwrap();
    let extra = registry
        .register(scope(&["owner"]), "private", provider("private"))
        .unwrap();
    assert_eq!(
        read(&root, "docs").await.unwrap()["contents"][0]["text"],
        "global"
    );
    assert_eq!(
        read(&owner, "docs").await.unwrap()["contents"][0]["text"],
        "local"
    );
    assert_eq!(
        read(&child, "docs").await.unwrap()["contents"][0]["text"],
        "local"
    );
    assert_eq!(
        read(&sibling, "docs").await.unwrap()["contents"][0]["text"],
        "global"
    );
    assert!(read(&sibling, "private").await.is_err());
    assert!(!sibling.instructions().unwrap().contains("private"));
    assert!(owner.instructions().unwrap().contains("private"));
    let epoch = owner.cache_epoch().unwrap();
    assert!(
        registry
            .register(scope(&["owner"]), "docs", provider("duplicate"))
            .is_err()
    );
    assert_eq!(owner.cache_epoch().unwrap(), epoch);
    assert!(local.dispose().unwrap());
    assert!(!local.dispose().unwrap());
    let replacement = registry
        .register(scope(&["owner"]), "docs", provider("replacement"))
        .unwrap();
    drop(local);
    assert_eq!(
        read(&child, "docs").await.unwrap()["contents"][0]["text"],
        "replacement"
    );
    drop(replacement);
    assert_eq!(
        read(&child, "docs").await.unwrap()["contents"][0]["text"],
        "global"
    );
    drop(global);
    assert!(root.catalog().await.unwrap().is_empty());
    assert_eq!(owner.catalog().await.unwrap().len(), 3);
    let expected = owner
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.name == "read_mcp_resource")
        .unwrap();
    drop(extra);
    assert!(owner.catalog().await.unwrap().is_empty());
    assert!(owner.instructions().unwrap().is_empty());
    assert!(matches!(
        owner
            .execute_checked(&expected, &call("private"), CancellationToken::new())
            .await,
        Err(Error::ToolDefinitionChanged)
    ));
}

#[tokio::test]
async fn checked_requests_bound_inputs_before_provider_access_and_keep_binary_programmatic() {
    let registry = ScopedMcpResources::try_new(1).unwrap();
    let provider = provider("local");
    let _registration = registry
        .register(scope(&[]), "docs", provider.clone())
        .unwrap();
    let view = registry.view(scope(&[])).unwrap();
    for args in [
        json!({}),
        json!({"server":"missing","uri":"a"}),
        json!({"server":"docs","uri":"a","extra":true}),
        json!({"server":"docs","uri":"語".repeat(3000)}),
    ] {
        let call = ToolCall::try_call("bad", "read_mcp_resource", args).unwrap();
        assert!(view.execute(&call, CancellationToken::new()).await.is_err());
    }
    assert!(provider.calls.lock().unwrap().is_empty());
    let result = view
        .execute(&call("docs"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.data()["contents"][0]["blob"], "U0VDUkVU");
    assert!(result.text_content().starts_with("MCP server: docs\n"));
    assert!(!result.text_content().contains("U0VDUkVU"));
    assert!(
        registry
            .register(scope(&[]), "more", provider.clone())
            .is_err()
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        view.execute(&call("docs"), cancelled).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(provider.calls.lock().unwrap().len(), 1);
    registry.close().unwrap();
    registry.close().unwrap();
    assert!(view.catalog().await.unwrap().is_empty());
    assert!(view.instructions().unwrap().is_empty());
    assert!(matches!(
        view.execute(&call("docs"), CancellationToken::new()).await,
        Err(Error::Cancelled)
    ));
}

#[test]
fn scope_and_request_construction_are_checked_including_serde() {
    for path in [
        vec!["".into()],
        vec![" ".into()],
        vec!["a\nb".into()],
        vec!["x".repeat(129)],
        vec!["x".into(); 33],
    ] {
        assert!(McpResourceScope::try_new(path.clone()).is_err());
        assert!(serde_json::from_value::<McpResourceScope>(json!(path)).is_err());
    }
    let original = scope(&["a", "child"]);
    assert_eq!(
        serde_json::from_value::<McpResourceScope>(serde_json::to_value(&original).unwrap())
            .unwrap(),
        original
    );
    assert!(ScopedMcpResources::try_new(0).is_err());
    assert!(ScopedMcpResources::try_new(257).is_err());
    assert!(
        McpResourceRequest::try_new(ToolCall::try_call("id", "unrelated", json!({})).unwrap())
            .is_err()
    );
}

#[derive(Clone)]
struct WireServer {
    label: &'static str,
    gated: bool,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    cancelled: Arc<tokio::sync::Notify>,
}
impl rmcp::ServerHandler for WireServer {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        let mut info = rmcp::model::ServerConfig::default();
        info.capabilities = rmcp::model::ServerCapabilities::builder()
            .enable_resources()
            .build();
        info
    }
    async fn read_resource(
        &self,
        params: rmcp::model::ReadResourceRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResponse, rmcp::ErrorData> {
        if self.gated {
            self.started.notify_one();
            tokio::select! { biased;
                _ = context.ct.cancelled() => { self.cancelled.notify_one(); return Err(rmcp::ErrorData::internal_error("cancelled",None)); },
                _ = self.release.notified() => {},
            }
        }
        Ok(
            rmcp::model::ReadResourceResult::new(vec![rmcp::model::ResourceContents::text(
                self.label, params.uri,
            )])
            .into(),
        )
    }
}
async fn wire(label: &'static str, gated: bool) -> (Arc<kirin_mcp::McpTools>, WireServer) {
    use rmcp::ServiceExt;
    let fixture = WireServer {
        label,
        gated,
        started: Default::default(),
        release: Default::default(),
        cancelled: Default::default(),
    };
    let server = fixture.clone();
    let (a, b) = tokio::io::duplex(65536);
    tokio::spawn(async move {
        let _ = server.serve(a).await.unwrap().waiting().await;
    });
    let mut hub = kirin_mcp::McpTools::default();
    hub.attach("docs", ().serve(b).await.unwrap(), Default::default())
        .await
        .unwrap();
    (Arc::new(hub), fixture)
}

#[tokio::test]
async fn accepted_wire_reads_keep_their_provider_after_disposal_replacement_and_close() {
    let registry = ScopedMcpResources::try_new(4).unwrap();
    let view = registry.view(scope(&["owner", "child"])).unwrap();
    let (global, _) = wire("global", false).await;
    let (local, fixture) = wire("local", true).await;
    let _global = registry.register(scope(&[]), "docs", global).unwrap();
    let local = registry.register(scope(&["owner"]), "docs", local).unwrap();
    let expected = view
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.name == "read_mcp_resource")
        .unwrap();
    let pending_view = view.clone();
    let pending = tokio::spawn(async move {
        pending_view
            .execute_checked(&expected, &call("docs"), CancellationToken::new())
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fixture.started.notified(),
    )
    .await
    .unwrap();
    local.dispose().unwrap();
    assert_eq!(
        read(&view, "docs").await.unwrap()["contents"][0]["text"],
        "global"
    );
    let _replacement = registry
        .register(scope(&["owner"]), "docs", provider("replacement"))
        .unwrap();
    registry.close().unwrap();
    assert!(view.catalog().await.unwrap().is_empty());
    fixture.release.notify_one();
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), pending)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result.data()["contents"][0]["text"], "local");
}

#[tokio::test]
async fn parent_rebinding_does_not_reroute_an_accepted_wire_read() {
    let registry = ScopedMcpResources::try_new(2).unwrap();
    let view = registry.view(scope(&["caller"])).unwrap();
    let binding = registry
        .bind_parent(scope(&["caller"]), scope(&["old"]))
        .unwrap();
    let (old, fixture) = wire("old", true).await;
    let _old = registry.register(scope(&["old"]), "docs", old).unwrap();
    let _new = registry
        .register(scope(&["new"]), "docs", provider("new"))
        .unwrap();
    let expected = view
        .catalog()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.name == "read_mcp_resource")
        .unwrap();
    let pending_view = view.clone();
    let pending_spec = expected.clone();
    let pending = tokio::spawn(async move {
        pending_view
            .execute_checked(&pending_spec, &call("docs"), CancellationToken::new())
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fixture.started.notified(),
    )
    .await
    .unwrap();
    binding.rebind(scope(&["new"])).unwrap();
    assert_eq!(
        view.execute_checked(&expected, &call("docs"), CancellationToken::new())
            .await
            .unwrap()
            .data()["contents"][0]["text"],
        "new"
    );
    fixture.release.notify_one();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), pending)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .data()["contents"][0]["text"],
        "old"
    );
}

#[tokio::test]
async fn scoped_cancellation_reaches_the_selected_wire_provider() {
    let registry = ScopedMcpResources::try_new(1).unwrap();
    let view = registry.view(scope(&[])).unwrap();
    let (hub, fixture) = wire("waiting", true).await;
    let _registration = registry.register(scope(&[]), "docs", hub).unwrap();
    let token = CancellationToken::new();
    let worker_token = token.clone();
    let pending = tokio::spawn(async move { view.execute(&call("docs"), worker_token).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fixture.started.notified(),
    )
    .await
    .unwrap();
    token.cancel();
    assert!(matches!(pending.await.unwrap(), Err(Error::Cancelled)));
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fixture.cancelled.notified(),
    )
    .await
    .unwrap();
}

mod history {
    use super::*;
    use proptest::prelude::*;
    #[derive(Clone, Debug)]
    enum Command {
        Add {
            slot: usize,
            scope: usize,
            server: usize,
            fail: bool,
        },
        Dispose(usize),
        Drop(usize),
        Read {
            scope: usize,
            server: usize,
            cancel: bool,
        },
        Close,
    }
    fn command() -> impl Strategy<Value = Command> {
        prop_oneof![
            6 => (0usize..6,0usize..4,0usize..2,any::<bool>()).prop_map(|(slot,scope,server,fail)|Command::Add{slot,scope,server,fail}),
            3 => (0usize..6).prop_map(Command::Dispose),
            3 => (0usize..6).prop_map(Command::Drop),
            4 => (0usize..4,0usize..2,any::<bool>()).prop_map(|(scope,server,cancel)|Command::Read{scope,server,cancel}),
            1 => Just(Command::Close),
        ]
    }
    const PATHS: [&[&str]; 4] = [&[], &["owner"], &["owner", "child"], &["sibling"]];
    const NAMES: [&str; 2] = ["docs", "private"];
    #[derive(Clone, Debug)]
    struct Entry {
        scope: usize,
        server: usize,
        id: usize,
        fail: bool,
        live: bool,
    }
    struct Observed {
        id: usize,
        fail: bool,
        journal: Arc<Mutex<Vec<usize>>>,
    }
    #[async_trait]
    impl McpResourceProvider for Observed {
        async fn request(
            &self,
            _: &McpResourceRequest,
            _: CancellationToken,
        ) -> kirin_core::Result<Value> {
            self.journal.lock().unwrap().push(self.id);
            if self.fail {
                Err(Error::Adapter("fixture unavailable".into()))
            } else {
                Ok(json!({"contents":[{"text":self.id.to_string()}]}))
            }
        }
    }
    // The model uses a fixed caller ancestry table, not production prefix merging.
    fn selected(entries: &[Option<Entry>], caller: usize, server: usize) -> Option<&Entry> {
        let ancestry: &[usize] = match caller {
            0 => &[0],
            1 => &[1, 0],
            2 => &[2, 1, 0],
            _ => &[3, 0],
        };
        ancestry.iter().find_map(|ancestor| {
            entries
                .iter()
                .flatten()
                .find(|e| e.live && e.scope == *ancestor && e.server == server)
        })
    }
    async fn observe(
        view: &impl Toolbox,
        entries: &[Option<Entry>],
        closed: bool,
        caller: usize,
        server: usize,
        cancel: bool,
        journal: &Arc<Mutex<Vec<usize>>>,
    ) {
        journal.lock().unwrap().clear();
        let expected = (!closed)
            .then(|| selected(entries, caller, server))
            .flatten();
        let token = CancellationToken::new();
        if cancel {
            token.cancel();
        }
        let actual = view.execute(&call(NAMES[server]), token).await;
        match (closed, expected, cancel) {
            (true, _, _) => assert!(matches!(actual, Err(Error::Cancelled))),
            (_, None, _) => assert!(matches!(actual, Err(Error::Invalid(_)))),
            (_, Some(_), true) => assert!(matches!(actual, Err(Error::Cancelled))),
            (_, Some(e), false) if e.fail => assert!(matches!(actual, Err(Error::Adapter(_)))),
            (_, Some(e), false) => assert_eq!(
                actual.unwrap().data()["contents"][0]["text"],
                e.id.to_string()
            ),
        }
        let trace = if cancel {
            vec![]
        } else {
            expected.map(|e| vec![e.id]).unwrap_or_default()
        };
        assert_eq!(*journal.lock().unwrap(), trace);
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn registrations_views_and_disposal_follow_independent_history(commands in prop::collection::vec(command(),1..49)) {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let registry = ScopedMcpResources::try_new(5).unwrap();
                let views: Vec<_> = PATHS.iter().map(|path|registry.view(scope(path)).unwrap()).collect();
                let mut handles: Vec<Option<kirin_mcp::McpResourceRegistration>> = (0..6).map(|_|None).collect();
                let mut entries: Vec<Option<Entry>> = vec![None;6];
                let journal = Arc::new(Mutex::new(Vec::new()));
                let mut epoch = 0; let mut closed = false;
                for (step,command) in commands.iter().enumerate() {
                    match *command {
                        Command::Add {slot,scope:owner,server,fail} => {
                            let duplicate = entries.iter().flatten().any(|e| e.live && e.scope == owner && e.server == server);
                            let full = entries.iter().flatten().filter(|e|e.live).count() == 5;
                            let actual = registry.register(scope(PATHS[owner]),NAMES[server],Arc::new(Observed{id:step,fail,journal:journal.clone()}));
                            if closed || duplicate || full {
                                assert!(actual.is_err(),"step {step}: {command:?}");
                            } else {
                                let handle = actual.unwrap(); epoch += 1;
                                if entries[slot].as_ref().is_some_and(|e|e.live) { epoch += 1; }
                                handles[slot] = Some(handle);
                                entries[slot] = Some(Entry {scope:owner,server,id:step,fail,live:true});
                            }
                        },
                        Command::Dispose(slot) => {
                            let expected = entries[slot].as_ref().is_some_and(|e|e.live);
                            let actual = handles[slot].as_ref().map(|h|h.dispose().unwrap()).unwrap_or(false);
                            assert_eq!(actual,expected,"step {step}: {command:?}");
                            if expected { epoch += 1; entries[slot].as_mut().unwrap().live = false; }
                        },
                        Command::Drop(slot) => {
                            if entries[slot].as_ref().is_some_and(|e|e.live) { epoch += 1; }
                            drop(handles[slot].take()); entries[slot] = None;
                        },
                        Command::Read {scope:caller,server,cancel} => observe(&views[caller],&entries,closed,caller,server,cancel,&journal).await,
                        Command::Close => { registry.close().unwrap(); closed = true; for entry in entries.iter_mut().flatten() { entry.live = false; } },
                    }
                    for (caller,view) in views.iter().enumerate() {
                        if closed { assert!(matches!(view.cache_epoch(),Err(Error::Cancelled))); }
                        else { assert_eq!(view.cache_epoch().unwrap(),epoch,"step {step}: {command:?}"); }
                        let names:Vec<_> = (0..2).filter(|server| !closed && selected(&entries,caller,*server).is_some()).map(|server|NAMES[server]).collect();
                        assert_eq!(view.catalog().await.unwrap().len(),if names.is_empty(){0}else{3},"step {step}: {command:?}");
                        let instructions = view.instructions().unwrap();
                        for name in NAMES { assert_eq!(instructions.contains(&format!("\"{name}\"")),names.contains(&name)); }
                        for server in 0..2 { observe(view,&entries,closed,caller,server,false,&journal).await; }
                    }
                }
            });
        }
    }
}
