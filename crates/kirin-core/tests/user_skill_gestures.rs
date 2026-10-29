//! Shared cases are also executed through the actual pinned Cordis pre-step
//! listeners. Compare selected packages and literal input, not prompt placement.
use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use serde_json::{Value, json};
use std::sync::Mutex;
use tokio_util::sync::CancellationToken;

struct Source {
    infos: Vec<SkillInfo>,
    loads: Mutex<Vec<String>>,
}
#[async_trait]
impl SkillSource for Source {
    fn catalog(&self) -> Vec<SkillInfo> {
        self.infos.clone()
    }
    fn activate(&self, name: &str) -> Result<ActiveSkill> {
        self.loads.lock().unwrap().push(name.into());
        ActiveSkill::try_new(ActiveSkillData {
            info: self.infos.iter().find(|i| i.name == name).unwrap().clone(),
            instructions: format!("BODY_{name}"),
            resource_directory: None,
            allowed_tools: vec![],
            references: vec![],
        })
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
struct Recorder(Mutex<Vec<ModelRequest>>);
#[async_trait]
impl Model for Recorder {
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
        principal: "user".into(),
        tenant: "team".into(),
        session: "gestures".into(),
    })
    .unwrap()
}
fn engine<'a>(
    source: &'a dyn SkillSource,
    store: &'a MemoryStore,
    model: &'a Recorder,
    system: &str,
) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model,
        tools: &Tools,
        store,
        skills: Some(source),
        events: &NoEvents,
        budget: Budget::default(),
        system: system.into(),
    })
    .unwrap()
}
fn fixtures() -> Value {
    serde_json::from_str(include_str!("fixtures/deepseek_user_skill_gestures.json")).unwrap()
}
fn source() -> Source {
    Source {
        infos: fixtures()["skills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|skill| {
                let name = skill["name"].as_str().unwrap();
                SkillInfo::try_new(SkillInfoData {
                    name: name.into(),
                    display_name: None,
                    description: name.into(),
                    digest: digest(name),
                    model_invocable: skill["model"].as_bool().unwrap(),
                    user_invocable: skill["user"].as_bool().unwrap(),
                })
                .unwrap()
            })
            .collect(),
        loads: Mutex::new(vec![]),
    }
}

#[tokio::test]
async fn shared_gestures_reach_engine_with_user_policy_and_literal_prompt() {
    for case in fixtures()["cases"].as_array().unwrap() {
        let source = source();
        let store = MemoryStore::default();
        let model = Recorder::default();
        let input: RunInput = serde_json::from_value(json!({
            "scope": scope(), "prompt": case["prompt"], "invoke_skill_gestures": true
        }))
        .unwrap();
        let key = input.scope.key().unwrap();
        engine(
            &source,
            &store,
            &model,
            case["background"].as_str().unwrap_or("Help"),
        )
        .run(input, CancellationToken::new())
        .await
        .unwrap();
        let cp = store.load(&key).await.unwrap().unwrap();
        let mut expected: Vec<_> = case["selected"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        expected.sort();
        assert_eq!(
            cp.active_skills
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            expected,
            "{}",
            case["name"]
        );
        assert!(cp.skill_origins.values().all(|o| *o == SkillOrigin::User));
        let requests = model.0.lock().unwrap();
        assert!(
            matches!(requests[0].messages[0].as_ref(), MessageData::User { text } if text == case["prompt"].as_str().unwrap())
        );
        for info in &source.infos {
            assert_eq!(
                requests[0].system.contains(&format!("BODY_{}", info.name)),
                expected.contains(&info.name.as_str()),
                "{}: {}",
                case["name"],
                info.name
            );
        }
        // The Rust boundary denies metadata-forbidden bodies before provider I/O.
        assert!(
            source
                .loads
                .lock()
                .unwrap()
                .iter()
                .all(|n| expected.contains(&n.as_str()))
        );
    }
}

#[tokio::test]
async fn ordinary_prompts_remain_literal_without_the_opt_in() {
    let source = source();
    let store = MemoryStore::default();
    let model = Recorder::default();
    engine(&source, &store, &model, "Help")
        .run(
            RunInput::try_prompt(scope(), "/research /review").unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        store
            .load(&scope().key().unwrap())
            .await
            .unwrap()
            .unwrap()
            .active_skills
            .is_empty()
    );
    assert!(source.loads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn gesture_opt_in_never_rescans_stored_user_or_external_messages() {
    let source = source();
    let store = MemoryStore::default();
    let model = Recorder::default();
    let key = scope().key().unwrap();
    let cp = Checkpoint::try_new(CheckpointData {
        messages: vec![
            Message::try_new(MessageData::Context {
                text: "/review /one".into(),
            })
            .expect("valid message"),
            Message::try_new(MessageData::User {
                text: "/research".into(),
            })
            .expect("valid message"),
        ],
        ..Default::default()
    })
    .unwrap();
    store.save(&key, 0, &cp).await.unwrap();
    let input: RunInput = serde_json::from_value(json!({
        "scope":scope(), "prompt":"Continue", "invoke_skill_gestures":true
    }))
    .unwrap();
    engine(&source, &store, &model, "Help")
        .run(input, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        store
            .load(&key)
            .await
            .unwrap()
            .unwrap()
            .active_skills
            .is_empty()
    );
    assert!(source.loads.lock().unwrap().is_empty());
}

#[test]
fn gesture_opt_in_requires_a_direct_prompt() {
    for extra in [json!({}), json!({"skill_command":"/research"})] {
        let mut value = json!({"scope":scope(), "invoke_skill_gestures":true});
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(serde_json::from_value::<RunInput>(value).is_err());
    }
}
