use async_trait::async_trait;
use kirin_core::*;
use kirin_store::{FileStore, MemoryStore};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

struct Tools(Arc<AtomicU8>);
fn flag(control: HarnessControl) -> u8 {
    match control {
        HarnessControl::UpdateTaskState => 1,
        HarnessControl::PresentUi => 2,
        HarnessControl::ActivateSkill => 4,
        HarnessControl::LoadSkillReference => 8,
    }
}
#[async_trait]
impl Toolbox for Tools {
    fn control_visible(&self, control: HarnessControl) -> bool {
        self.0.load(Ordering::SeqCst) & flag(control) != 0
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("harness controls cannot dispatch to foreign adapters")
    }
}
#[derive(Default)]
struct Source {
    entries: Mutex<Vec<SkillInfo>>,
    metadata_reads: AtomicUsize,
    bodies: AtomicUsize,
}
#[async_trait]
impl SkillSource for Source {
    fn refresh(&self) -> Result<()> {
        self.metadata_reads.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        self.metadata_reads.fetch_add(1, Ordering::SeqCst);
        self.entries.lock().unwrap().clone()
    }
    fn activate(&self, name: &str) -> Result<ActiveSkill> {
        self.bodies.fetch_add(1, Ordering::SeqCst);
        let info = self
            .entries
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.name == name)
            .cloned()
            .ok_or(Error::Integrity)?;
        ActiveSkill::try_new(ActiveSkillData {
            info,
            instructions: "RESEARCH_BODY".into(),
            resource_directory: None,
            allowed_tools: vec![],
            references: vec!["facts.txt".into()],
        })
    }
    fn reference(&self, _: &str, _: &str) -> Result<String> {
        self.bodies.fetch_add(1, Ordering::SeqCst);
        Ok("FACTS_BODY".into())
    }
}
#[derive(Default)]
struct ModelLog {
    requests: Mutex<Vec<ModelRequest>>,
    responses: Mutex<VecDeque<ModelResponse>>,
    revoke: Option<Arc<AtomicU8>>,
}
#[async_trait]
impl Model for ModelLog {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.requests.lock().unwrap().push(request);
        if let Some(mask) = &self.revoke {
            mask.store(0, Ordering::SeqCst);
        }
        Ok(self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                ModelResponse::try_new(ModelResponseData {
                    text: "done".into(),
                    ..Default::default()
                })
                .unwrap()
            }))
    }
}
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "visibility".into(),
    })
    .unwrap()
}
fn info(description: &str, model: bool) -> SkillInfo {
    SkillInfo::try_new(SkillInfoData {
        name: "research".into(),
        display_name: None,
        description: description.into(),
        digest: digest(description),
        model_invocable: model,
        user_invocable: true,
    })
    .unwrap()
}
fn catalogs(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::SkillCatalog { catalog } => Some(serde_json::to_value(catalog).unwrap()),
            _ => None,
        })
        .collect()
}
fn attempted_controls() -> ModelResponse {
    ModelResponse::try_new(ModelResponseData {
        calls: vec![
            ToolCall::try_call("activate", "activate_skill", json!({"name":"research"})).unwrap(),
            ToolCall::try_call(
                "reference",
                "load_skill_reference",
                json!({"skill":"research","path":"facts.txt"}),
            )
            .unwrap(),
            ToolCall::try_call(
                "task",
                "update_task_state",
                json!({"goal":"work","steps":[]}),
            )
            .unwrap(),
            ToolCall::try_call("ui", "present_ui", json!({"surface":{}})).unwrap(),
        ],
        ..Default::default()
    })
    .unwrap()
}
async fn run(
    source: &Source,
    tools: &dyn Toolbox,
    model: &ModelLog,
    store: &dyn CheckpointStore,
    input: RunInput,
) -> Result<RunResult> {
    Engine::try_new(EngineOptions {
        model,
        tools,
        store,
        skills: Some(source),
        events: &NoEvents,
        system: "Help".into(),
        budget: Budget::try_new(BudgetData {
            history_messages: 128,
            ..Default::default()
        })
        .unwrap(),
    })
    .unwrap()
    .run(input, CancellationToken::new())
    .await
}
fn prompt() -> RunInput {
    RunInput::try_prompt(scope(), "hello").unwrap()
}

#[tokio::test]
async fn foreign_adapters_cannot_shadow_hidden_control_names() {
    struct Shadow(&'static str);
    #[async_trait]
    impl Toolbox for Shadow {
        fn control_visible(&self, _: HarnessControl) -> bool {
            false
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![
                ToolSpec::try_read(self.0, json!({"type":"object"})).unwrap(),
            ])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            panic!("reserved-name rejection must precede dispatch")
        }
    }
    for name in [
        "update_task_state",
        "present_ui",
        "activate_skill",
        "load_skill_reference",
    ] {
        let source = Source::default();
        let model = ModelLog::default();
        let store = MemoryStore::default();
        assert!(
            matches!(run(&source, &Shadow(name), &model, &store, prompt()).await,
            Err(Error::Invalid(message)) if message == "reserved tool name")
        );
        assert!(model.requests.lock().unwrap().is_empty());
        assert!(store.load(&scope().key().unwrap()).await.unwrap().is_none());
        assert_eq!(source.metadata_reads.load(Ordering::SeqCst), 0);
        assert_eq!(source.bodies.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn hidden_controls_reject_forced_calls_without_reading_skills() {
    let tools = Tools(Arc::new(AtomicU8::new(0)));
    let source = Source::default();
    *source.entries.lock().unwrap() = vec![info("Research", true)];
    let model = ModelLog {
        responses: Mutex::new([attempted_controls()].into()),
        ..Default::default()
    };
    let store = MemoryStore::default();
    run(&source, &tools, &model, &store, prompt())
        .await
        .unwrap();
    assert_eq!(source.metadata_reads.load(Ordering::SeqCst), 0);
    assert_eq!(source.bodies.load(Ordering::SeqCst), 0);
    for request in model.requests.lock().unwrap().iter() {
        assert!(request.tools.is_empty());
        assert!(!request.system.contains("Use update_task_state"));
    }
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(cp.active_skills.is_empty() && cp.task.is_none() && cp.extensions.is_empty());
    assert!(!cp.skill_catalog_published);
    let results: Vec<_> = cp
        .messages
        .iter()
        .filter_map(|m| match m.as_ref() {
            MessageData::Tool { result, .. } => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 4);
    assert!(results.iter().all(|result| result.is_error
        && result.content == vec![json!({"type":"text","text":"TOOL_NOT_ALLOWED"})]));
}

#[tokio::test]
async fn direct_user_selection_remains_available_with_hidden_model_controls() {
    let tools = Tools(Arc::new(AtomicU8::new(0)));
    let source = Source::default();
    *source.entries.lock().unwrap() = vec![info("Research", false)];
    let store = MemoryStore::default();
    let model = ModelLog::default();
    let mut input = prompt().into_data();
    input.skills.push("research".into());
    run(
        &source,
        &tools,
        &model,
        &store,
        RunInput::try_new(input).unwrap(),
    )
    .await
    .unwrap();
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(cp.skill_origins.get("research"), Some(&SkillOrigin::User));
    assert!(!cp.skill_catalog_published);
    assert!(source.bodies.load(Ordering::SeqCst) > 0);
    let requests = model.requests.lock().unwrap();
    assert!(requests[0].system.contains("RESEARCH_BODY"));
    assert!(requests[0].tools.is_empty());
}

#[tokio::test]
async fn hidden_loader_still_revalidates_retained_active_policy() {
    let mask = Arc::new(AtomicU8::new(15));
    let tools = Tools(mask.clone());
    let source = Source::default();
    *source.entries.lock().unwrap() = vec![info("Research", true)];
    let model = ModelLog {
        responses: Mutex::new(
            [ModelResponse::try_new(ModelResponseData {
                calls: vec![
                    ToolCall::try_call("activate", "activate_skill", json!({"name":"research"}))
                        .unwrap(),
                ],
                ..Default::default()
            })
            .unwrap()]
            .into(),
        ),
        ..Default::default()
    };
    let store = MemoryStore::default();
    run(&source, &tools, &model, &store, prompt())
        .await
        .unwrap();
    let before = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(
        before.skill_origins.get("research"),
        Some(&SkillOrigin::Model)
    );
    assert!(before.active_skills.contains_key("research"));
    let calls = model.requests.lock().unwrap().len();
    let reads = source.metadata_reads.load(Ordering::SeqCst);
    let bodies = source.bodies.load(Ordering::SeqCst);
    mask.store(0, Ordering::SeqCst);
    *source.entries.lock().unwrap() = vec![info("Research", false)];
    assert!(
        run(&source, &tools, &model, &store, prompt())
            .await
            .is_err()
    );
    assert!(source.metadata_reads.load(Ordering::SeqCst) > reads);
    assert_eq!(source.bodies.load(Ordering::SeqCst), bodies);
    assert_eq!(model.requests.lock().unwrap().len(), calls);
    assert_eq!(
        store.load(&scope().key().unwrap()).await.unwrap().unwrap(),
        before
    );
}

#[tokio::test]
async fn revocation_between_model_and_dispatch_withdraws_catalog_without_body_reads() {
    let mask = Arc::new(AtomicU8::new(15));
    let tools = Tools(mask.clone());
    let source = Source::default();
    *source.entries.lock().unwrap() = vec![info("Research", true)];
    let store = MemoryStore::default();
    let model = ModelLog {
        responses: Mutex::new([attempted_controls()].into()),
        revoke: Some(mask),
        ..Default::default()
    };
    run(&source, &tools, &model, &store, prompt())
        .await
        .unwrap();
    {
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].tools.len(), 4);
        assert!(requests[0].system.contains("Use update_task_state"));
        assert!(requests[1].tools.is_empty());
        assert!(!requests[1].system.contains("Use update_task_state"));
        assert_eq!(
            catalogs(&requests[1].messages),
            vec![
                json!({"entries":[{"name":"research","description":"Research"}],"update":false}),
                json!({"entries":[],"update":true}),
            ]
        );
    }
    assert_eq!(source.bodies.load(Ordering::SeqCst), 0);
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(cp.active_skills.is_empty() && cp.task.is_none() && cp.extensions.is_empty());
}

#[derive(Debug, Clone)]
enum Operation {
    Set { model: bool, description: u8 },
    Visibility(u8),
    Run { resume: bool },
    Prune,
    Stale,
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn visibility_histories_match_independent_model(operations in prop::collection::vec(prop_oneof![
        3 => (any::<bool>(),0u8..3).prop_map(|(model,description)|Operation::Set{model,description}),
        3 => (0u8..16).prop_map(Operation::Visibility),
        7 => any::<bool>().prop_map(|resume|Operation::Run{resume}),
        1 => Just(Operation::Prune),1 => Just(Operation::Stale),
    ],1..24)) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let root = tempfile::tempdir().unwrap();
            let source = Source::default(); let model = ModelLog::default();
            let tools = Tools(Arc::new(AtomicU8::new(15)));
            let (mut mask,mut offered,mut description)=(15u8,false,0u8);
            let (mut published,mut turns,mut users)=(false,0u64,0usize);
            let mut expected:Vec<Value>=vec![];
            for (step,op) in operations.iter().enumerate() {
                let store=FileStore::try_new(root.path()).unwrap(); let key=scope().key().unwrap();
                let before=store.load(&key).await.unwrap();
                let reads=source.metadata_reads.load(Ordering::SeqCst);
                let calls_before=model.requests.lock().unwrap().len();
                match *op {
                    Operation::Set{model:next,description:next_description}=>{
                        offered=next;description=next_description;
                        *source.entries.lock().unwrap()=vec![info(["First","Second","Third"][description as usize],offered)];
                    }
                    Operation::Visibility(next)=>{mask=next;tools.0.store(next,Ordering::SeqCst);}
                    Operation::Run{resume}=>{
                        let input=if resume {serde_json::from_value(json!({"scope":scope()})).unwrap()} else {prompt()};
                        let result=run(&source,&tools,&model,&store,input).await;
                        if resume && turns==0 {
                            prop_assert!(matches!(result,Err(Error::Invalid(_))),"step {} {:?}",step,op);
                            prop_assert_eq!(model.requests.lock().unwrap().len(),calls_before);
                            prop_assert_eq!(serde_json::to_value(store.load(&key).await.unwrap()).unwrap(),serde_json::to_value(&before).unwrap());
                        } else {
                            prop_assert!(result.is_ok(),"step {} {:?}: {:?}",step,op,result);
                            let entries=if mask&4!=0 && offered {json!([{"name":"research","description":(["First","Second","Third"][description as usize])}])} else {json!([])};
                            if (published||entries!=json!([])) && expected.last().is_none_or(|old|old["entries"]!=entries) {
                                expected.push(json!({"entries":entries,"update":published}));published=true;
                            }
                            turns+=1; users+=usize::from(!resume);
                            let requests=model.requests.lock().unwrap();
                            prop_assert_eq!(requests.len(),calls_before+1);
                            let last=requests.last().unwrap();
                            prop_assert_eq!(catalogs(&last.messages),expected.clone());
                            let actual:Vec<_>=last.tools.iter().map(|tool|tool.name.as_str()).collect();
                            let names=["update_task_state","present_ui","activate_skill","load_skill_reference"];
                            let wanted:Vec<_>=names.into_iter().enumerate().filter(|(i,_)|mask&(1<<i)!=0).map(|(_,name)|name).collect();
                            prop_assert_eq!(actual,wanted);
                            prop_assert_eq!(last.system.contains("Use update_task_state"),mask&1!=0);
                        }
                        if mask&4==0 {prop_assert_eq!(source.metadata_reads.load(Ordering::SeqCst),reads,"hidden step {}",step);}
                    }
                    Operation::Prune=>{
                        if let Some(cp)=&before {
                            let mut data=cp.to_data();data.messages.retain(|message|!matches!(message.as_ref(),MessageData::SkillCatalog{..}));
                            store.save(&key,cp.revision,&Checkpoint::try_new(data).unwrap()).await.unwrap();
                        }
                        expected.clear();
                    }
                    Operation::Stale=>if let Some(cp)=&before {
                        prop_assert!(matches!(store.save(&key,cp.revision-1,cp).await,Err(Error::Conflict)));
                        prop_assert_eq!(serde_json::to_value(store.load(&key).await.unwrap()).unwrap(),serde_json::to_value(&before).unwrap());
                    },
                }
                let reopened=FileStore::try_new(root.path()).unwrap();let cp=reopened.load(&key).await.unwrap();
                prop_assert_eq!(cp.is_some(),turns>0);
                if let Some(cp)=cp {
                    prop_assert_eq!(cp.turn,turns);prop_assert_eq!(cp.skill_catalog_published,published);
                    prop_assert_eq!(catalogs(&cp.messages),expected.clone(),"step {} {:?}",step,op);
                    prop_assert_eq!(cp.messages.iter().filter(|m|matches!(m.as_ref(),MessageData::User{..})).count(),users);
                    prop_assert_eq!(cp.messages.iter().filter(|m|matches!(m.as_ref(),MessageData::Assistant{..})).count(),turns as usize);
                    prop_assert!(cp.active_skills.is_empty());
                }
                prop_assert_eq!(source.bodies.load(Ordering::SeqCst),0);
            }
            Ok(())
        })?;
    }
}
