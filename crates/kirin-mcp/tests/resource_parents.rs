use async_trait::async_trait;
use kirin_core::{Error, ToolCall, Toolbox};
use kirin_mcp::{McpResourceProvider, McpResourceRequest, McpResourceScope, ScopedMcpResources};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[path = "common/prompt_snapshots.rs"]
mod prompt_snapshots;

fn scope(path: &[&str]) -> McpResourceScope {
    McpResourceScope::try_new(path.iter().map(|s| (*s).into()).collect()).unwrap()
}
struct Provider(usize);
#[async_trait]
impl McpResourceProvider for Provider {
    async fn request(
        &self,
        _: &McpResourceRequest,
        _: CancellationToken,
    ) -> kirin_core::Result<Value> {
        Ok(json!({"provider":self.0}))
    }
}
async fn read(view: &impl Toolbox) -> kirin_core::Result<Value> {
    let call = ToolCall::try_call(
        "read",
        "read_mcp_resource",
        json!({"server":"docs","uri":"docs://same"}),
    )
    .unwrap();
    Ok(view.execute(&call, CancellationToken::new()).await?.data())
}

#[tokio::test]
async fn binding_moves_existing_descendants_and_preserves_exact_registration_ownership() {
    let registry = ScopedMcpResources::try_new(4).unwrap();
    let view = registry.view(scope(&["a", "child", "leaf"])).unwrap();
    let a = registry
        .register(scope(&["a"]), "docs", Arc::new(Provider(1)))
        .unwrap();
    let _b = registry
        .register(scope(&["b"]), "docs", Arc::new(Provider(2)))
        .unwrap();
    let binding = registry
        .bind_parent(scope(&["a", "child"]), scope(&["a"]))
        .unwrap();
    assert_eq!(read(&view).await.unwrap(), json!({"provider":1}));
    let epoch = view.cache_epoch().unwrap();
    assert!(!binding.rebind(scope(&["a"])).unwrap());
    assert_eq!(view.cache_epoch().unwrap(), epoch);
    assert!(binding.rebind(scope(&["b"])).unwrap());
    assert_eq!(view.cache_epoch().unwrap(), epoch + 1);
    assert_eq!(read(&view).await.unwrap(), json!({"provider":2}));
    a.dispose().unwrap();
    assert_eq!(read(&view).await.unwrap(), json!({"provider":2}));
    assert!(
        registry
            .bind_parent(scope(&["a", "child"]), scope(&[]))
            .is_err()
    );
    drop(binding); // Losing authority must not silently restore an old parent.
    assert_eq!(read(&view).await.unwrap(), json!({"provider":2}));
    registry.close().unwrap();
    assert!(registry.bind_parent(scope(&["fresh"]), scope(&[])).is_err());
}

#[tokio::test]
async fn self_implicit_and_explicit_cycles_fail_atomically_and_closed_bindings_fail() {
    let registry = ScopedMcpResources::try_new(1).unwrap();
    let view = registry.view(scope(&["a", "child"])).unwrap();
    let epoch = view.cache_epoch().unwrap();
    for (child, parent) in [
        (scope(&[]), scope(&["a"])),
        (scope(&["a"]), scope(&["a"])),
        (scope(&["a"]), scope(&["a", "child"])),
    ] {
        assert!(matches!(
            registry.bind_parent(child, parent),
            Err(Error::Invalid(_))
        ));
    }
    assert_eq!(view.cache_epoch().unwrap(), epoch);
    let binding = registry.bind_parent(scope(&["a"]), scope(&["b"])).unwrap();
    assert!(
        registry
            .bind_parent(scope(&["b"]), scope(&["a", "child"]))
            .is_err()
    );
    let epoch = view.cache_epoch().unwrap();
    assert!(binding.rebind(scope(&["a", "child"])).is_err());
    assert_eq!(view.cache_epoch().unwrap(), epoch);
    registry.close().unwrap();
    assert!(matches!(binding.rebind(scope(&[])), Err(Error::Cancelled)));
    let orphan = {
        let registry = ScopedMcpResources::try_new(1).unwrap();
        registry.bind_parent(scope(&["a"]), scope(&[])).unwrap()
    };
    assert!(matches!(
        orphan.rebind(scope(&["b"])),
        Err(Error::Cancelled)
    ));
}

#[tokio::test]
async fn parent_binding_capacity_is_bounded_independently_of_providers() {
    let registry = ScopedMcpResources::try_new(1).unwrap();
    let root = scope(&[]);
    let view = registry.view(root.clone()).unwrap();
    let mut bindings = Vec::new();
    for i in 0..256 {
        let parent = if i == 0 {
            root.clone()
        } else {
            scope(&[&(i - 1).to_string()])
        };
        bindings.push(
            registry
                .bind_parent(scope(&[&i.to_string()]), parent)
                .unwrap(),
        );
    }
    let epoch = view.cache_epoch().unwrap();
    assert!(matches!(
        registry.bind_parent(scope(&["overflow"]), root.clone()),
        Err(Error::Invalid(_))
    ));
    assert_eq!(view.cache_epoch().unwrap(), epoch);
    assert!(bindings[0].rebind(scope(&["255"])).is_err());
    assert!(bindings[255].rebind(root).unwrap());
    assert!(bindings[0].rebind(scope(&["255"])).unwrap());
    assert!(bindings[255].rebind(scope(&["0"])).is_err());
    let _provider = registry
        .register(scope(&["255"]), "docs", Arc::new(Provider(0)))
        .unwrap();
    let leaf = registry.view(scope(&["254", "implicit-child"])).unwrap();
    assert_eq!(read(&leaf).await.unwrap(), json!({"provider":0}));
}

mod history {
    use super::*;
    use proptest::prelude::*;
    use std::sync::Mutex;
    const PATHS: [&[&str]; 6] = [
        &[],
        &["a"],
        &["b"],
        &["a", "child"],
        &["a", "child", "leaf"],
        &["b", "child"],
    ];
    // Explicit JavaScript string order; Rust's ordinary string order reverses
    // these two names. Keeping this literal makes the model independent of the
    // production comparator.
    const NAMES: [&str; 2] = ["🦀", "\u{e000}"];
    #[derive(Clone, Debug)]
    enum Command {
        Register(usize, usize),
        Dispose(usize, usize),
        Bind(usize, usize),
        Rebind(usize, usize),
        DropBinding(usize),
        Read(usize, usize, bool),
        Close,
    }
    fn command() -> impl Strategy<Value = Command> {
        prop_oneof![
            12 => (0usize..6,0usize..2).prop_map(|(s,n)| Command::Register(s,n)),
            8 => (0usize..6,0usize..2).prop_map(|(s,n)| Command::Dispose(s,n)),
            10 => (0usize..6,0usize..6).prop_map(|(s,p)| Command::Bind(s,p)),
            12 => (0usize..6,0usize..6).prop_map(|(s,p)| Command::Rebind(s,p)),
            2 => (0usize..6).prop_map(Command::DropBinding),
            8 => (0usize..6,0usize..2,any::<bool>()).prop_map(|(s,n,c)| Command::Read(s,n,c)),
            1 => Just(Command::Close),
        ]
    }
    // Transitive closure over six integer identities is deliberately different
    // from production's path-prefix traversal and sparse parent overrides.
    fn closure(parents: &[usize; 6]) -> [[bool; 6]; 6] {
        let mut reachable = [[false; 6]; 6];
        for i in 0..6 {
            reachable[i][i] = true;
            reachable[i][parents[i]] = true;
        }
        for k in 0..6 {
            for i in 0..6 {
                for j in 0..6 {
                    reachable[i][j] |= reachable[i][k] && reachable[k][j];
                }
            }
        }
        reachable
    }
    #[derive(Clone, Copy, Debug)]
    struct Entry {
        id: usize,
        fail: bool,
    }
    fn selected(
        entries: &[[Option<Entry>; 2]; 6],
        reach: &[[bool; 6]; 6],
        caller: usize,
        server: usize,
    ) -> Option<Entry> {
        (0..6)
            .find(|&owner| {
                entries[owner][server].is_some()
                    && reach[caller][owner]
                    && !(0..6).any(|other| {
                        other != owner
                            && entries[other][server].is_some()
                            && reach[caller][other]
                            && reach[other][owner]
                    })
            })
            .and_then(|owner| entries[owner][server])
    }
    struct Observed {
        entry: Entry,
        journal: Arc<Mutex<Vec<usize>>>,
    }
    #[async_trait]
    impl McpResourceProvider for Observed {
        fn server_instructions(
            &self,
            _: &str,
        ) -> kirin_core::Result<kirin_mcp::McpServerInstructions> {
            kirin_mcp::McpServerInstructions::try_new(format!(
                "literal ${{value}} {{{{secret}}}} provider:{}",
                self.entry.id
            ))
        }
        async fn request(
            &self,
            _: &McpResourceRequest,
            _: CancellationToken,
        ) -> kirin_core::Result<Value> {
            self.journal.lock().unwrap().push(self.entry.id);
            if self.entry.fail {
                Err(Error::Adapter("fixture unavailable".into()))
            } else {
                Ok(json!({"provider":self.entry.id}))
            }
        }
    }
    async fn observe(
        view: &impl Toolbox,
        selected: Option<Entry>,
        closed: bool,
        name: &str,
        cancel: bool,
        journal: &Mutex<Vec<usize>>,
    ) {
        journal.lock().unwrap().clear();
        let call = ToolCall::try_call(
            "read",
            "read_mcp_resource",
            json!({"server":name,"uri":"docs://same"}),
        )
        .unwrap();
        let token = CancellationToken::new();
        if cancel {
            token.cancel();
        }
        let result = view.execute(&call, token).await;
        match (closed, selected, cancel) {
            (true, _, _) => assert!(matches!(result, Err(Error::Cancelled))),
            (_, None, _) => assert!(matches!(result, Err(Error::Invalid(_)))),
            (_, Some(_), true) => assert!(matches!(result, Err(Error::Cancelled))),
            (_, Some(entry), false) if entry.fail => {
                assert!(matches!(result, Err(Error::Adapter(_))))
            }
            (_, Some(entry), false) => {
                assert_eq!(result.unwrap().data(), json!({"provider":entry.id}))
            }
        }
        assert_eq!(
            *journal.lock().unwrap(),
            if closed || cancel {
                vec![]
            } else {
                selected.map(|e| vec![e.id]).unwrap_or_default()
            }
        );
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]
        #[test]
        fn ancestry_registration_and_authority_match_independent_graph(commands in prop::collection::vec(command(), 1..73)) {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(async {
                let registry = ScopedMcpResources::try_new(6).unwrap();
                let views:Vec<_> = PATHS.iter().map(|p|registry.view(scope(p)).unwrap()).collect();
                let mut parents = [0,0,0,1,3,2];
                let mut bound = [false;6];
                let mut bindings:Vec<Option<kirin_mcp::McpResourceParentBinding>> = (0..6).map(|_|None).collect();
                let mut entries = [[None;2];6];
                let mut handles:Vec<Option<kirin_mcp::McpResourceRegistration>> = (0..12).map(|_|None).collect();
                let journal = Arc::new(Mutex::new(vec![]));
                let mut epoch = 0;
                let mut closed = false;
                for (step,command) in commands.iter().enumerate() {
                    match *command {
                        Command::Register(s,n) => {
                            let full = entries.iter().flatten().filter(|e|e.is_some()).count() == 6;
                            let entry = Entry {id:step, fail:step % 3 == 0};
                            let result = registry.register(scope(PATHS[s]),NAMES[n],Arc::new(Observed {entry,journal:journal.clone()}));
                            if closed { assert!(matches!(result,Err(Error::Cancelled)),"step {step}: {command:?}"); }
                            else if full || entries[s][n].is_some() { assert!(matches!(result,Err(Error::Invalid(_))),"step {step}: {command:?}"); }
                            else { handles[s*2+n] = Some(result.unwrap()); entries[s][n] = Some(entry); epoch += 1; }
                        },
                        Command::Dispose(s,n) => {
                            let removed = handles[s*2+n].as_ref().map(|h|h.dispose().unwrap()).unwrap_or(false);
                            assert_eq!(removed, entries[s][n].is_some(),"step {step}: {command:?}");
                            if entries[s][n].take().is_some() { epoch += 1; }
                        },
                        Command::Bind(s,p) => {
                            let result = registry.bind_parent(scope(PATHS[s]),scope(PATHS[p]));
                            if closed { assert!(matches!(result,Err(Error::Cancelled))); }
                            else if bound[s] || s == 0 || closure(&parents)[p][s] { assert!(matches!(result,Err(Error::Invalid(_))),"step {step}: {command:?}"); }
                            else { bindings[s] = Some(result.unwrap()); bound[s] = true; parents[s] = p; epoch += 1; }
                        },
                        Command::Rebind(s,p) => if let Some(binding) = &bindings[s] {
                            let result = binding.rebind(scope(PATHS[p]));
                            if closed { assert!(matches!(result,Err(Error::Cancelled))); }
                            else if closure(&parents)[p][s] { assert!(matches!(result,Err(Error::Invalid(_))),"step {step}: {command:?}"); }
                            else { assert_eq!(result.unwrap(),parents[s] != p); if parents[s] != p { parents[s] = p; epoch += 1; } }
                        },
                        Command::DropBinding(s) => { drop(bindings[s].take()); },
                        Command::Read(s,n,cancel) => observe(&views[s],selected(&entries,&closure(&parents),s,n),closed,NAMES[n],cancel,&journal).await,
                        Command::Close => { registry.close().unwrap(); closed = true; entries = [[None;2];6]; },
                    }
                    let reach = closure(&parents);
                    for (caller,view) in views.iter().enumerate() {
                        if closed { assert!(matches!(view.cache_epoch(),Err(Error::Cancelled))); }
                        else { assert_eq!(view.cache_epoch().unwrap(),epoch,"step {step}: {command:?}"); }
                        let visible:Vec<_> = (0..2).filter(|&n| !closed && selected(&entries,&reach,caller,n).is_some()).collect();
                        assert_eq!(view.catalog().await.unwrap().len(),if visible.is_empty(){0}else{3},"step {step}: {command:?}");
                        let guidance = view.instructions().unwrap();
                        let expected_names:Vec<_> = visible.iter().map(|&n| NAMES[n]).collect();
                        let mut sections = vec![];
                        if !expected_names.is_empty() {
                            sections.push(format!("## MCP resource servers\n\nUse list_mcp_resources, list_mcp_resource_templates, or read_mcp_resource with one of these names as the server argument: {}.",serde_json::to_string(&expected_names).unwrap()));
                            sections.extend(visible.iter().map(|&n| format!("literal ${{value}} {{{{secret}}}} provider:{}", selected(&entries,&reach,caller,n).unwrap().id)));
                        }
                        assert_eq!(guidance,sections.join("\n\n"),"step {step}: {command:?}");
                        for (n,name) in NAMES.iter().enumerate() {
                            assert_eq!(guidance.contains(&format!("\"{name}\"")),visible.contains(&n),"step {step}: {command:?}");
                            observe(view,selected(&entries,&reach,caller,n),closed,name,false,&journal).await;
                        }
                    }
                }
            });
        }
    }
}

struct LabelProvider(String);
#[async_trait]
impl McpResourceProvider for LabelProvider {
    fn server_instructions(&self, _: &str) -> kirin_core::Result<kirin_mcp::McpServerInstructions> {
        kirin_mcp::McpServerInstructions::try_new(format!(
            "Literal ${{value}} {{{{secret}}}} 日本語 [provider:{}]",
            self.0
        ))
    }
    async fn request(
        &self,
        _: &McpResourceRequest,
        _: CancellationToken,
    ) -> kirin_core::Result<Value> {
        Ok(json!({"provider":self.0}))
    }
}

#[tokio::test]
async fn shared_upstream_parent_binding_histories() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_resource_parents.json")).unwrap();
    let scopes = [
        scope(&[]),
        scope(&["a"]),
        scope(&["b"]),
        scope(&["child"]),
        scope(&["grandchild"]),
    ];
    for case in cases {
        let registry = ScopedMcpResources::try_new(8).unwrap();
        let views: Vec<_> = scopes
            .iter()
            .map(|s| registry.view(s.clone()).unwrap())
            .collect();
        let mut registrations: Vec<Option<kirin_mcp::McpResourceRegistration>> =
            (0..5).map(|_| None).collect();
        let mut bindings: Vec<Option<kirin_mcp::McpResourceParentBinding>> =
            (0..5).map(|_| None).collect();
        for (step, command) in case["commands"].as_array().unwrap().iter().enumerate() {
            let owner = command["scope"].as_u64().unwrap_or(0) as usize;
            let parent = command["parent"].as_u64().unwrap_or(0) as usize;
            let expected_error = command["error"].as_bool().unwrap_or(false);
            let result: kirin_core::Result<()> = match command["op"].as_str().unwrap() {
                "register" => registry
                    .register(
                        scopes[owner].clone(),
                        "docs",
                        Arc::new(LabelProvider(command["id"].as_str().unwrap().into())),
                    )
                    .map(|h| registrations[owner] = Some(h)),
                "dispose" => registrations[owner].as_ref().unwrap().dispose().map(|_| ()),
                "bind" => registry
                    .bind_parent(scopes[owner].clone(), scopes[parent].clone())
                    .map(|h| bindings[owner] = Some(h)),
                "rebind" => bindings[owner]
                    .as_ref()
                    .unwrap()
                    .rebind(scopes[parent].clone())
                    .map(|_| ()),
                "drop_binding" => {
                    drop(bindings[owner].take());
                    Ok(())
                }
                "check" => {
                    prompt_snapshots::check(
                        case["name"].as_str().unwrap(),
                        &step.to_string(),
                        &views,
                    );
                    let mut selected = vec![];
                    for view in &views {
                        selected.push(match read(view).await {
                            Ok(value) => value["provider"].clone(),
                            Err(Error::Invalid(_)) => Value::Null,
                            Err(error) => panic!("unexpected provider error: {error:?}"),
                        });
                    }
                    assert_eq!(
                        json!(selected),
                        command["selected"],
                        "{}, step {step}",
                        case["name"]
                    );
                    Ok(())
                }
                _ => panic!("unknown command"),
            };
            if expected_error {
                assert!(
                    matches!(result, Err(Error::Invalid(_))),
                    "{}, step {step}",
                    case["name"]
                );
            } else {
                result.unwrap();
            }
        }
        for registration in registrations.iter().flatten() {
            registration.dispose().unwrap();
        }
        prompt_snapshots::check(case["name"].as_str().unwrap(), "disposed", &views);
    }
}
