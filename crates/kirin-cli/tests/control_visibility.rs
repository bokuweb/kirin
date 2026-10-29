use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_store::FileStore;
use serde_json::Value;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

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
struct Source {
    info: Mutex<SkillInfo>,
    reads: AtomicUsize,
}
#[async_trait]
impl SkillSource for Source {
    fn refresh(&self) -> Result<()> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        vec![self.info.lock().unwrap().clone()]
    }
    fn activate(&self, _: &str) -> Result<ActiveSkill> {
        panic!("catalog must never read bodies")
    }
    fn reference(&self, _: &str, _: &str) -> Result<String> {
        unreachable!()
    }
}
#[derive(Default)]
struct ModelLog(Mutex<Vec<ModelRequest>>);
#[async_trait]
impl Model for ModelLog {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.0.lock().unwrap().push(request);
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            ..Default::default()
        })
    }
}
fn info(description: &str) -> SkillInfo {
    SkillInfo::try_new(SkillInfoData {
        name: "research".into(),
        display_name: None,
        description: description.into(),
        digest: digest(description),
        model_invocable: true,
        user_invocable: true,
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
fn scope(index: usize) -> Scope {
    Scope::try_new(ScopeData {
        principal: "host".into(),
        tenant: "team".into(),
        session: format!("session-{index}"),
    })
    .unwrap()
}

#[tokio::test]
async fn shared_scoped_visibility_histories_use_real_host_admission_and_file_store() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../kirin-core/tests/fixtures/deepseek_skill_control_visibility.json"
    ))
    .unwrap();
    assert_eq!(
        fixture["reference_commit"],
        "687f282e8625c6b8d11ff58211a90524be2e4317"
    );
    for history in fixture["histories"].as_array().unwrap() {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::try_new(root.path()).unwrap());
        let runtime = Runtime::try_new_scoped(
            HostData {
                principal: "host".into(),
                tenant: "team".into(),
                system: "Help".into(),
                budget: Budget::try_new(BudgetData {
                    history_messages: 128,
                    ..Default::default()
                })
                .unwrap(),
            },
            store.clone(),
            2,
        )
        .unwrap();
        let source = Arc::new(Source {
            info: Mutex::new(info("Research")),
            reads: AtomicUsize::new(0),
        });
        let tools = [
            Arc::new(Tools(AtomicBool::new(true))),
            Arc::new(Tools(AtomicBool::new(true))),
        ];
        let models = [Arc::new(ModelLog::default()), Arc::new(ModelLog::default())];
        let registrations: Vec<_> = (0..2)
            .map(|i| {
                runtime
                    .register_session(
                        scope(i).session.clone(),
                        models[i].clone(),
                        tools[i].clone(),
                        Some(source.clone()),
                    )
                    .unwrap()
            })
            .collect();
        let mut expected: [Vec<Value>; 2] = [vec![], vec![]];
        let mut published = [false, false];
        let mut turns = [0u64, 0u64];
        for (step, action) in history["actions"].as_array().unwrap().iter().enumerate() {
            let index = action["scope"].as_u64().unwrap_or(0) as usize;
            let label = format!("{} action {step}", history["name"]);
            match action["op"].as_str().unwrap() {
                "visibility" => tools[index]
                    .0
                    .store(action["enabled"].as_bool().unwrap(), Ordering::SeqCst),
                "set" => {
                    *source.info.lock().unwrap() = info(action["description"].as_str().unwrap())
                }
                "restore" => {
                    let reopened = FileStore::try_new(root.path()).unwrap();
                    let cp = reopened
                        .load(&scope(index).key().unwrap())
                        .await
                        .unwrap()
                        .unwrap();
                    let restored: Checkpoint =
                        serde_json::from_value(serde_json::to_value(&cp).unwrap()).unwrap();
                    assert_eq!(cp, restored, "{label}");
                }
                "prune" => {
                    let key = scope(index).key().unwrap();
                    let cp = store.load(&key).await.unwrap().unwrap();
                    let mut data = cp.to_data();
                    compact_messages(&mut data.messages, 1, "Summary");
                    store
                        .save(&key, cp.revision, &Checkpoint::try_new(data).unwrap())
                        .await
                        .unwrap();
                    expected[index].clear();
                }
                "step" => {
                    let reads = source.reads.load(Ordering::SeqCst);
                    let requests = models[index].0.lock().unwrap().len();
                    runtime
                        .invoke(
                            InvocationData {
                                session: scope(index).session.clone(),
                                prompt: Some("hello".into()),
                                ..Default::default()
                            },
                            CancellationToken::new(),
                        )
                        .await
                        .unwrap();
                    if !action["expected"].is_null() {
                        expected[index].push(action["expected"].clone());
                        published[index] = true;
                    }
                    turns[index] += 1;
                    if !tools[index].0.load(Ordering::SeqCst) {
                        assert_eq!(source.reads.load(Ordering::SeqCst), reads, "{label}");
                    }
                    let observed = models[index].0.lock().unwrap();
                    assert_eq!(observed.len(), requests + 1, "{label}");
                    let request = observed.last().unwrap();
                    assert_eq!(catalogs(&request.messages), expected[index], "{label}");
                    assert_eq!(
                        request
                            .tools
                            .iter()
                            .any(|tool| tool.name == "activate_skill"),
                        tools[index].0.load(Ordering::SeqCst),
                        "{label}"
                    );
                    assert!(
                        request
                            .tools
                            .iter()
                            .any(|tool| tool.name == "load_skill_reference"),
                        "other controls remain independent: {label}"
                    );
                    assert!(!request.system.contains("RESEARCH_BODY"));
                }
                other => panic!("unexpected operation {other}"),
            }
            // Observe both siblings after every action through a separately opened store.
            let reopened = FileStore::try_new(root.path()).unwrap();
            for sibling in 0..2 {
                let cp = reopened.load(&scope(sibling).key().unwrap()).await.unwrap();
                assert_eq!(cp.is_some(), turns[sibling] > 0, "{label}");
                if let Some(cp) = cp {
                    assert_eq!(cp.turn, turns[sibling], "{label}");
                    assert_eq!(cp.skill_catalog_published, published[sibling], "{label}");
                    assert_eq!(catalogs(&cp.messages), expected[sibling], "{label}");
                    assert!(cp.active_skills.is_empty());
                }
            }
        }
        drop(registrations);
        runtime.shutdown().await.unwrap();
    }
}
