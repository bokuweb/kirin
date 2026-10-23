use async_trait::async_trait;
use kirin_core::*;
use kirin_store::MemoryStore;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Model(AtomicUsize);
#[async_trait]
impl kirin_core::Model for Model {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ModelResponse::try_new(ModelResponseData {
            text: "answer".into(),
            ..Default::default()
        })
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
fn input(session: &str) -> RunInput {
    RunInput::try_prompt(
        Scope::try_new(ScopeData {
            principal: "p".into(),
            tenant: "t".into(),
            session: session.into(),
        })
        .unwrap(),
        "hello",
    )
    .unwrap()
}
fn admission(mode: SessionMode, cwd: &str, profile: &str) -> SessionAdmission {
    SessionAdmission::try_new(SessionAdmissionData {
        mode,
        binding: SessionBinding::try_new(SessionBindingData {
            cwd: cwd.into(),
            profile: digest(profile),
        })
        .unwrap(),
    })
    .unwrap()
}
fn engine<'a>(store: &'a dyn CheckpointStore, model: &'a Model) -> Engine<'a> {
    Engine::try_new(EngineOptions {
        model,
        tools: &Tools,
        store,
        skills: None,
        events: &NoEvents,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap()
}

#[tokio::test]
async fn adoption_requires_a_known_matching_binding_and_never_writes_on_rejection() {
    let store = MemoryStore::default();
    let model = Model::default();
    let engine = engine(&store, &model);
    let key = input("s").scope.key().unwrap();
    let err = engine
        .run_admitted(
            input("s"),
            CancellationToken::new(),
            admission(SessionMode::Adopt, "/a", "one"),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(ref s) if s == "unknown session"));
    assert!(store.load(&key).await.unwrap().is_none());
    engine
        .run_admitted(
            input("s"),
            CancellationToken::new(),
            admission(SessionMode::Create, "/a", "one"),
        )
        .await
        .unwrap();
    let before = store.load(&key).await.unwrap().unwrap();
    for (cwd, profile, error) in [
        ("/b", "one", "session working directory mismatch"),
        ("/a", "two", "session profile mismatch"),
    ] {
        let err = engine
            .run_admitted(
                input("s"),
                CancellationToken::new(),
                admission(SessionMode::Adopt, cwd, profile),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(ref s) if s == error));
        assert_eq!(store.load(&key).await.unwrap().unwrap(), before);
    }
    assert!(matches!(
        engine
            .run_admitted(
                input("s"),
                CancellationToken::new(),
                admission(SessionMode::Create, "/a", "one")
            )
            .await,
        Err(Error::Conflict)
    ));
    assert!(
        matches!(engine.run(input("s"), CancellationToken::new()).await, Err(Error::Invalid(ref s)) if s == "bound session requires admission context")
    );
    assert_eq!(model.0.load(Ordering::SeqCst), 1);
    engine
        .run_admitted(
            input("s"),
            CancellationToken::new(),
            admission(SessionMode::Adopt, "/a", "one"),
        )
        .await
        .unwrap();
    let after = store.load(&key).await.unwrap().unwrap();
    assert!(before.created_at_ms.is_some());
    assert_eq!(after.created_at_ms, before.created_at_ms);
    assert_eq!(after.turn, 2);
    assert_eq!(after.messages.len(), 4);
    assert_eq!(
        store.load_revision(&key, before.revision).await.unwrap(),
        before
    );
}

#[tokio::test]
async fn legacy_sessions_cannot_be_silently_adopted_or_relabelled() {
    let store = MemoryStore::default();
    let model = Model::default();
    let engine = engine(&store, &model);
    engine
        .run(input("old"), CancellationToken::new())
        .await
        .unwrap();
    let key = input("old").scope.key().unwrap();
    let before = store.load(&key).await.unwrap().unwrap();
    let err = engine
        .run_admitted(
            input("old"),
            CancellationToken::new(),
            admission(SessionMode::Adopt, "/a", "one"),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(ref s) if s == "session has no admission binding"));
    assert_eq!(store.load(&key).await.unwrap().unwrap(), before);
    assert_eq!(model.0.load(Ordering::SeqCst), 1);
}

#[test]
fn binding_construction_and_nested_deserialization_fail_closed() {
    for cwd in ["", " ", "/a\0b", "/a\nb"] {
        assert!(
            SessionBinding::try_new(SessionBindingData {
                cwd: cwd.into(),
                profile: digest("one")
            })
            .is_err()
        );
    }
    for profile in ["", "profile", &"g".repeat(64)] {
        assert!(
            SessionBinding::try_new(SessionBindingData {
                cwd: "/a".into(),
                profile: profile.into()
            })
            .is_err()
        );
    }
    let mut cp = serde_json::to_value(Checkpoint::default()).unwrap();
    cp["session_binding"] = serde_json::json!({"cwd":"/a","profile":"invalid"});
    assert!(serde_json::from_value::<Checkpoint>(cp).is_err());
}

struct ForbiddenSkills;
#[async_trait]
impl SkillSource for ForbiddenSkills {
    fn refresh(&self) -> Result<()> {
        panic!("rejected admission refreshed skills")
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        panic!("rejected admission read skills")
    }
    fn activate(&self, _: &str) -> Result<ActiveSkill> {
        unreachable!()
    }
    fn reference(&self, _: &str, _: &str) -> Result<String> {
        unreachable!()
    }
}

#[tokio::test]
async fn rejection_precedes_all_skill_preprocessing_including_legacy_bypass() {
    let store = MemoryStore::default();
    let model = Model::default();
    engine(&store, &model)
        .run_admitted(
            input("s"),
            CancellationToken::new(),
            admission(SessionMode::Create, "/a", "one"),
        )
        .await
        .unwrap();
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &Tools,
        store: &store,
        skills: Some(&ForbiddenSkills),
        events: &NoEvents,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap();
    for (session, mode, cwd) in [
        ("missing", SessionMode::Adopt, "/a"),
        ("s", SessionMode::Adopt, "/b"),
        ("s", SessionMode::Create, "/a"),
    ] {
        assert!(
            engine
                .run_admitted(
                    input(session),
                    CancellationToken::new(),
                    admission(mode, cwd, "one")
                )
                .await
                .is_err()
        );
    }
    assert!(
        engine
            .run(input("s"), CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(model.0.load(Ordering::SeqCst), 1);
}

#[test]
fn session_binding_captures_time_once_and_preserves_committed_unknown_time() {
    let identity = input("clock").scope.clone();
    let bound = Checkpoint::default().try_bind_session(&identity).unwrap();
    assert!(bound.created_at_ms.is_some());
    assert_eq!(bound.try_bind_session(&identity).unwrap(), bound);
    assert!(matches!(
        bound.try_bind_session(&input("other").scope),
        Err(Error::Integrity)
    ));
    let legacy = Checkpoint::try_new(CheckpointData {
        revision: 1,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        legacy.try_bind_session(&identity).unwrap().created_at_ms,
        None
    );
}
