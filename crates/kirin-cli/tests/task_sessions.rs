use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime, TaskData};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::FileStore;
use proptest::strategy::Strategy;
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Echo(AtomicUsize);
#[async_trait]
impl Model for Echo {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ModelResponse::try_new(ModelResponseData {
            text: "hello\n".into(),
            ..Default::default()
        })
    }
}
fn runtime(store: Arc<FileStore>, model: Arc<dyn Model>, profile: u8) -> Runtime {
    Runtime::try_new(
        HostData {
            principal: "p".into(),
            tenant: "t".into(),
            system: format!("Help {profile}"),
            budget: Budget::default(),
        },
        model,
        Arc::new(McpTools::default()),
        store,
        None,
    )
    .unwrap()
}
fn task(session: Option<&str>, cwd: &str) -> TaskData {
    TaskData {
        task: "hello\n".into(),
        session_id: session.map(str::to_owned),
        cwd: cwd.into(),
    }
}
fn key(session: &str) -> String {
    Scope::try_new(ScopeData {
        principal: "p".into(),
        tenant: "t".into(),
        session: session.into(),
    })
    .unwrap()
    .key()
    .unwrap()
}
fn records(bytes: &[u8]) -> Vec<Value> {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AdmissionFixture {
    name: String,
    requested_id: String,
    saved_id: String,
    saved_cwd: Option<String>,
    cwd: String,
    live: bool,
    expected: String,
}

#[tokio::test]
async fn shared_pinned_headless_admission_fixtures() {
    let fixtures: Vec<AdmissionFixture> =
        serde_json::from_str(include_str!("fixtures/deepseek_headless_admission.json")).unwrap();
    assert_eq!(fixtures.len(), 7);
    for test in fixtures {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(FileStore::try_new(temp.path()).unwrap());
        let model = Arc::new(Echo::default());
        let mut data = CheckpointData::default();
        if let Some(cwd) = &test.saved_cwd {
            data.session_binding = Some(
                SessionBinding::try_new(SessionBindingData {
                    cwd: cwd.clone(),
                    profile: "7c760adfbd40257e4483135922a52affb16ea89c077dc23b7310819b29398425"
                        .into(),
                })
                .unwrap(),
            );
        }
        store
            .save(&key(&test.saved_id), 0, &Checkpoint::try_new(data).unwrap())
            .await
            .unwrap();
        let before = store.load(&key(&test.saved_id)).await.unwrap().unwrap();
        let _owner = if test.live {
            Some(store.acquire(&key(&test.saved_id)).await.unwrap())
        } else {
            None
        };
        let outcome = runtime(store.clone(), model.clone(), 0)
            .invoke_task(
                task(Some(&test.requested_id), &test.cwd),
                CancellationToken::new(),
            )
            .await;
        let actual = match outcome {
            Ok((session, result)) => {
                assert_eq!(session, test.saved_id, "{}", test.name);
                assert_eq!(result.termination, Termination::FinalResponse);
                "accepted"
            }
            Err(Error::Conflict) => "live",
            Err(Error::Invalid(s)) => match s.as_str() {
                "unknown session" => "unknown",
                "session has no admission binding" => "unbound",
                "session working directory mismatch" => "cwd_mismatch",
                _ => panic!("{}: unexpected invalid {s}", test.name),
            },
            Err(error) => panic!("{}: unexpected {error:?}", test.name),
        };
        assert_eq!(actual, test.expected, "{}", test.name);
        assert_eq!(
            model.0.load(Ordering::SeqCst),
            usize::from(actual == "accepted"),
            "{}",
            test.name
        );
        if actual != "accepted" {
            assert_eq!(
                store.load(&key(&test.saved_id)).await.unwrap().unwrap(),
                before,
                "{}",
                test.name
            );
            if test.requested_id != test.saved_id {
                assert!(
                    store
                        .load(&key(&test.requested_id))
                        .await
                        .unwrap()
                        .is_none()
                );
            }
        }
        assert_eq!(
            store
                .load_revision(&key(&test.saved_id), before.revision)
                .await
                .unwrap(),
            before
        );
    }
}

#[tokio::test]
async fn task_json_reopens_a_bound_session_and_rejects_unknown_cwd_and_profile_without_output_history()
 {
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(temp.path()).unwrap());
    let model = Arc::new(Echo::default());
    let host = runtime(store.clone(), model.clone(), 0);
    let mut bytes = vec![];
    assert_eq!(
        host.invoke_task_json(task(None, "/project"), CancellationToken::new(), &mut bytes)
            .await
            .unwrap(),
        Termination::FinalResponse
    );
    let output = records(&bytes);
    assert_eq!(output[0]["type"], "session");
    assert_eq!(output[0]["cwd"], "/project");
    let session = output[0]["sessionId"].as_str().unwrap();
    assert!(session.starts_with("session-"));
    assert_eq!(
        output.last().unwrap(),
        &serde_json::json!({"type":"final", "text":"hello\n"})
    );
    let original = store.load(&key(session)).await.unwrap().unwrap();
    for (id, cwd, profile) in [
        ("absent", "/project", 0),
        (session, "/other", 0),
        (session, "/project", 1),
        (&format!(" {session} "), "/project", 0),
    ] {
        let mut bytes = vec![];
        assert!(
            runtime(store.clone(), model.clone(), profile)
                .invoke_task_json(task(Some(id), cwd), CancellationToken::new(), &mut bytes)
                .await
                .is_err()
        );
        assert_eq!(
            records(&bytes),
            vec![serde_json::json!({"type":"error","code":"runtime_error"})]
        );
        assert_eq!(store.load(&key(session)).await.unwrap().unwrap(), original);
    }
    let reopened = Arc::new(FileStore::try_new(temp.path()).unwrap());
    let mut bytes = vec![];
    runtime(reopened.clone(), model.clone(), 0)
        .invoke_task_json(
            task(Some(session), "/project"),
            CancellationToken::new(),
            &mut bytes,
        )
        .await
        .unwrap();
    assert_eq!(
        records(&bytes)
            .iter()
            .filter(|r| r["type"] == "text")
            .count(),
        1,
        "prior history replayed"
    );
    let latest = reopened.load(&key(session)).await.unwrap().unwrap();
    assert_eq!(latest.turn, 2);
    assert_eq!(latest.messages.len(), 4);
    assert_eq!(latest.session_binding, original.session_binding);
    assert_eq!(
        reopened
            .load_revision(&key(session), original.revision)
            .await
            .unwrap(),
        original
    );
    assert_eq!(model.0.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn invalid_tasks_do_not_create_sessions_and_legacy_sessions_are_not_relabelled() {
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(temp.path()).unwrap());
    let model = Arc::new(Echo::default());
    let host = runtime(store.clone(), model.clone(), 0);
    for data in [
        TaskData {
            task: " ".into(),
            ..task(None, "/project")
        },
        task(None, ""),
        task(Some(""), "/project"),
    ] {
        let mut bytes = vec![];
        assert!(
            host.invoke_task_json(data, CancellationToken::new(), &mut bytes)
                .await
                .is_err()
        );
        assert_eq!(
            records(&bytes),
            vec![serde_json::json!({"type":"error","code":"invalid_request"})]
        );
    }
    assert_eq!(model.0.load(Ordering::SeqCst), 0);
    host.invoke(
        InvocationData {
            session: "old".into(),
            prompt: Some("legacy".into()),
            ..Default::default()
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let before = store.load(&key("old")).await.unwrap().unwrap();
    assert!(
        matches!(host.invoke_task(task(Some("old"), "/project"), CancellationToken::new()).await, Err(Error::Invalid(ref s)) if s == "session has no admission binding")
    );
    assert_eq!(store.load(&key("old")).await.unwrap().unwrap(), before);
    // Generated identities always start independent conversations.
    let (a, _) = host
        .invoke_task(task(None, "/project"), CancellationToken::new())
        .await
        .unwrap();
    let (b, _) = host
        .invoke_task(task(None, "/project"), CancellationToken::new())
        .await
        .unwrap();
    assert_ne!(a, b);
    assert_eq!(store.load(&key(&a)).await.unwrap().unwrap().turn, 1);
    assert_eq!(store.load(&key(&b)).await.unwrap().unwrap().turn, 1);
}

#[derive(Debug, Clone)]
enum Command {
    Create { cwd: u8, profile: u8 },
    Adopt { slot: u8, cwd: u8, profile: u8 },
    Unknown,
    Legacy,
    Invalid,
}

struct GatedModel {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    calls: AtomicUsize,
}
#[async_trait]
impl Model for GatedModel {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        self.release.notified().await;
        ModelResponse::try_new(ModelResponseData {
            text: "answer".into(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn separate_runtime_and_store_instances_cannot_adopt_a_live_session() {
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(temp.path()).unwrap());
    let (session, _) = runtime(store.clone(), Arc::new(Echo::default()), 0)
        .invoke_task(task(None, "/p"), CancellationToken::new())
        .await
        .unwrap();
    let model = Arc::new(GatedModel {
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
        calls: AtomicUsize::new(0),
    });
    let owner = runtime(store.clone(), model.clone(), 0);
    let session_copy = session.clone();
    let running = tokio::spawn(async move {
        owner
            .invoke_task(task(Some(&session_copy), "/p"), CancellationToken::new())
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), model.entered.notified())
        .await
        .unwrap();
    let before = store.load(&key(&session)).await.unwrap().unwrap();
    let contender = runtime(
        Arc::new(FileStore::try_new(temp.path()).unwrap()),
        model.clone(),
        0,
    );
    let rejected = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        contender.invoke_task(task(Some(&session), "/p"), CancellationToken::new()),
    )
    .await
    .unwrap();
    assert!(matches!(rejected, Err(Error::Conflict)));
    assert_eq!(store.load(&key(&session)).await.unwrap().unwrap(), before);
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
    model.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let cp = store.load(&key(&session)).await.unwrap().unwrap();
    assert_eq!(cp.turn, 2);
    assert_eq!(cp.messages.len(), 4);
}
// The model contains only externally observable identity and accepted text pairs.
// It never uses production checkpoint state or validators to predict transitions.
struct Expected {
    id: String,
    cwd: u8,
    profile: u8,
    turns: u64,
    text: Vec<String>,
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(48))]
    #[test]
    fn task_admission_histories_survive_file_store_reopen(
        commands in proptest::collection::vec(
            proptest::prop_oneof![
                (0u8..2, 0u8..2).prop_map(|(cwd, profile)| Command::Create { cwd, profile }),
                (0u8..4, 0u8..2, 0u8..2).prop_map(|(slot, cwd, profile)| Command::Adopt { slot, cwd, profile }),
                proptest::strategy::Just(Command::Unknown),
                proptest::strategy::Just(Command::Legacy),
                proptest::strategy::Just(Command::Invalid),
            ], 1..17)
    ) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let model = Arc::new(Echo::default());
            let mut expected: Vec<Expected> = vec![];
            let mut history = vec![];
            let mut calls = 0;
            for (step, command) in commands.iter().enumerate() {
                let store = Arc::new(FileStore::try_new(temp.path()).unwrap());
                let (data, profile, error, target) = match command {
                    Command::Create { cwd, profile } => (task(None, &format!("/p{cwd}")), *profile, None, None),
                    Command::Adopt { slot, cwd, profile } => {
                        let target = if expected.is_empty() { None } else { Some(usize::from(*slot) % expected.len()) };
                        let id = target.map(|i| expected[i].id.as_str()).unwrap_or("missing");
                        let error = target.map(|i| &expected[i]).map(|s| {
                            if s.cwd != *cwd { Some("session working directory mismatch") }
                            else if s.profile != *profile { Some("session profile mismatch") }
                            else { None }
                        }).unwrap_or(Some("unknown session"));
                        (task(Some(id), &format!("/p{cwd}")), *profile, error, target)
                    }
                    Command::Unknown => (task(Some("missing"), "/p0"), 0, Some("unknown session"), None),
                    Command::Legacy => {
                        let id = format!("legacy-{step}");
                        runtime(store.clone(), model.clone(), 0).invoke(InvocationData { session: id.clone(), prompt: Some("hello\n".into()), ..Default::default() }, CancellationToken::new()).await.unwrap();
                        calls += 1;
                        let cp = store.load(&key(&id)).await.unwrap().unwrap();
                        history.push((key(&id), cp.revision, cp));
                        (task(Some(&id), "/p0"), 0, Some("session has no admission binding"), None)
                    }
                    Command::Invalid => (TaskData { task: " ".into(), ..task(None, "/p0") }, 0, Some("run input"), None),
                };
                let outcome = runtime(store.clone(), model.clone(), profile).invoke_task(data, CancellationToken::new()).await;
                if let Some(error) = error {
                    let actual = outcome.unwrap_err();
                    assert!(matches!(&actual, Error::Invalid(s) if s == error), "{step} {command:?}: {actual:?}");
                } else {
                    let (id, result) = outcome.unwrap();
                    assert_eq!(result.output, "hello\n");
                    assert_eq!(result.termination, Termination::FinalResponse);
                    calls += 1;
                    if let Some(index) = target {
                        assert_eq!(id, expected[index].id);
                        expected[index].turns += 1;
                        expected[index].text.extend(["hello\n".into(), "hello\n".into()]);
                    } else if let Command::Create { cwd, profile } = command {
                        assert!(expected.iter().all(|s| s.id != id));
                        expected.push(Expected { id, cwd: *cwd, profile: *profile, turns: 1, text: vec!["hello\n".into(); 2] });
                    }
                }
                assert_eq!(model.0.load(Ordering::SeqCst), calls, "{step} {command:?}");
                let reopened = FileStore::try_new(temp.path()).unwrap();
                for state in &expected {
                    let key = key(&state.id);
                    let cp = reopened.load(&key).await.unwrap().unwrap();
                    assert_eq!(cp.turn, state.turns, "{step} {command:?}");
                    assert_eq!(cp.revision, state.turns * 3);
                    assert_eq!(cp.session_binding.as_ref().unwrap().cwd, format!("/p{}", state.cwd));
                    let profile = [
                        "7c760adfbd40257e4483135922a52affb16ea89c077dc23b7310819b29398425",
                        "13efa3954af4091e2681c45cd40e5a9f1e023f15206772d3c1c96a547717575c",
                    ][usize::from(state.profile)];
                    assert_eq!(cp.session_binding.as_ref().unwrap().profile, profile);
                    assert!(cp.messages.iter().enumerate().all(|(i, m)| if i % 2 == 0 { matches!(m.as_ref(), MessageData::User { .. }) } else { matches!(m.as_ref(), MessageData::Assistant { .. }) }));
                    let text: Vec<_> = cp.messages.iter().map(|m| match m.as_ref() { MessageData::User { text } | MessageData::Assistant { text, .. } => text.clone(), _ => panic!("unexpected tool") }).collect();
                    assert_eq!(text, state.text);
                    assert_eq!(serde_json::from_slice::<Checkpoint>(&serde_json::to_vec(&cp).unwrap()).unwrap(), cp);
                    for revision in 1..=cp.revision {
                        let old = reopened.load_revision(&key, revision).await.unwrap();
                        assert_eq!(old.session_binding, cp.session_binding);
                        history.push((key.clone(), revision, old));
                    }
                }
                for (key, revision, checkpoint) in &history {
                    assert_eq!(&reopened.load_revision(key, *revision).await.unwrap(), checkpoint, "immutable history changed at {step} {command:?}");
                }
                assert!(reopened.load(&key("missing")).await.unwrap().is_none());
            }
        });
    }
}
