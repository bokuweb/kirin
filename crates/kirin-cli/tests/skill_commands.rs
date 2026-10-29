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
        Self::with_body(model_invocable, user_invocable, "RESEARCH_BODY")
    }
    fn with_body(model_invocable: bool, user_invocable: bool, body: &str) -> Self {
        Self::with_skills(&[("research", model_invocable, user_invocable, body)])
    }
    fn with_skills(definitions: &[(&str, bool, bool, &str)]) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("skills");
        fs::create_dir_all(&root).unwrap();
        for (name, model_invocable, user_invocable, body) in definitions {
            fs::write(root.join(format!("{name}.md")), format!("---\nname: {name}\ndescription: Research\ndisable-model-invocation: {}\nuser-invocable: {user_invocable}\n---\n{body}", !model_invocable)).unwrap();
        }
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
                        matches!(requests[0].messages[0].as_ref(), MessageData::User { text: actual } if actual == text)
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
async fn implicit_gestures_are_opt_in_and_forwarded_through_http() {
    let f = Fixture::with_skills(&[
        ("research", false, true, "RESEARCH_BODY"),
        ("private", true, false, "PRIVATE_BODY"),
    ]);
    let app = f.runtime.router("test-secret".into()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    for (fields, status) in [
        (
            json!({"session":"literal","prompt":"Please /research /private"}),
            200,
        ),
        (
            json!({"session":"gestures","prompt":"Please /research /private", "invoke_skill_gestures":true}),
            200,
        ),
        (
            json!({"session":"invalid","invoke_skill_gestures":true}),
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
    task.abort();
    let requests = f.model.0.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].system.contains("RESEARCH_BODY"));
    assert!(requests[1].system.contains("RESEARCH_BODY"));
    assert!(requests.iter().all(|r| !r.system.contains("PRIVATE_BODY")));
}

#[derive(Debug, Clone)]
enum GestureOperation {
    Invoke { kind: u8, opt_in: bool },
    SetPolicy(bool),
    SetBody(bool),
    Deactivate(bool),
    Resume,
    Conflict,
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn gesture_histories_match_policy_digest_and_persisted_origin_model(
        operations in prop::collection::vec(prop_oneof![
            5 => (0u8..9, any::<bool>()).prop_map(|(kind, opt_in)| GestureOperation::Invoke { kind, opt_in }),
            2 => any::<bool>().prop_map(GestureOperation::SetPolicy),
            2 => any::<bool>().prop_map(GestureOperation::SetBody),
            2 => any::<bool>().prop_map(GestureOperation::Deactivate),
            2 => Just(GestureOperation::Resume),
            1 => Just(GestureOperation::Conflict),
        ], 1..24)
    ) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let f = Fixture::with_skills(&[
                ("research", false, true, "BODY_RESEARCH_V0"),
                ("review", false, true, "BODY_REVIEW"),
                ("private", true, false, "BODY_PRIVATE"),
            ]);
            let (mut user_allowed, mut body_version) = (true, false);
            // Independent state: no parser, package digest or engine transition helper.
            let mut research: Option<bool> = None;
            let mut review = false;
            let mut turns = 0;
            let mut messages = 0;
            for (step, operation) in operations.iter().enumerate() {
                let before = f.checkpoint().await;
                let calls = f.model.0.lock().unwrap().len();
                let mut selected = [false, false];
                let mut removed = [false, false];
                let fields = match *operation {
                    GestureOperation::SetPolicy(value) => { user_allowed = value; None },
                    GestureOperation::SetBody(value) => { body_version = value; None },
                    GestureOperation::Deactivate(research) => {
                        removed[usize::from(!research)] = true;
                        Some(json!({"prompt":"Continue", "deactivate_skills":[if research {"research"} else {"review"}]}))
                    },
                    GestureOperation::Resume => Some(json!({})),
                    GestureOperation::Conflict => {
                        selected[0] = user_allowed; removed[0] = true;
                        Some(json!({"prompt":"/research", "invoke_skill_gestures":true, "deactivate_skills":["research"]}))
                    },
                    GestureOperation::Invoke { kind, opt_in } => {
                        let (text, wants) = match kind {
                            0 => ("Please /research then /review", [true, true]),
                            1 => ("/review /review /missing /research", [true, true]),
                            2 => ("\u{feff}/research\u{2028}/review", [true, true]),
                            3 => ("\u{85}/research /review,", [false, false]),
                            4 => ("/RESEARCH /REVIEW", [false, false]),
                            5 => ("/private /missing", [false, false]),
                            6 => ("/review", [false, true]),
                            _ => ("/research", [true, false]),
                        };
                        selected = [opt_in && wants[0] && user_allowed, (opt_in && wants[1]) || kind == 8];
                        Some(json!({"prompt":text, "invoke_skill_gestures":opt_in, "skills":if kind == 8 {vec!["review"]} else {vec![]} }))
                    },
                };
                if let Some(fields) = fields {
                    let next_research = if selected[0] { Some(body_version) } else if removed[0] { None } else { research };
                    let next_review = selected[1] || (review && !removed[1]);
                    let permitted = !(selected[0] && removed[0])
                        && next_research.is_none_or(|old| user_allowed && old == body_version)
                        && (fields.get("prompt").is_some() || turns > 0);
                    let has_prompt = fields.get("prompt").is_some();
                    let result = f.invoke(fields).await;
                    prop_assert_eq!(result.is_ok(), permitted, "step {}, operation {:?}", step, operation);
                    if permitted {
                        research = next_research; review = next_review;
                        turns += 1; messages += 1 + usize::from(has_prompt);
                        let requests = f.model.0.lock().unwrap();
                        prop_assert_eq!(requests.len(), calls + 1);
                        let request = requests.last().unwrap();
                        prop_assert_eq!(request.system.contains("BODY_RESEARCH_V"), research.is_some());
                        if research.is_some() {
                            let body = if body_version { "BODY_RESEARCH_V1" } else { "BODY_RESEARCH_V0" };
                            prop_assert!(request.system.contains(body), "current package body is required");
                        }
                        prop_assert_eq!(request.system.contains("BODY_REVIEW"), review);
                        prop_assert!(!request.system.contains("BODY_PRIVATE"));
                    } else {
                        prop_assert!(matches!(result, Err(Error::Invalid(_))), "step {}, {:?}: {:?}", step, operation, result);
                        prop_assert_eq!(f.checkpoint().await, before);
                        prop_assert_eq!(f.model.0.lock().unwrap().len(), calls);
                    }
                } else {
                    fs::write(f._directory.path().join("skills/research.md"), format!(
                        "---\nname: research\ndescription: Research\ndisable-model-invocation: true\nuser-invocable: {user_allowed}\n---\nBODY_RESEARCH_V{}", u8::from(body_version)
                    )).unwrap();
                    prop_assert_eq!(f.checkpoint().await, before);
                }
                // Reopen the real durable adapter after every operation, including rejection.
                let reopened = FileStore::try_new(f._directory.path().join("state")).unwrap();
                let cp = reopened.load(&f.key).await.unwrap();
                prop_assert_eq!(serde_json::to_value(&cp).unwrap(), f.checkpoint().await);
                prop_assert_eq!(cp.is_some(), turns > 0);
                if let Some(cp) = cp {
                    prop_assert_eq!(cp.turn, turns);
                    prop_assert_eq!(cp.messages.len(), messages + 1);
                    prop_assert!(cp.skill_catalog_published);
                    prop_assert_eq!(cp.messages.iter().filter(|message| matches!(message.as_ref(), MessageData::SkillCatalog { .. })).count(), 1);
                    prop_assert_eq!(cp.active_skills.len(), usize::from(research.is_some()) + usize::from(review));
                    prop_assert_eq!(cp.active_skills.contains_key("research"), research.is_some());
                    prop_assert_eq!(cp.active_skills.contains_key("review"), review);
                    prop_assert!(cp.skill_origins.values().all(|origin| *origin == SkillOrigin::User));
                    prop_assert_eq!(cp.skill_origins.len(), cp.active_skills.len());
                }
            }
            Ok(())
        })?;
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
    let f = Fixture::with_skills(&[
        ("research", false, true, "RESEARCH_BODY"),
        ("write-notes", false, true, "NOTES_BODY"),
    ]);
    let path = f._directory.path().join("skills/research.md");
    let body = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        body.replacen(
            "name: research",
            "name: research\ndisplay-name: 調査 手順",
            1,
        ),
    )
    .unwrap();
    let app = f.runtime.router("test-secret".into()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    for (fields, status) in [
        (
            json!({"session":"commands","skill_command":"/調査_手順 /write_notes via HTTP"}),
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
    assert!(f.model.0.lock().unwrap()[0].system.contains("NOTES_BODY"));
    task.abort();
}

#[tokio::test]
async fn templates_follow_the_current_session_across_activation_and_resume() {
    let body = "DIR=${KIRIN_SKILL_DIR}|${HERMES_SKILL_DIR}\nSESSION=${KIRIN_SESSION_ID}|${HERMES_SESSION_ID}\n$ARGUMENTS !`touch sentinel`";
    let f = Fixture::with_body(false, true, body);
    let root = fs::canonicalize(f._directory.path().join("skills")).unwrap();
    let mut identities = vec![];
    let mut contexts = vec![];
    for (session, activate) in [("first", true), ("second", true), ("first", false)] {
        let fields = if activate {
            json!({"session":session,"skill_command":"/research ${KIRIN_SESSION_ID}"})
        } else {
            json!({"session":session})
        };
        f.runtime
            .invoke(
                serde_json::from_value(fields).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let key = Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: session.into(),
        })
        .unwrap()
        .key()
        .unwrap();
        let cp = f.store.load(&key).await.unwrap().unwrap();
        identities.push(cp.active_skills["research"].clone());
        contexts.push(cp.context_digest.clone());
        assert!(
            matches!(cp.messages[0].as_ref(), MessageData::User { text } if text == "/research ${KIRIN_SESSION_ID}")
        );
        assert_eq!(cp.skill_origins["research"], SkillOrigin::User);
        let requests = f.model.0.lock().unwrap();
        let system = &requests.last().unwrap().system;
        assert!(system.contains(&format!("DIR={0}|{0}", root.display())));
        assert!(system.contains(&format!("SESSION={session}|{session}")));
        assert!(system.contains("$ARGUMENTS !`touch sentinel`"));
    }
    assert!(identities.windows(2).all(|pair| pair[0] == pair[1]));
    assert_ne!(contexts[0], contexts[1]);
    assert_eq!(contexts[0], contexts[2]);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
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

#[derive(Debug, Clone, Copy)]
enum StackOperation {
    Aliases,
    PolicyTail,
    PolicyFirst,
    RepeatExtra,
    Limit,
    RepeatFirst,
    Conflict,
    UnknownTail,
    Deactivate,
    Resume,
    UnknownFirst,
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn stacked_command_histories_match_independent_activation_sets(
        review_allowed in any::<bool>(),
        operations in prop::collection::vec(prop::sample::select(vec![
            StackOperation::Aliases, StackOperation::PolicyTail, StackOperation::PolicyFirst,
            StackOperation::RepeatExtra, StackOperation::Limit, StackOperation::RepeatFirst,
            StackOperation::Conflict, StackOperation::UnknownTail, StackOperation::Deactivate,
            StackOperation::Resume, StackOperation::UnknownFirst,
        ]), 1..24)
    ) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let definitions = [
                ("research", false, true, "BODY_RESEARCH"),
                ("review", false, review_allowed, "BODY_REVIEW"),
                ("write-notes", false, true, "BODY_NOTES"),
                ("four", false, true, "BODY_FOUR"),
                ("five", false, true, "BODY_FIVE"),
                ("six", false, true, "BODY_SIX"),
            ];
            let f = Fixture::with_skills(&definitions);
            let mut active = std::collections::BTreeSet::<&str>::new();
            let mut conversation = false;
            let mut identities = std::collections::BTreeMap::new();
            for operation in operations {
                let before = f.checkpoint().await;
                let calls = f.model.0.lock().unwrap().len();
                // These expected transitions are explicit, independent of the parser.
                let (fields, permitted, add, remove) = match operation {
                    StackOperation::Aliases => (json!({"skill_command":"/RESEARCH /WRITE_NOTES tail"}), true, vec!["research", "write-notes"], vec![]),
                    StackOperation::PolicyTail => (json!({"skill_command":"/research /review /six tail"}), true, if review_allowed { vec!["research", "review", "six"] } else { vec!["research"] }, vec![]),
                    StackOperation::PolicyFirst => (json!({"skill_command":"/REVIEW /six"}), review_allowed, vec!["review", "six"], vec![]),
                    StackOperation::RepeatExtra => (json!({"skill_command":"/research /write_notes /write-notes /six"}), true, vec!["research", "write-notes"], vec![]),
                    StackOperation::Limit => (json!({"skill_command":"/research /write-notes /four /five /six /review"}), true, vec!["research", "write-notes", "four", "five", "six"], vec![]),
                    StackOperation::RepeatFirst => (json!({"skill_command":"/research /research /four /five /six /write-notes"}), true, vec!["research", "four", "five", "six"], vec![]),
                    StackOperation::Conflict => (json!({"skill_command":"/research /write-notes", "deactivate_skills":["write-notes"]}), false, vec![], vec![]),
                    StackOperation::UnknownTail => (json!({"skill_command":"/research /unknown /six", "skills":["five"]}), true, vec!["research", "five"], vec![]),
                    StackOperation::Deactivate => (json!({"prompt":"/review /six literal", "deactivate_skills":["research", "six"]}), true, vec![], vec!["research", "six"]),
                    StackOperation::Resume => (json!({}), conversation, vec![], vec![]),
                    StackOperation::UnknownFirst => (json!({"skill_command":"/missing /research"}), false, vec![], vec![]),
                };
                let raw_prompt = fields.get("skill_command").or_else(|| fields.get("prompt")).and_then(Value::as_str).map(str::to_owned);
                let result = f.invoke(fields).await;
                prop_assert_eq!(result.is_ok(), permitted, "operation {:?}", operation);
                if permitted {
                    for name in remove { active.remove(name); }
                    active.extend(add);
                    conversation = true;
                    let cp = f.store.load(&f.key).await.unwrap().unwrap();
                    prop_assert_eq!(cp.active_skills.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>(), active.clone());
                    prop_assert_eq!(cp.skill_origins.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>(), active.clone());
                    for name in &active {
                        prop_assert_eq!(cp.skill_origins[*name], SkillOrigin::User);
                        let identity = cp.active_skills[*name].clone();
                        if let Some(previous) = identities.insert(*name, identity.clone()) {
                            prop_assert_eq!(previous, identity);
                        }
                    }
                    let requests = f.model.0.lock().unwrap();
                    prop_assert_eq!(requests.len(), calls + 1);
                    let request = requests.last().unwrap();
                    for (name, _, _, body) in &definitions {
                        prop_assert_eq!(request.system.contains(body), active.contains(name), "body {}", name);
                    }
                    if let Some(raw) = raw_prompt {
                        let latest = cp.messages.iter().rev().find_map(|message| match message.as_ref() {
                            MessageData::User { text } => Some(text.as_str()),
                            _ => None,
                        });
                        prop_assert_eq!(latest, Some(raw.as_str()), "latest persisted user message must preserve the raw command");
                        // The completed checkpoint adds the model's answer; the request
                        // instead appends transient harness state to this same conversation.
                        prop_assert!(matches!((cp.messages.last()).map(Message::as_ref), Some(MessageData::Assistant { .. })), "completed turn must end with the model answer");
                        let conversation_len = cp.messages.len() - 1;
                        prop_assert_eq!(request.messages.len(), conversation_len + 1);
                        prop_assert_eq!(&request.messages[..conversation_len], &cp.messages[..conversation_len]);
                    }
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
