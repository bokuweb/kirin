//! Joint adapter behavior through public host bindings and independently modeled histories.
use async_trait::async_trait;
use kirin_core::*;
use kirin_mcp::*;
use kirin_skills::*;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn parts(node: usize) -> Vec<String> {
    match node {
        0 => vec![],
        1 => vec!["a".into()],
        2 => vec!["b".into()],
        3 => vec!["child".into()],
        4 => vec!["leaf".into()],
        _ => panic!("test identity"),
    }
}
fn layer(node: usize) -> SkillLayer {
    SkillLayer::try_new(parts(node)).unwrap()
}
fn scope(node: usize) -> McpResourceScope {
    McpResourceScope::try_new(parts(node)).unwrap()
}
fn path(node: usize) -> ScopePath {
    ScopePath::try_new(parts(node)).unwrap()
}
fn skill(body: &str) -> ActiveSkill {
    ActiveSkill::try_new(ActiveSkillData {
        resource_directory: None,
        info: SkillInfo::try_new(SkillInfoData {
            display_name: None,
            name: "research".into(),
            description: body.into(),
            digest: digest(body),
            model_invocable: true,
            user_invocable: true,
        })
        .unwrap(),
        instructions: body.into(),
        allowed_tools: vec![],
        references: vec![],
    })
    .unwrap()
}
struct Provider {
    id: String,
    entered: Option<Arc<Notify>>,
    release: Option<Arc<Notify>>,
}
impl Provider {
    fn new(id: &str) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            entered: None,
            release: None,
        })
    }
    async fn gate(&self) {
        if let Some(entered) = &self.entered {
            entered.notify_one();
        }
        if let Some(release) = &self.release {
            release.notified().await;
        }
    }
    fn observation(&self) -> Result<SkillObservation> {
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                skill(&self.id).info.clone(),
                "shared".into(),
                0.0,
                Value::Null,
            )?],
            true,
        )
    }
}
impl SkillProvider for Provider {
    fn list(&self) -> Result<SkillObservation> {
        self.observation()
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        Ok(skill(&self.id))
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        Ok(self.id.clone())
    }
}
#[async_trait]
impl AsyncSkillProvider for Provider {
    async fn list(&self, _: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
        self.observation()
    }
    async fn get(
        &self,
        _: &SkillCandidate,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<ActiveSkill> {
        self.gate().await;
        Ok(skill(&self.id))
    }
    async fn reference(
        &self,
        _: &SkillCandidate,
        _: &str,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<String> {
        self.gate().await;
        Ok(self.id.clone())
    }
}
#[async_trait]
impl McpResourceProvider for Provider {
    async fn request(&self, _: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
        self.gate().await;
        Ok(json!({"provider":self.id}))
    }
}
async fn read(view: &ScopedMcpResourceView) -> Result<Value> {
    let call = ToolCall::try_call(
        "joint-call",
        "read_mcp_resource",
        json!({"server":"docs","uri":"docs://same"}),
    )
    .unwrap();
    Ok(view.execute(&call, CancellationToken::new()).await?.data())
}
enum Binding {
    Skills(SkillParentBinding),
    Mcp(McpResourceParentBinding),
    Host(ScopeParentBinding),
}
impl Binding {
    fn rebind(&self, parent: usize) -> Result<bool> {
        match self {
            Self::Skills(b) => b.rebind(layer(parent)),
            Self::Mcp(b) => b.rebind(scope(parent)),
            Self::Host(b) => b.rebind(path(parent)),
        }
    }
}

#[tokio::test]
async fn shared_joint_scope_histories() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_joint_scopes.json")).unwrap();
    for case in cases {
        let topology = ScopeTopology::try_new(16).unwrap();
        let skills = SkillLayers::try_with_topology(8, topology.clone()).unwrap();
        let mcp = ScopedMcpResources::try_with_topology(16, topology.clone()).unwrap();
        let skill_views: Vec<_> = (0..5).map(|i| skills.view(layer(i))).collect();
        let resource_views: Vec<_> = (0..5).map(|i| mcp.view(scope(i)).unwrap()).collect();
        let mut bindings = std::collections::BTreeMap::<usize, Binding>::new();
        let mut registrations = std::collections::BTreeMap::new();
        for (step, command) in case["commands"].as_array().unwrap().iter().enumerate() {
            let node = command["scope"].as_u64().unwrap_or(0) as usize;
            let parent = command["parent"].as_u64().unwrap_or(0) as usize;
            let id = command["id"].as_str().unwrap_or("");
            let before = topology.revision().unwrap();
            let result = match command["op"].as_str().unwrap() {
                "register" => {
                    let provider = Provider::new(id);
                    let s = skills
                        .register_provider(layer(node), "shared", provider.clone())
                        .unwrap();
                    let r = mcp.register(scope(node), "docs", provider).unwrap();
                    registrations.insert(id.to_string(), (s, r));
                    Ok(())
                }
                "dispose_skill" => registrations[id].0.dispose().map(|_| ()),
                "dispose_resource" => registrations[id].1.dispose().map(|_| ()),
                "bind" => {
                    let binding = match command["via"].as_str().unwrap() {
                        "skills" => skills
                            .bind_parent(layer(node), layer(parent))
                            .map(Binding::Skills),
                        "mcp" => mcp
                            .bind_parent(scope(node), scope(parent))
                            .map(Binding::Mcp),
                        "host" => topology
                            .bind_parent(path(node), path(parent))
                            .map(Binding::Host),
                        _ => panic!("test binding adapter"),
                    };
                    binding.map(|binding| {
                        bindings.insert(node, binding);
                    })
                }
                "rebind" => bindings[&node].rebind(parent).map(|_| ()),
                "drop_binding" => {
                    bindings.remove(&node);
                    Ok(())
                }
                "check" => {
                    for i in 0..5 {
                        let expected_skill = command["skills"][i].as_str();
                        let expected_resource = command["resources"][i].as_str();
                        skill_views[i].refresh().unwrap();
                        let catalog = skill_views[i].catalog();
                        assert_eq!(
                            catalog.first().map(|s| s.description.as_str()),
                            expected_skill,
                            "{step}: {command}"
                        );
                        if let Some(expected) = expected_skill {
                            assert_eq!(
                                skill_views[i].activate("research").unwrap().instructions,
                                expected
                            );
                        }
                        let catalog = resource_views[i].catalog().await.unwrap();
                        assert_eq!(
                            catalog.len(),
                            if expected_resource.is_some() { 3 } else { 0 }
                        );
                        let read = read(&resource_views[i]).await;
                        match expected_resource {
                            Some(id) => assert_eq!(read.unwrap(), json!({"provider":id})),
                            None => assert!(read.is_err()),
                        }
                    }
                    Ok(())
                }
                _ => panic!("unknown joint fixture operation"),
            };
            assert_eq!(
                result.is_err(),
                command["error"].as_bool().unwrap_or(false),
                "{} step {step}: {command}",
                case["name"]
            );
            if result.is_err() {
                assert!(matches!(&result, Err(Error::Invalid(_))));
            }
            if result.is_err() || command["noop"] == true {
                assert_eq!(
                    topology.revision().unwrap(),
                    before,
                    "rejected/no-op mutation must not publish"
                );
            }
        }
    }
}

#[tokio::test]
async fn mcp_parent_change_rejects_inflight_skill_but_retains_accepted_resource() {
    let topology = ScopeTopology::try_new(16).unwrap();
    let skills = SkillLayers::try_with_topology(8, topology.clone()).unwrap();
    let mcp = ScopedMcpResources::try_with_topology(8, topology).unwrap();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let provider = Arc::new(Provider {
        id: "first".into(),
        entered: Some(entered.clone()),
        release: Some(release.clone()),
    });
    let _s = skills
        .register_async_provider(layer(1), "shared", provider.clone())
        .unwrap();
    let r = mcp.register(scope(1), "docs", provider).unwrap();
    let _s2 = skills.register_skill(layer(2), skill("second")).unwrap();
    let _r2 = mcp
        .register(scope(2), "docs", Provider::new("second"))
        .unwrap();
    let binding = mcp.bind_parent(scope(3), scope(1)).unwrap();
    let skill_view = skills.view_in(
        layer(3),
        SkillLookup::try_new(std::env::temp_dir()).unwrap(),
    );
    let resource_view = mcp.view(scope(3)).unwrap();
    skill_view
        .refresh_async(CancellationToken::new())
        .await
        .unwrap();
    let loading = tokio::spawn({
        let view = skill_view.clone();
        async move {
            view.activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let reading = tokio::spawn({
        let view = resource_view.clone();
        async move { read(&view).await }
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    binding.rebind(scope(2)).unwrap();
    r.dispose().unwrap();
    release.notify_waiters();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), loading)
            .await
            .unwrap()
            .unwrap(),
        Err(Error::Integrity)
    ));
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), reading)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        json!({"provider":"first"})
    );
    skill_view
        .refresh_async(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        skill_view.activate("research").unwrap().instructions,
        "second"
    );
    assert_eq!(
        read(&resource_view).await.unwrap(),
        json!({"provider":"second"})
    );
    mcp.close().unwrap();
    assert!(matches!(binding.rebind(scope(1)), Err(Error::Cancelled)));
    // Closing one adapter must not erase links used by another adapter.
    skill_view.refresh().unwrap();
    assert_eq!(
        skill_view.activate("research").unwrap().instructions,
        "second"
    );
}

#[tokio::test]
async fn shared_ancestry_preserves_adapter_specific_identity_validation() {
    let topology = ScopeTopology::try_new(8).unwrap();
    let skills = SkillLayers::try_with_topology(4, topology.clone()).unwrap();
    let mcp = ScopedMcpResources::try_with_topology(8, topology).unwrap();
    let opaque = vec!["資源:bridge".into()];
    assert!(matches!(
        SkillLayer::try_new(opaque.clone()),
        Err(Error::Invalid(_))
    ));
    let opaque = McpResourceScope::try_new(opaque).unwrap();
    let _s1 = skills.register_skill(layer(1), skill("first")).unwrap();
    let _s2 = skills.register_skill(layer(2), skill("second")).unwrap();
    let _r1 = mcp
        .register(scope(1), "docs", Provider::new("first"))
        .unwrap();
    let _r2 = mcp
        .register(scope(2), "docs", Provider::new("second"))
        .unwrap();
    let local = mcp
        .register(opaque.clone(), "docs", Provider::new("bridge"))
        .unwrap();
    let _child = mcp.bind_parent(scope(3), opaque.clone()).unwrap();
    let bridge = mcp.bind_parent(opaque, scope(1)).unwrap();
    let skill_view = skills.view(layer(3));
    let resource_view = mcp.view(scope(3)).unwrap();
    skill_view.refresh().unwrap();
    assert_eq!(
        skill_view.activate("research").unwrap().instructions,
        "first"
    );
    assert_eq!(
        read(&resource_view).await.unwrap(),
        json!({"provider":"bridge"})
    );
    bridge.rebind(scope(2)).unwrap();
    skill_view.refresh().unwrap();
    assert_eq!(
        skill_view.activate("research").unwrap().instructions,
        "second"
    );
    assert_eq!(
        read(&resource_view).await.unwrap(),
        json!({"provider":"bridge"})
    );
    local.dispose().unwrap();
    assert_eq!(
        read(&resource_view).await.unwrap(),
        json!({"provider":"second"})
    );
}

#[derive(Clone, Debug)]
struct Command {
    op: u8,
    node: usize,
    parent: usize,
}
#[derive(Default, Debug)]
struct Model {
    parents: [Option<usize>; 5],
    skills: [Option<String>; 5],
    resources: [Option<String>; 5],
    epoch: u64,
}
impl Model {
    fn legal_parent(&self, node: usize, parent: usize) -> bool {
        if node == 0 {
            return false;
        }
        let mut cursor = parent;
        for _ in 0..5 {
            if cursor == node {
                return false;
            }
            if cursor == 0 {
                return true;
            }
            cursor = self.parents[cursor].unwrap_or(0);
        }
        false
    }
    fn visible<'a>(&self, node: usize, entries: &'a [Option<String>; 5]) -> Option<&'a str> {
        let mut cursor = node;
        for _ in 0..5 {
            if let Some(id) = &entries[cursor] {
                return Some(id);
            }
            if cursor == 0 {
                return None;
            }
            cursor = self.parents[cursor].unwrap_or(0);
        }
        panic!("independent model cycle")
    }
}
async fn assert_history(commands: &[Command]) {
    let topology = ScopeTopology::try_new(16).unwrap();
    let skills = SkillLayers::try_with_topology(8, topology.clone()).unwrap();
    let mcp = ScopedMcpResources::try_with_topology(16, topology.clone()).unwrap();
    let skill_views: Vec<_> = (0..5).map(|i| skills.view(layer(i))).collect();
    let resource_views: Vec<_> = (0..5).map(|i| mcp.view(scope(i)).unwrap()).collect();
    let mut bindings: [Option<Binding>; 5] = std::array::from_fn(|_| None);
    let mut skill_regs: [Option<SkillRegistration>; 5] = std::array::from_fn(|_| None);
    let mut resource_regs: [Option<McpResourceRegistration>; 5] = std::array::from_fn(|_| None);
    let mut model = Model::default();
    for (step, c) in commands.iter().enumerate() {
        let n = c.node;
        let p = c.parent;
        match c.op {
            0..=2 => {
                let allowed = model.parents[n].is_none() && model.legal_parent(n, p);
                let result = match c.op {
                    0 => skills.bind_parent(layer(n), layer(p)).map(Binding::Skills),
                    1 => mcp.bind_parent(scope(n), scope(p)).map(Binding::Mcp),
                    _ => topology.bind_parent(path(n), path(p)).map(Binding::Host),
                };
                assert_eq!(result.is_ok(), allowed, "step {step} {c:?} {model:?}");
                if !allowed {
                    assert!(
                        matches!(&result, Err(Error::Invalid(_))),
                        "step {step} {c:?}"
                    );
                }
                if let Ok(binding) = result {
                    bindings[n] = Some(binding);
                    model.parents[n] = Some(p);
                    model.epoch += 1;
                }
            }
            3 => {
                if let Some(binding) = &bindings[n] {
                    let allowed = model.legal_parent(n, p);
                    let result = binding.rebind(p);
                    assert_eq!(result.is_ok(), allowed, "step {step} {c:?} {model:?}");
                    if !allowed {
                        assert!(
                            matches!(&result, Err(Error::Invalid(_))),
                            "step {step} {c:?}"
                        );
                    }
                    if allowed {
                        let changed = model.parents[n] != Some(p);
                        assert_eq!(result.unwrap(), changed);
                        model.parents[n] = Some(p);
                        model.epoch += u64::from(changed);
                    }
                }
            }
            4 => {
                let id = format!("provider-{step}");
                let provider = Provider::new(&id);
                let result = skills.register_provider(layer(n), "shared", provider.clone());
                assert_eq!(
                    result.is_ok(),
                    model.skills[n].is_none(),
                    "step {step} {c:?}"
                );
                if model.skills[n].is_some() {
                    assert!(
                        matches!(&result, Err(Error::Invalid(_))),
                        "step {step} {c:?}"
                    );
                }
                if let Ok(reg) = result {
                    skill_regs[n] = Some(reg);
                    model.skills[n] = Some(id.clone());
                    model.epoch += 1;
                }
                let result = mcp.register(scope(n), "docs", provider);
                assert_eq!(
                    result.is_ok(),
                    model.resources[n].is_none(),
                    "step {step} {c:?}"
                );
                if model.resources[n].is_some() {
                    assert!(
                        matches!(&result, Err(Error::Invalid(_))),
                        "step {step} {c:?}"
                    );
                }
                if let Ok(reg) = result {
                    resource_regs[n] = Some(reg);
                    model.resources[n] = Some(id);
                    model.epoch += 1;
                }
            }
            5 => {
                if let Some(reg) = &skill_regs[n] {
                    let changed = model.skills[n].take().is_some();
                    assert_eq!(reg.dispose().unwrap(), changed);
                    model.epoch += u64::from(changed);
                }
            }
            6 => {
                if let Some(reg) = &resource_regs[n] {
                    let changed = model.resources[n].take().is_some();
                    assert_eq!(reg.dispose().unwrap(), changed);
                    model.epoch += u64::from(changed);
                }
            }
            7 => {
                bindings[n] = None;
            }
            _ => {}
        }
        assert_eq!(
            topology.revision().unwrap(),
            model.epoch,
            "step {step} {c:?} {model:?}"
        );
        assert_eq!(skills.revision().unwrap(), model.epoch);
        for node in 0..5 {
            assert_eq!(resource_views[node].cache_epoch().unwrap(), model.epoch);
            skill_views[node].refresh().unwrap();
            let expected = model.visible(node, &model.skills);
            let observed = skill_views[node].catalog();
            assert_eq!(
                observed.len(),
                usize::from(expected.is_some()),
                "step {step} node {node} {c:?}"
            );
            assert_eq!(
                observed.first().map(|s| s.description.as_str()),
                expected,
                "step {step} node {node} {c:?} {model:?}"
            );
            if let Some(id) = expected {
                assert_eq!(
                    skill_views[node].activate("research").unwrap().instructions,
                    id
                );
            }
            let expected = model.visible(node, &model.resources);
            assert_eq!(
                resource_views[node].catalog().await.unwrap().len(),
                if expected.is_some() { 3 } else { 0 }
            );
            let observed = read(&resource_views[node]).await;
            match expected {
                Some(id) => assert_eq!(
                    observed.unwrap(),
                    json!({"provider":id}),
                    "step {step} node {node} {c:?}"
                ),
                None => assert!(matches!(observed, Err(Error::Invalid(_)))),
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn mixed_joint_scope_histories_match_model(
        commands in prop::collection::vec(
            (0u8..9, 0usize..5, 0usize..5)
                .prop_map(|(op, node, parent)| Command { op, node, parent }),
            1..81,
        )
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
            .block_on(assert_history(&commands));
    }
}
