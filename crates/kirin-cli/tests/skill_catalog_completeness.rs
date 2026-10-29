use async_trait::async_trait;
use kirin_core::*;
use kirin_skills::*;
use kirin_store::FileStore;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct State {
    description: String,
    mode: u8, // complete, partial, failed
    model: bool,
}
struct Provider {
    state: Mutex<State>,
    lists: AtomicUsize,
    bodies: AtomicUsize,
}
fn info(state: &State) -> SkillInfo {
    SkillInfo::try_new(SkillInfoData {
        name: "research".into(),
        display_name: None,
        description: state.description.clone(),
        digest: digest(&state.description),
        model_invocable: state.model,
        user_invocable: true,
    })
    .unwrap()
}
#[async_trait]
impl AsyncSkillProvider for Provider {
    async fn list(&self, _: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
        self.lists.fetch_add(1, Ordering::SeqCst);
        let state = self.state.lock().unwrap();
        if state.mode == 2 {
            return Err(Error::Transient);
        }
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                info(&state),
                "fixture".into(),
                0.0,
                Value::Null,
            )?],
            state.mode == 0,
        )
    }
    async fn get(
        &self,
        _: &SkillCandidate,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<ActiveSkill> {
        self.bodies.fetch_add(1, Ordering::SeqCst);
        ActiveSkill::try_new(ActiveSkillData {
            info: info(&self.state.lock().unwrap()),
            instructions: "RESEARCH_BODY".into(),
            resource_directory: None,
            allowed_tools: vec![],
            references: vec![],
        })
    }
    async fn reference(
        &self,
        _: &SkillCandidate,
        _: &str,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<String> {
        panic!("metadata refresh must never read references")
    }
}
struct Tools(AtomicBool);
#[async_trait]
impl Toolbox for Tools {
    fn control_visible(&self, control: HarnessControl) -> bool {
        control != HarnessControl::ActivateSkill || self.0.load(Ordering::SeqCst)
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        unreachable!()
    }
}
#[derive(Default)]
struct ModelLog(Mutex<Vec<ModelRequest>>, AtomicBool);
#[async_trait]
impl Model for ModelLog {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.0.lock().unwrap().push(request);
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            calls: if self.1.swap(false, Ordering::SeqCst) {
                vec![ToolCall::try_call(
                    "activate-research",
                    "activate_skill",
                    json!({"name":"research"}),
                )?]
            } else {
                vec![]
            },
            ..Default::default()
        })
    }
}
struct Rig {
    root: tempfile::TempDir,
    provider: Arc<Provider>,
    registration: SkillRegistration,
    view: SkillView,
    tools: Tools,
    model: ModelLog,
}
fn fixture() -> Rig {
    let layers = SkillLayers::try_new(0).unwrap();
    let provider = Arc::new(Provider {
        state: Mutex::new(State {
            description: "Research".into(),
            mode: 0,
            model: true,
        }),
        lists: AtomicUsize::new(0),
        bodies: AtomicUsize::new(0),
    });
    let registration = layers
        .register_async_provider(SkillLayer::default(), "fixture", provider.clone())
        .unwrap();
    let lookup = SkillLookup::try_new(std::env::temp_dir().join("kirin-completeness")).unwrap();
    Rig {
        root: tempfile::tempdir().unwrap(),
        provider,
        registration,
        view: layers.view_in(SkillLayer::default(), lookup),
        tools: Tools(AtomicBool::new(true)),
        model: ModelLog::default(),
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "host".into(),
        tenant: "team".into(),
        session: "completeness".into(),
    })
    .unwrap()
}
fn catalogs(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .filter_map(|message| match message.as_ref() {
            MessageData::SkillCatalog { catalog } => Some(serde_json::to_value(catalog).unwrap()),
            _ => None,
        })
        .collect()
}
impl Rig {
    fn set(&self, description: &str, mode: u8, model: bool) {
        *self.provider.state.lock().unwrap() = State {
            description: description.into(),
            mode,
            model,
        };
        assert!(self.registration.invalidate().unwrap());
    }
    async fn invoke(&self, resume: bool, selected: bool) -> Result<RunResult> {
        self.invoke_with_source(resume, selected, &self.view).await
    }
    async fn invoke_with_source(
        &self,
        resume: bool,
        selected: bool,
        source: &dyn SkillSource,
    ) -> Result<RunResult> {
        let mut input =
            json!({"scope":scope(),"skills":if selected {vec!["research"]}else{vec![]}});
        if !resume {
            input["prompt"] = json!("hello");
        }
        self.invoke_input(input, source).await
    }
    async fn invoke_input(&self, input: Value, source: &dyn SkillSource) -> Result<RunResult> {
        let store = FileStore::try_new(self.root.path()).unwrap();
        Engine::try_new(EngineOptions {
            model: &self.model,
            tools: &self.tools,
            store: &store,
            skills: Some(source),
            events: &NoEvents,
            budget: Budget::try_new(BudgetData {
                history_messages: 128,
                ..Default::default()
            })
            .unwrap(),
            system: "Help".into(),
        })
        .unwrap()
        .run(
            serde_json::from_value(input).map_err(|_| Error::Invalid("run input".into()))?,
            CancellationToken::new(),
        )
        .await
    }
    async fn load(&self) -> Option<Checkpoint> {
        FileStore::try_new(self.root.path())
            .unwrap()
            .load(&scope().key().unwrap())
            .await
            .unwrap()
    }
    async fn prune(&self) {
        if let Some(cp) = self.load().await {
            let mut data = cp.to_data();
            compact_messages(&mut data.messages, 1, "Retained summary");
            FileStore::try_new(self.root.path())
                .unwrap()
                .save(
                    &scope().key().unwrap(),
                    cp.revision,
                    &Checkpoint::try_new(data).unwrap(),
                )
                .await
                .unwrap();
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn inline_shell_wrapper_preserves_catalog_and_rejects_unavailable_candidates() {
    use kirin_skill_shell::{InlineShellOptions, InlineShellOptionsData, InlineShellSource};
    let rig = fixture();
    let source = InlineShellSource::try_new(
        Arc::new(rig.view.clone()),
        InlineShellOptions::try_new(InlineShellOptionsData {
            trusted_roots: vec![rig.root.path().to_owned()],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    rig.invoke_with_source(false, false, &source).await.unwrap();
    let original = catalogs(&rig.load().await.unwrap().messages);
    for mode in [2] {
        rig.set("Changed", mode, true);
        rig.invoke_with_source(false, false, &source).await.unwrap();
        let before = rig.load().await.unwrap();
        assert_eq!(catalogs(&before.messages), original);
        let calls = rig.model.0.lock().unwrap().len();
        assert!(matches!(
            rig.invoke_with_source(false, true, &source).await,
            Err(Error::Invalid(_))
        ));
        assert_eq!(rig.load().await.unwrap(), before);
        assert_eq!(rig.model.0.lock().unwrap().len(), calls);
    }
    rig.set("Recovered", 0, true);
    rig.invoke_with_source(false, false, &source).await.unwrap();
    let cp = rig.load().await.unwrap();
    let mut expected = original;
    expected.push(json!({"entries":[{"name":"research","description":"Recovered"}],"update":true}));
    assert_eq!(catalogs(&cp.messages), expected);
    assert_eq!(rig.provider.bodies.load(Ordering::SeqCst), 0);
    assert!(cp.active_skills.is_empty());
}

#[tokio::test]
async fn shared_incomplete_catalog_histories_preserve_durable_publication() {
    let fixture_data: Value = serde_json::from_str(include_str!(
        "../../kirin-core/tests/fixtures/deepseek_skill_catalog_completeness.json"
    ))
    .unwrap();
    assert_eq!(
        fixture_data["reference_commit"],
        "687f282e8625c6b8d11ff58211a90524be2e4317"
    );
    for history in fixture_data["histories"].as_array().unwrap() {
        let rig = fixture();
        let (mut expected, mut published, mut turns) = (vec![], false, 0);
        for (index, action) in history["actions"].as_array().unwrap().iter().enumerate() {
            let label = format!("{} action {index}", history["name"]);
            match action["op"].as_str().unwrap() {
                "set" => rig.set(
                    action["description"].as_str().unwrap(),
                    match action["mode"].as_str().unwrap() {
                        "complete" => 0,
                        "partial" => 1,
                        "failed" => 2,
                        _ => unreachable!(),
                    },
                    action["model"].as_bool().unwrap(),
                ),
                "visibility" => rig
                    .tools
                    .0
                    .store(action["enabled"].as_bool().unwrap(), Ordering::SeqCst),
                "prune" => {
                    rig.prune().await;
                    expected.clear();
                }
                "restore" => {
                    if let Some(cp) = rig.load().await {
                        assert_eq!(
                            serde_json::from_value::<Checkpoint>(
                                serde_json::to_value(&cp).unwrap()
                            )
                            .unwrap(),
                            cp
                        );
                    }
                }
                "step" => {
                    let before = rig.provider.lists.load(Ordering::SeqCst);
                    rig.invoke(false, false)
                        .await
                        .unwrap_or_else(|error| panic!("{label}: {error:?}"));
                    if !action["expected"].is_null() {
                        expected.push(action["expected"].clone());
                        published = true;
                    }
                    turns += 1;
                    if !rig.tools.0.load(Ordering::SeqCst) {
                        assert_eq!(rig.provider.lists.load(Ordering::SeqCst), before, "{label}");
                    }
                    let requests = rig.model.0.lock().unwrap();
                    assert_eq!(requests.len(), turns as usize, "{label}");
                    assert_eq!(
                        catalogs(&requests.last().unwrap().messages),
                        expected,
                        "{label}"
                    );
                    assert!(!requests.last().unwrap().system.contains("RESEARCH_BODY"));
                }
                op => panic!("unknown operation {op}"),
            }
            let cp = rig.load().await;
            assert_eq!(cp.is_some(), turns > 0, "{label}");
            if let Some(cp) = cp {
                assert_eq!(cp.turn, turns, "{label}");
                assert_eq!(cp.skill_catalog_published, published, "{label}");
                assert_eq!(catalogs(&cp.messages), expected, "{label}");
                assert!(cp.active_skills.is_empty());
            }
            assert_eq!(rig.provider.bodies.load(Ordering::SeqCst), 0, "{label}");
        }
    }
}

#[tokio::test]
async fn incomplete_catalog_does_not_relax_explicit_or_retained_skill_validation() {
    let rig = fixture();
    rig.set("Research", 2, true);
    assert!(matches!(
        rig.invoke(false, true).await,
        Err(Error::Invalid(_))
    ));
    assert!(rig.load().await.is_none());
    assert!(rig.model.0.lock().unwrap().is_empty());
    assert_eq!(rig.provider.bodies.load(Ordering::SeqCst), 0);

    rig.set("Research", 0, true);
    rig.invoke(false, true).await.unwrap();
    let before = rig.load().await.unwrap();
    let calls = rig.model.0.lock().unwrap().len();
    for mode in [1, 2] {
        rig.set("Changed", mode, false);
        assert!(matches!(
            rig.invoke(false, false).await,
            Err(Error::Invalid(_))
        ));
        assert_eq!(rig.load().await.unwrap(), before);
        assert_eq!(rig.model.0.lock().unwrap().len(), calls);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn inline_shell_wrapper_loads_partial_candidates_without_catalog_publication() {
    use kirin_skill_shell::{InlineShellOptions, InlineShellOptionsData, InlineShellSource};
    let rig = fixture();
    let source = InlineShellSource::try_new(
        Arc::new(rig.view.clone()),
        InlineShellOptions::try_new(InlineShellOptionsData {
            trusted_roots: vec![rig.root.path().to_owned()],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    rig.set("Partial", 1, true);
    rig.invoke_with_source(false, true, &source).await.unwrap();
    rig.invoke_with_source(true, false, &source).await.unwrap();
    let cp = rig.load().await.unwrap();
    assert!(catalogs(&cp.messages).is_empty());
    assert!(!cp.skill_catalog_published);
    assert!(cp.active_skills.contains_key("research"));
    assert!(
        rig.model
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.system.contains("RESEARCH_BODY"))
    );
}

#[tokio::test]
async fn partial_candidates_can_activate_and_resume_without_publishing_a_partial_catalog() {
    let rig = fixture();
    rig.invoke(false, false).await.unwrap();
    let published = catalogs(&rig.load().await.unwrap().messages);
    rig.set("Partial research", 1, true);
    rig.invoke(false, true).await.unwrap();
    let cp = rig.load().await.unwrap();
    assert_eq!(catalogs(&cp.messages), published);
    assert!(cp.active_skills.contains_key("research"));
    assert!(
        rig.model
            .0
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .system
            .contains("RESEARCH_BODY")
    );
    rig.invoke(true, false).await.unwrap();
    let before = rig.load().await.unwrap();
    assert_eq!(catalogs(&before.messages), published);
    let calls = rig.model.0.lock().unwrap().len();
    let bodies = rig.provider.bodies.load(Ordering::SeqCst);
    rig.set("Partial research", 2, true);
    assert!(rig.invoke(false, false).await.is_err());
    assert_eq!(rig.load().await.unwrap(), before);
    assert_eq!(rig.model.0.lock().unwrap().len(), calls);
    assert_eq!(rig.provider.bodies.load(Ordering::SeqCst), bodies);
}

#[tokio::test]
async fn partial_model_activation_persists_origin_and_rechecks_revoked_policy_on_resume() {
    for (mode, allowed) in [(1, true), (1, false), (2, true)] {
        let rig = fixture();
        rig.set("Partial model research", mode, allowed);
        rig.model.1.store(true, Ordering::SeqCst);
        rig.invoke(false, false).await.unwrap();
        let cp = rig.load().await.unwrap();
        assert!(catalogs(&cp.messages).is_empty());
        assert!(!cp.skill_catalog_published);
        let activated = mode == 1 && allowed;
        assert_eq!(cp.active_skills.contains_key("research"), activated);
        let result = cp
            .messages
            .iter()
            .find_map(|message| match message.as_ref() {
                MessageData::Tool {
                    call_id, result, ..
                } if call_id == "activate-research" => Some(result),
                _ => None,
            })
            .unwrap();
        assert_eq!(result.is_error, !activated);
        {
            let requests = rig.model.0.lock().unwrap();
            assert_eq!(requests.len(), 2);
            assert!(!requests[0].system.contains("RESEARCH_BODY"));
            assert_eq!(requests[1].system.contains("RESEARCH_BODY"), activated);
        }
        if !activated {
            assert_eq!(rig.provider.bodies.load(Ordering::SeqCst), 0);
            continue;
        }
        assert_eq!(cp.skill_origins.get("research"), Some(&SkillOrigin::Model));
        rig.invoke(true, false).await.unwrap();
        let before = rig.load().await.unwrap();
        assert!(catalogs(&before.messages).is_empty());
        let calls = rig.model.0.lock().unwrap().len();
        let bodies = rig.provider.bodies.load(Ordering::SeqCst);
        rig.set("Partial model research", 1, false);
        assert!(matches!(
            rig.invoke(true, false).await,
            Err(Error::Invalid(_))
        ));
        assert_eq!(rig.load().await.unwrap(), before);
        assert_eq!(rig.model.0.lock().unwrap().len(), calls);
        assert_eq!(rig.provider.bodies.load(Ordering::SeqCst), bodies);
    }
}

#[derive(Debug, Clone)]
enum Operation {
    Set {
        mode: u8,
        description: u8,
        model: bool,
    },
    Visibility(bool),
    Run {
        resume: bool,
    },
    Prune,
    Stale,
}
proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::Direct(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/skill_catalog_completeness.proptest-regressions")
        ))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn incomplete_catalog_histories_match_independent_model(operations in prop::collection::vec(prop_oneof![
        4 => (0u8..3, 0u8..3, any::<bool>()).prop_map(|(mode,description,model)|Operation::Set{mode,description,model}),
        2 => any::<bool>().prop_map(Operation::Visibility),
        7 => any::<bool>().prop_map(|resume|Operation::Run{resume}),
        1 => Just(Operation::Prune), 1 => Just(Operation::Stale),
    ],1..24)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let rig = fixture();
            let (mut mode,mut description,mut offered,mut visible)=(0u8,"Research",true,true);
            let (mut published,mut turns)=(false,0u64);
            let mut expected:Vec<Value>=vec![];
            for (index,op) in operations.iter().enumerate() {
                let before=rig.load().await;
                let calls=rig.model.0.lock().unwrap().len();
                let reads=rig.provider.lists.load(Ordering::SeqCst);
                match *op {
                    Operation::Set{mode:next,description:next_description,model}=>{
                        mode=next; description=["First","Second","Third"][next_description as usize];offered=model;
                        rig.set(description,mode,offered);
                    }
                    Operation::Visibility(next)=>{visible=next;rig.tools.0.store(next,Ordering::SeqCst);}
                    Operation::Run{resume}=>{
                        let result=rig.invoke(resume,false).await;
                        if resume && turns==0 {
                            prop_assert!(matches!(result,Err(Error::Invalid(_))),"step {} {:?}: {:?}",index,op,result);
                            prop_assert_eq!(rig.load().await,before.clone());
                            prop_assert_eq!(rig.model.0.lock().unwrap().len(),calls);
                        } else {
                            prop_assert!(result.is_ok(),"step {} {:?}: {:?}",index,op,result);
                            if !visible || mode==0 {
                                let entries=if visible && offered {json!([{"name":"research","description":description}])}else{json!([])};
                                if (published||entries!=json!([])) && expected.last().is_none_or(|old|old["entries"]!=entries) {
                                    expected.push(json!({"entries":entries,"update":published}));published=true;
                                }
                            }
                            turns+=1;
                            let requests=rig.model.0.lock().unwrap();
                            prop_assert_eq!(requests.len(),calls+1);
                            let request=requests.last().unwrap();
                            prop_assert_eq!(catalogs(&request.messages),expected.clone(),"step {} {:?}",index,op);
                            prop_assert_eq!(request.tools.iter().any(|tool|tool.name=="activate_skill"),visible);
                            prop_assert!(!request.system.contains("RESEARCH_BODY"));
                        }
                        if !visible {prop_assert_eq!(rig.provider.lists.load(Ordering::SeqCst),reads);}
                    }
                    Operation::Prune=>{rig.prune().await;expected.clear();}
                    Operation::Stale=>if let Some(cp)=&before {
                        let store=FileStore::try_new(rig.root.path()).unwrap();
                        prop_assert!(matches!(store.save(&scope().key().unwrap(),cp.revision-1,cp).await,Err(Error::Conflict)));
                        prop_assert_eq!(rig.load().await,before.clone());
                    },
                }
                // A fresh FileStore and validated checkpoint deserialization after every operation.
                let cp=rig.load().await;
                prop_assert_eq!(cp.is_some(),turns>0);
                if let Some(cp)=cp {
                    prop_assert_eq!(cp.turn,turns,"step {} {:?}",index,op);
                    prop_assert_eq!(cp.skill_catalog_published,published);
                    prop_assert_eq!(catalogs(&cp.messages),expected.clone(),"step {} {:?}",index,op);
                    prop_assert!(cp.active_skills.is_empty());
                }
                prop_assert_eq!(rig.provider.bodies.load(Ordering::SeqCst),0);
            }
            Ok(())
        })?;
    }
}

#[derive(Debug, Clone)]
enum SelectionOperation {
    Set {
        mode: u8,
        description: u8,
        model: bool,
    },
    Run {
        selected: bool,
        deactivate: bool,
        resume: bool,
    },
    Prune,
    Stale,
}
proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::Direct(
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/skill_catalog_completeness.proptest-regressions")
        ))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn partial_selection_histories_match_independent_model(operations in prop::collection::vec(prop_oneof![
        5 => (0u8..3, 0u8..3, any::<bool>()).prop_map(|(mode,description,model)|SelectionOperation::Set{mode,description,model}),
        8 => (any::<bool>(),any::<bool>(),any::<bool>()).prop_map(|(selected,deactivate,resume)|SelectionOperation::Run{selected,deactivate,resume}),
        1 => Just(SelectionOperation::Prune), 1 => Just(SelectionOperation::Stale),
    ],1..25)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let rig=fixture();
            let (mut mode,mut description,mut model)=(0u8,"Research",true);
            let mut active:Option<&str>=None;
            let (mut turns,mut published)=(0u64,false);
            let mut expected=Vec::<Value>::new();
            for (index,op) in operations.iter().enumerate() {
                let before=rig.load().await;
                let calls=rig.model.0.lock().unwrap().len();
                match *op {
                    SelectionOperation::Set{mode:m,description:d,model:b}=>{
                        mode=m;description=["Research","Changed","Other"][usize::from(d)];model=b;
                        rig.set(description,mode,model);
                    }
                    SelectionOperation::Run{selected,deactivate,resume}=>{
                        let mut input=json!({"scope":scope(),
                            "skills":if selected {vec!["research"]}else{vec![]},
                            "deactivate_skills":if deactivate {vec!["research"]}else{vec![]}});
                        if !resume {input["prompt"]=json!("hello");}
                        // The oracle stores only the active package's independent version label.
                        let retained=if deactivate {None}else{active};
                        let requires_candidate=selected||retained.is_some();
                        let rejected=(resume&&turns==0)||(selected&&deactivate)||(requires_candidate&&mode==2)
                            ||(!selected&&retained.is_some_and(|old|old!=description));
                        let result=rig.invoke_input(input,&rig.view).await;
                        if rejected {
                            prop_assert!(matches!(result,Err(Error::Invalid(_))),"step {} {:?}: {:?}",index,op,result);
                            prop_assert_eq!(rig.load().await,before.clone(),"step {} {:?}",index,op);
                            prop_assert_eq!(rig.model.0.lock().unwrap().len(),calls);
                        } else {
                            prop_assert!(result.is_ok(),"step {} {:?}: {:?}",index,op,result);
                            turns+=1;
                            active=if selected {Some(description)}else{retained};
                            if mode==0 {
                                let entries=if model {json!([{"name":"research","description":description}])}else{json!([])};
                                if (published||entries!=json!([])) && expected.last().is_none_or(|old|old["entries"]!=entries) {
                                    expected.push(json!({"entries":entries,"update":published}));published=true;
                                }
                            }
                            let requests=rig.model.0.lock().unwrap();
                            prop_assert_eq!(requests.len(),calls+1);
                            prop_assert_eq!(requests.last().unwrap().system.contains("RESEARCH_BODY"),active.is_some());
                        }
                    }
                    SelectionOperation::Prune=>{rig.prune().await;expected.clear();}
                    SelectionOperation::Stale=>if let Some(cp)=&before {
                        let store=FileStore::try_new(rig.root.path()).unwrap();
                        prop_assert!(matches!(store.save(&scope().key().unwrap(),cp.revision-1,cp).await,Err(Error::Conflict)));
                    },
                }
                // Every operation reopens the real FileStore and decodes a validated checkpoint.
                let cp=rig.load().await;
                prop_assert_eq!(cp.is_some(),turns>0,"step {} {:?}",index,op);
                if let Some(cp)=cp {
                    prop_assert_eq!(cp.turn,turns,"step {} {:?}",index,op);
                    prop_assert_eq!(cp.skill_catalog_published,published);
                    prop_assert_eq!(catalogs(&cp.messages),expected.clone(),"step {} {:?}",index,op);
                    prop_assert_eq!(cp.active_skills.len(),usize::from(active.is_some()));
                    if let Some(version)=active {
                        prop_assert_eq!(cp.active_skills.get("research"),Some(&digest(version)));
                        prop_assert_eq!(cp.skill_origins.get("research"),Some(&SkillOrigin::User));
                    }
                }
            }
            Ok(())
        })?;
    }
}

#[tokio::test]
async fn partial_user_gestures_and_commands_use_current_candidates() {
    for command in [false, true] {
        let rig = fixture();
        rig.set("Partial command", 1, true);
        let input = if command {
            json!({"scope":scope(),"skill_command":"/research"})
        } else {
            json!({"scope":scope(),"prompt":"Use /research now", "invoke_skill_gestures":true})
        };
        rig.invoke_input(input, &rig.view).await.unwrap();
        let cp = rig.load().await.unwrap();
        assert!(cp.active_skills.contains_key("research"));
        assert!(!cp.skill_catalog_published);
        assert!(catalogs(&cp.messages).is_empty());
    }
}
