use async_trait::async_trait;
use kirin_core::*;
use kirin_store::{FileStore, MemoryStore};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Source(Mutex<Vec<SkillInfo>>);
#[async_trait]
impl SkillSource for Source {
    fn catalog(&self) -> Vec<SkillInfo> {
        self.0.lock().unwrap().clone()
    }
    fn activate(&self, _: &str) -> Result<ActiveSkill> {
        panic!("catalog must never load bodies")
    }
    fn reference(&self, _: &str, _: &str) -> Result<String> {
        unreachable!()
    }
}
struct Tools;
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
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
fn scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: "catalog".into(),
    })
    .unwrap()
}
fn info(name: &str, description: &str, model: bool, version: u8) -> SkillInfo {
    SkillInfo::try_new(SkillInfoData {
        name: name.into(),
        display_name: None,
        description: description.into(),
        digest: digest([version]),
        model_invocable: model,
        user_invocable: true,
    })
    .unwrap()
}
fn catalogs(messages: &[Message]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| serde_json::to_value(m).unwrap())
        .filter(|m| m["role"] == "skill_catalog")
        .collect()
}
async fn run(
    source: Option<&Source>,
    store: &dyn CheckpointStore,
    model: &ModelLog,
) -> Result<RunResult> {
    Engine::try_new(EngineOptions {
        model,
        tools: &Tools,
        store,
        skills: source.map(|s| s as &dyn SkillSource),
        events: &NoEvents,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap()
    .run(
        serde_json::from_value(json!({"scope":scope(),"prompt":"hello"})).unwrap(),
        CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn publishes_only_changed_visible_catalogs_and_persists_empty_replacement() {
    let source = Source::default();
    let store = MemoryStore::default();
    let model = ModelLog::default();
    run(Some(&source), &store, &model).await.unwrap();
    assert!(
        catalogs(
            &store
                .load(&scope().key().unwrap())
                .await
                .unwrap()
                .unwrap()
                .messages
        )
        .is_empty()
    );
    *source.0.lock().unwrap() = vec![
        info(
            "research",
            "  Research\n <facts>&\u{feff} evidence  ",
            true,
            0,
        ),
        info("private", "Hidden", false, 0),
    ];
    run(Some(&source), &store, &model).await.unwrap();
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let first = catalogs(&cp.messages);
    assert_eq!(
        first.len(),
        1,
        "catalog must be durably published before model execution"
    );
    assert_eq!(
        first[0]["catalog"]["entries"],
        json!([{"name":"research","description":"Research <facts>& evidence"}])
    );
    assert_eq!(first[0]["catalog"]["update"], false);
    run(Some(&source), &store, &model).await.unwrap();
    // Body/version changes do not change the published entry list.
    source.0.lock().unwrap()[0] = info("research", "Research <facts>& evidence", true, 1);
    run(Some(&source), &store, &model).await.unwrap();
    assert_eq!(
        catalogs(
            &store
                .load(&scope().key().unwrap())
                .await
                .unwrap()
                .unwrap()
                .messages
        )
        .len(),
        1
    );
    // Removing the adapter must revoke stale model-facing availability as well.
    run(None, &store, &model).await.unwrap();
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    let published = catalogs(&cp.messages);
    assert_eq!(published.len(), 2);
    assert_eq!(published[1]["catalog"], json!({"entries":[],"update":true}));
    assert_eq!(
        catalogs(&model.0.lock().unwrap().last().unwrap().messages),
        published
    );
}

#[tokio::test]
async fn republishes_after_catalog_is_compacted_away_as_an_update() {
    let source = Source(Mutex::new(vec![info("research", "Research", true, 0)]));
    let store = MemoryStore::default();
    let model = ModelLog::default();
    run(Some(&source), &store, &model).await.unwrap();
    let key = scope().key().unwrap();
    let cp = store.load(&key).await.unwrap().unwrap();
    let mut data = cp.to_data();
    compact_messages(&mut data.messages, 1, "Retained summary");
    store
        .save(&key, cp.revision, &Checkpoint::try_new(data).unwrap())
        .await
        .unwrap();
    run(Some(&source), &store, &model).await.unwrap();
    let cp = store.load(&key).await.unwrap().unwrap();
    let published = catalogs(&cp.messages);
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["catalog"]["update"], true);
}

async fn compact_catalogs(store: &dyn CheckpointStore) {
    let key = scope().key().unwrap();
    if let Some(cp) = store.load(&key).await.unwrap() {
        let mut data = cp.to_data();
        data.messages
            .retain(|m| !matches!(m.as_ref(), MessageData::SkillCatalog { .. }));
        store
            .save(&key, cp.revision, &Checkpoint::try_new(data).unwrap())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn shared_pinned_catalog_histories_roundtrip_through_file_store() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_skill_catalog.json")).unwrap();
    for history in fixture["histories"].as_array().unwrap() {
        let directory = tempfile::tempdir().unwrap();
        let source = Source::default();
        let model = ModelLog::default();
        let mut expected = Vec::new();
        for (step, action) in history["actions"].as_array().unwrap().iter().enumerate() {
            let store = FileStore::try_new(directory.path()).unwrap();
            match action["op"].as_str().unwrap() {
                "set" => {
                    *source.0.lock().unwrap() = action["skills"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|s| {
                            info(
                                s["name"].as_str().unwrap(),
                                s["description"].as_str().unwrap(),
                                s["model"].as_bool().unwrap(),
                                s["version"].as_u64().unwrap() as u8,
                            )
                        })
                        .collect();
                }
                "step" => {
                    run(Some(&source), &store, &model).await.unwrap();
                    if !action["expected"].is_null() {
                        expected
                            .push(json!({"role":"skill_catalog", "catalog":action["expected"]}));
                    }
                }
                "compact" => {
                    compact_catalogs(&store).await;
                    expected.clear();
                }
                "resume" => {} // Every action reconstructs the actual persisted adapter and engine.
                op => panic!("unknown fixture operation: {op}"),
            }
            let reopened = FileStore::try_new(directory.path()).unwrap();
            if let Some(cp) = reopened.load(&scope().key().unwrap()).await.unwrap() {
                assert_eq!(
                    catalogs(&cp.messages),
                    expected,
                    "{} step {step}",
                    history["name"]
                );
            } else {
                assert!(expected.is_empty());
            }
        }
    }
}

#[test]
fn catalog_construction_and_deserialization_enforce_canonical_bounded_entries() {
    for entry in [
        json!({"name":"Bad Name", "description":"ok"}),
        json!({"name":"research", "description":" extra  whitespace "}),
        json!({"name":"research", "description":"x".repeat(501)}),
        json!({"name":"research", "description":"ok", "extra":true}),
    ] {
        assert!(serde_json::from_value::<SkillCatalogEntry>(entry).is_err());
    }
    let entry = json!({"name":"research", "description":"Facts & <tags>"});
    for invalid in [
        json!({"entries":[], "update":false}),
        json!({"entries":[entry.clone(),entry.clone()], "update":true}),
        json!({"entries":[entry.clone()], "update":true, "extra":true}),
        json!({"entries":vec![entry;1025], "update":true}),
    ] {
        assert!(serde_json::from_value::<SkillCatalog>(invalid).is_err());
    }
    // Unlike a JS slice, truncating between UTF-16 surrogates must retain valid Unicode.
    let source = info("research", &format!("{}😀xxx", "a".repeat(496)), true, 0);
    let catalog = SkillCatalog::try_from_skills(&[source], false).unwrap();
    assert_eq!(
        catalog.entries[0].description,
        format!("{}...", "a".repeat(496))
    );
    assert_eq!(catalog.entries[0].description.encode_utf16().count(), 499);
    let message = Message::try_new(MessageData::SkillCatalog { catalog }).expect("valid message");
    let mut cp = CheckpointData::default();
    cp.messages.push(message);
    assert!(Checkpoint::try_new(cp.clone()).is_err());
    cp.skill_catalog_published = true;
    assert!(Checkpoint::try_new(cp).is_ok());
}

struct FailingPublicationStore(MemoryStore);
#[async_trait]
impl CheckpointStore for FailingPublicationStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.0.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.0.load(key).await
    }
    async fn save(&self, key: &str, revision: u64, cp: &Checkpoint) -> Result<u64> {
        if cp.skill_catalog_published {
            return Err(Error::Transient);
        }
        self.0.save(key, revision, cp).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.0.load_revision(key, revision).await
    }
}
#[tokio::test]
async fn failed_publication_never_dispatches_model_or_commits_publication_fact() {
    let source = Source(Mutex::new(vec![info("research", "Research", true, 0)]));
    let store = FailingPublicationStore(MemoryStore::default());
    let model = ModelLog::default();
    assert!(matches!(
        run(Some(&source), &store, &model).await,
        Err(Error::Transient)
    ));
    assert!(model.0.lock().unwrap().is_empty());
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert!(!cp.skill_catalog_published);
    assert!(catalogs(&cp.messages).is_empty());
    // Recovery uses the committed admission but still publishes an initial catalog.
    run(Some(&source), &store.0, &model).await.unwrap();
    let cp = store.load(&scope().key().unwrap()).await.unwrap().unwrap();
    assert_eq!(catalogs(&cp.messages)[0]["catalog"]["update"], false);
}

#[derive(Clone, Debug)]
enum Operation {
    Set {
        visible: bool,
        description: u8,
        version: u8,
    },
    Run {
        connected: bool,
        resume: bool,
    },
    Compact,
    StaleWrite,
}
fn descriptions(index: u8) -> (&'static str, &'static str) {
    match index {
        0 => ("Research", "Research"),
        1 => (" \u{feff}Research\n ", "Research"),
        2 => ("Facts <tags>&", "Facts <tags>&"),
        _ => ("Keep\u{85}NEL", "Keep\u{85}NEL"),
    }
}
proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn catalog_histories_match_independent_model(
        operations in prop::collection::vec(prop_oneof![
            3 => (any::<bool>(), 0u8..4, 0u8..3).prop_map(|(visible, description, version)| Operation::Set { visible, description, version }),
            6 => (any::<bool>(), any::<bool>()).prop_map(|(connected, resume)| Operation::Run { connected, resume }),
            2 => Just(Operation::Compact),
            1 => Just(Operation::StaleWrite),
        ], 1..24)
    ) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let source = Source::default();
            let model = ModelLog::default();
            let key = scope().key().unwrap();
            // Independent model: publication facts and entry strings, no production parser.
            let (mut visible, mut description) = (false, 0);
            let (mut published, mut turns, mut user_count) = (false, 0u64, 0usize);
            let mut expected: Vec<Value> = vec![];
            for (step, operation) in operations.iter().enumerate() {
                let store = FileStore::try_new(directory.path()).unwrap();
                let before = store.load(&key).await.unwrap();
                let calls = model.0.lock().unwrap().len();
                match *operation {
                    Operation::Set { visible: next, description: next_description, version } => {
                        visible = next; description = next_description;
                        *source.0.lock().unwrap() = vec![info("research", descriptions(description).0, visible, version)];
                    }
                    Operation::Run { connected, resume } => {
                        let input = serde_json::from_value(if resume { json!({"scope":scope()}) } else { json!({"scope":scope(),"prompt":"hello"}) }).unwrap();
                        let result = Engine::try_new(EngineOptions {
                            model:&model, tools:&Tools, store:&store, skills:connected.then_some(&source as &dyn SkillSource),
                            events:&NoEvents, budget:Budget::try_new(BudgetData { history_messages:128, ..Default::default() }).unwrap(), system:"Help".into()
                        }).unwrap().run(input, CancellationToken::new()).await;
                        let permitted = !resume || turns > 0;
                        prop_assert_eq!(result.is_ok(), permitted, "step {}, {:?}: {:?}", step, operation, result);
                        if permitted {
                            let entries = if connected && visible { json!([{"name":"research","description":descriptions(description).1}]) } else { json!([]) };
                            if (published || !entries.as_array().unwrap().is_empty()) && expected.last().is_none_or(|old| old["catalog"]["entries"] != entries) {
                                expected.push(json!({"role":"skill_catalog", "catalog":{"entries":entries,"update":published}}));
                                published = true;
                            }
                            turns += 1; user_count += usize::from(!resume);
                            let requests = model.0.lock().unwrap();
                            prop_assert_eq!(requests.len(), calls + 1);
                            prop_assert_eq!(catalogs(&requests.last().unwrap().messages), expected.clone());
                        } else {
                            prop_assert!(matches!(result, Err(Error::Invalid(_))));
                            prop_assert_eq!(model.0.lock().unwrap().len(), calls);
                            prop_assert_eq!(serde_json::to_value(store.load(&key).await.unwrap()).unwrap(), serde_json::to_value(&before).unwrap());
                        }
                    }
                    Operation::Compact => { compact_catalogs(&store).await; expected.clear(); }
                    Operation::StaleWrite => {
                        if let Some(cp) = &before {
                            prop_assert!(matches!(store.save(&key, cp.revision - 1, cp).await, Err(Error::Conflict)));
                            prop_assert_eq!(serde_json::to_value(store.load(&key).await.unwrap()).unwrap(), serde_json::to_value(&before).unwrap());
                        }
                    }
                }
                let reopened = FileStore::try_new(directory.path()).unwrap();
                let cp = reopened.load(&key).await.unwrap();
                prop_assert_eq!(cp.is_some(), turns > 0, "step {}, {:?}", step, operation);
                if let Some(cp) = cp {
                    prop_assert_eq!(cp.turn, turns);
                    prop_assert_eq!(cp.skill_catalog_published, published);
                    prop_assert_eq!(catalogs(&cp.messages), expected.clone(), "step {}, {:?}", step, operation);
                    prop_assert_eq!(cp.messages.iter().filter(|m|matches!(m.as_ref(), MessageData::User {..})).count(), user_count);
                    prop_assert_eq!(cp.messages.iter().filter(|m|matches!(m.as_ref(), MessageData::Assistant {..})).count(), turns as usize);
                    prop_assert!(cp.active_skills.is_empty());
                }
            }
            Ok(())
        })?;
    }
}
