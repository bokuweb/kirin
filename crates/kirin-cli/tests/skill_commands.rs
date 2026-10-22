use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_skills::SkillRegistry;
use kirin_store::FileStore;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct RecordingModel(Mutex<Vec<ModelRequest>>);
#[async_trait]
impl Model for RecordingModel {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.0.lock().unwrap().push(request);
        ModelResponse::try_new(ModelResponseData {
            text: "done".into(),
            ..Default::default()
        })
    }
}
struct Fixture {
    _directory: tempfile::TempDir,
    runtime: Runtime,
    model: Arc<RecordingModel>,
    store: Arc<FileStore>,
    key: String,
}
impl Fixture {
    fn new(model_invocable: bool, user_invocable: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skills");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("research.md"), format!("---\nname: research\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {user_invocable}\n---\nRESEARCH_BODY", !model_invocable)).unwrap();
        let skills = Arc::new(SkillRegistry::discover(&[root]).unwrap());
        let store = Arc::new(FileStore::try_new(directory.path().join("state")).unwrap());
        let model = Arc::new(RecordingModel::default());
        let runtime = Runtime::try_new(
            HostData {
                principal: "alice".into(),
                tenant: "team".into(),
                system: "Help".into(),
                // Keep compaction outside this invocation-state oracle (at most 23 turns).
                budget: Budget::try_new(BudgetData {
                    history_messages: 128,
                    ..Default::default()
                })
                .unwrap(),
            },
            model.clone(),
            Arc::new(McpTools::default()),
            store.clone(),
            Some(skills),
        )
        .unwrap();
        let key = Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: "commands".into(),
        })
        .unwrap()
        .key()
        .unwrap();
        Self {
            _directory: directory,
            runtime,
            model,
            store,
            key,
        }
    }
    async fn invoke(&self, fields: Value) -> Result<RunResult> {
        let mut fields = fields.as_object().unwrap().clone();
        fields.insert("session".into(), json!("commands"));
        let data: InvocationData = serde_json::from_value(Value::Object(fields))?;
        self.runtime.invoke(data, CancellationToken::new()).await
    }
    async fn checkpoint(&self) -> Value {
        serde_json::to_value(self.store.load(&self.key).await.unwrap()).unwrap()
    }
}

#[tokio::test]
async fn explicit_commands_use_user_policy_and_persist_the_literal_prompt() {
    for model in [false, true] {
        for user in [false, true] {
            let f = Fixture::new(model, user);
            let text = "/research 日本語 \"two words\" $(touch nope)\n/second";
            let result = f
                .invoke(json!({"skill_command":text,"skills":["research"]}))
                .await;
            assert_eq!(result.is_ok(), user);
            {
                let requests = f.model.0.lock().unwrap();
                assert_eq!(requests.len(), usize::from(user));
                if user {
                    assert!(requests[0].system.contains("RESEARCH_BODY"));
                    assert!(
                        matches!(&requests[0].messages[0], Message::User { text: actual } if actual == text)
                    );
                }
            }
            let cp = f.store.load(&f.key).await.unwrap();
            if user {
                assert_eq!(
                    cp.as_ref().unwrap().skill_origins["research"],
                    SkillOrigin::User
                );
                f.invoke(json!({})).await.unwrap();
                assert!(
                    f.model
                        .0
                        .lock()
                        .unwrap()
                        .last()
                        .unwrap()
                        .system
                        .contains("RESEARCH_BODY")
                );
            } else {
                assert!(cp.is_none());
            }
        }
    }
}

#[tokio::test]
async fn conflicting_unknown_or_malformed_commands_leave_checkpoints_unchanged() {
    let f = Fixture::new(false, true);
    f.invoke(json!({"skill_command":"/research"}))
        .await
        .unwrap();
    let before = f.checkpoint().await;
    let model_calls = f.model.0.lock().unwrap().len();
    for fields in [
        json!({"skill_command":"/research","prompt":"also a prompt"}),
        json!({"skill_command":"/research","prompt":""}),
        json!({"skill_command":"/research","deactivate_skills":["research"]}),
        json!({"skill_command":"/missing"}),
        json!({"skill_command":"/../research"}),
        json!({"skill_command":""}),
    ] {
        assert!(f.invoke(fields).await.is_err());
        assert_eq!(f.checkpoint().await, before);
        assert_eq!(f.model.0.lock().unwrap().len(), model_calls);
    }
    // Ordinary prompts are literal even when they begin with an existing name.
    f.invoke(json!({"prompt":"/research is literal","deactivate_skills":["research"]}))
        .await
        .unwrap();
    assert!(
        !f.model
            .0
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .system
            .contains("RESEARCH_BODY")
    );
}

#[tokio::test]
async fn http_accepts_commands_and_rejects_ambiguous_input() {
    let f = Fixture::new(false, true);
    let app = f.runtime.router("test-secret".into()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    for (fields, status) in [
        (
            json!({"session":"commands","skill_command":"/research via HTTP"}),
            200,
        ),
        (
            json!({"session":"commands","skill_command":"/research","prompt":"conflict"}),
            400,
        ),
    ] {
        let response = client
            .post(format!("http://{address}/invocations"))
            .bearer_auth("test-secret")
            .json(&fields)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
    }
    assert!(
        f.model.0.lock().unwrap()[0]
            .system
            .contains("RESEARCH_BODY")
    );
    task.abort();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn command_histories_preserve_origins_and_rejections(
        user_allowed in any::<bool>(),
        commands in prop::collection::vec(0u8..7, 1..24)
    ) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let f = Fixture::new(false, user_allowed);
            let mut active = false;
            let mut conversation = false;
            for command in commands {
                let before = f.checkpoint().await;
                let calls = f.model.0.lock().unwrap().len();
                let (fields, permitted, next_active) = match command {
                    0 => (json!({"skill_command":"/research args"}), user_allowed, true),
                    1 => (json!({"skill_command":"/missing"}), false, active),
                    2 => (json!({"skill_command":"/research","prompt":"conflict"}), false, active),
                    3 => (json!({"prompt":"/research literal"}), true, active),
                    4 => (json!({"prompt":"deactivate","deactivate_skills":["research"]}), true, false),
                    5 => (json!({}), conversation, active),
                    _ => (json!({"skill_command":"/research","deactivate_skills":["research"]}), false, active),
                };
                let result = f.invoke(fields).await;
                prop_assert_eq!(result.is_ok(), permitted, "command {}", command);
                if permitted {
                    active = next_active;
                    conversation = true;
                    let cp = f.store.load(&f.key).await.unwrap().unwrap();
                    prop_assert_eq!(cp.active_skills.contains_key("research"), active);
                    prop_assert_eq!(cp.skill_origins.get("research").copied(), active.then_some(SkillOrigin::User));
                    let requests = f.model.0.lock().unwrap();
                    prop_assert_eq!(requests.len(), calls + 1);
                    prop_assert_eq!(requests.last().unwrap().system.contains("RESEARCH_BODY"), active);
                } else {
                    prop_assert!(matches!(result, Err(Error::Invalid(_))));
                    prop_assert_eq!(f.checkpoint().await, before);
                    prop_assert_eq!(f.model.0.lock().unwrap().len(), calls);
                }
            }
            Ok(())
        })?;
    }
}
