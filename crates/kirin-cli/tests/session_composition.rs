use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn host(principal: &str) -> HostData {
    HostData {
        principal: principal.into(),
        tenant: "team".into(),
        system: "Help".into(),
        budget: Budget::default(),
    }
}
fn input(session: &str) -> InvocationData {
    InvocationData {
        session: session.into(),
        prompt: Some("hello".into()),
        ..Default::default()
    }
}
struct Tagged(String);
#[async_trait]
impl Model for Tagged {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: self.0.clone(),
            ..Default::default()
        })
    }
}
fn tagged(tag: &str) -> Arc<dyn Model> {
    Arc::new(Tagged(tag.into()))
}

#[tokio::test]
async fn registration_is_checked_bounded_exact_and_host_bound() {
    let store = Arc::new(MemoryStore::default());
    assert!(Runtime::try_new_scoped(host(""), store.clone(), 1).is_err());
    for capacity in [0, 4097, usize::MAX] {
        assert!(Runtime::try_new_scoped(host("alice"), store.clone(), capacity).is_err());
    }
    let runtime = Runtime::try_new_scoped(host("alice"), store.clone(), 1).unwrap();
    let tools = Arc::new(McpTools::default());
    assert!(
        runtime
            .register_session("".into(), tagged("invalid"), tools.clone(), None)
            .is_err()
    );
    assert!(matches!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await,
        Err(Error::Invalid(_))
    ));
    let old = runtime
        .register_session("same".into(), tagged("old"), tools.clone(), None)
        .unwrap();
    assert!(matches!(
        runtime.register_session("same".into(), tagged("duplicate"), tools.clone(), None),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        runtime.register_session("other".into(), tagged("overflow"), tools.clone(), None),
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "old"
    );
    assert!(old.dispose().unwrap());
    let new = runtime
        .register_session("same".into(), tagged("new"), tools.clone(), None)
        .unwrap();
    assert!(!old.dispose().unwrap());
    drop(old);
    assert_eq!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "new"
    );

    // A shared checkpoint store and equal session ids cannot share host bindings.
    let other = Runtime::try_new_scoped(host("bob"), store.clone(), 1).unwrap();
    assert!(matches!(
        other.invoke(input("same"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    let _other = other
        .register_session("same".into(), tagged("bob"), tools, None)
        .unwrap();
    assert_eq!(
        other
            .invoke(input("same"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "bob"
    );
    for (principal, expected) in [("alice", "new"), ("bob", "bob")] {
        let key = Scope::try_new(ScopeData {
            principal: principal.into(),
            tenant: "team".into(),
            session: "same".into(),
        })
        .unwrap()
        .key()
        .unwrap();
        let checkpoint = store.load(&key).await.unwrap().unwrap();
        assert!(format!("{:?}", checkpoint.messages).contains(expected));
    }
    drop(new);
    assert!(matches!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await,
        Err(Error::Invalid(_))
    ));
    runtime.shutdown().await.unwrap();
    assert!(matches!(
        runtime.register_session(
            "same".into(),
            tagged("closed"),
            Arc::new(McpTools::default()),
            None
        ),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await,
        Err(Error::Cancelled)
    ));
}

#[tokio::test]
async fn accepted_run_retains_its_composition_through_replacement() {
    use tokio::sync::Semaphore;
    struct Blocked {
        entered: Semaphore,
        release: Semaphore,
    }
    #[async_trait]
    impl Model for Blocked {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
            ModelResponse::try_new(ModelResponseData {
                text: "accepted".into(),
                ..Default::default()
            })
        }
    }
    let runtime =
        Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 1).unwrap();
    let model = Arc::new(Blocked {
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
    });
    let tools = Arc::new(McpTools::default());
    let old = runtime
        .register_session("same".into(), model.clone(), tools.clone(), None)
        .unwrap();
    let worker_runtime = runtime.clone();
    let worker = tokio::spawn(async move {
        worker_runtime
            .invoke(input("same"), CancellationToken::new())
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), model.entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    old.dispose().unwrap();
    let _new = runtime
        .register_session("same".into(), tagged("replacement"), tools, None)
        .unwrap();
    assert!(matches!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await,
        Err(Error::Conflict)
    ));
    model.release.add_permits(1);
    assert_eq!(worker.await.unwrap().unwrap().output, "accepted");
    assert_eq!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "replacement"
    );
}

#[path = "support/session_composition_model.rs"]
mod state_machine;

#[tokio::test]
async fn real_scoped_skills_and_mcp_resources_reach_only_their_session() {
    use kirin_mcp::{McpResourceProvider, McpResourceRequest};
    use kirin_runtime::ScopedRuntime;
    use kirin_skills::{SkillCandidate, SkillLayer, SkillObservation, SkillProvider};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    struct Provider(&'static str);
    impl Provider {
        fn skill(&self) -> ActiveSkill {
            ActiveSkill::try_new(ActiveSkillData {
                resource_directory: None,
                info: SkillInfo::try_new(SkillInfoData {
                    display_name: None,
                    name: "research".into(),
                    description: self.0.into(),
                    digest: digest(self.0),
                    model_invocable: true,
                    user_invocable: true,
                })
                .unwrap(),
                instructions: self.0.into(),
                allowed_tools: vec![],
                references: vec![],
            })
            .unwrap()
        }
    }
    impl SkillProvider for Provider {
        fn list(&self) -> Result<SkillObservation> {
            SkillObservation::try_new(
                vec![SkillCandidate::try_new(
                    self.skill().info.clone(),
                    "shared".into(),
                    0.0,
                    Value::Null,
                )?],
                true,
            )
        }
        fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
            Ok(self.skill())
        }
        fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
            Ok(self.0.into())
        }
    }
    #[async_trait]
    impl McpResourceProvider for Provider {
        async fn request(&self, _: &McpResourceRequest, _: CancellationToken) -> Result<Value> {
            Ok(json!({"provider": self.0}))
        }
    }
    struct RecordingModel {
        name: &'static str,
        requests: Mutex<Vec<ModelRequest>>,
    }
    #[async_trait]
    impl Model for RecordingModel {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            let user = request
                .messages
                .iter()
                .rposition(|m| matches!(m.as_ref(), MessageData::User { text } if text == "hello"));
            let tool = request
                .messages
                .iter()
                .rposition(|m| matches!(m.as_ref(), MessageData::Tool { .. }));
            let calls = if tool > user {
                vec![]
            } else {
                vec![ToolCall::try_call(
                    &format!("read-{}", self.requests.lock().unwrap().len()),
                    "read_mcp_resource",
                    json!({"server":"docs","uri":"docs://same"}),
                )?]
            };
            self.requests.lock().unwrap().push(request);
            ModelResponse::try_new(ModelResponseData {
                text: if calls.is_empty() {
                    self.name.into()
                } else {
                    String::new()
                },
                calls,
                ..Default::default()
            })
        }
    }
    let composition = ScopedRuntime::try_new(3, 0).unwrap();
    let runtime =
        Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 2).unwrap();
    let mut owners = vec![];
    let mut registrations = vec![];
    let mut models = vec![];
    for (session, body) in [("a", "ALPHA_BODY"), ("b", "BETA_BODY")] {
        let owner = composition
            .try_scope(SkillLayer::try_new(vec![session.into()]).unwrap(), 2)
            .unwrap();
        owner
            .register_skill_provider("shared", Arc::new(Provider(body)))
            .unwrap();
        owner
            .register_resource("docs", Arc::new(Provider(body)))
            .unwrap();
        let model = Arc::new(RecordingModel {
            name: body,
            requests: Mutex::new(vec![]),
        });
        registrations.push(
            runtime
                .register_session(
                    session.into(),
                    model.clone(),
                    Arc::new(owner.resources().unwrap()),
                    Some(Arc::new(owner.skills())),
                )
                .unwrap(),
        );
        let mut data = input(session);
        data.skills = vec!["research".into()];
        assert_eq!(
            runtime
                .invoke(data, CancellationToken::new())
                .await
                .unwrap()
                .output,
            body
        );
        let requests = model.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            assert!(request.system.contains(body), "{}", request.system);
            assert!(!request.system.contains(if session == "a" {
                "BETA_BODY"
            } else {
                "ALPHA_BODY"
            }));
        }
        assert!(requests[1].messages.iter().any(|m| matches!(m.as_ref(), MessageData::Tool { result, .. } if result.data() == json!({"provider":body}))));
        drop(requests);
        owners.push(owner);
        models.push(model);
    }
    // Closing one prepared scope removes its live contributions without touching its sibling.
    owners[0].dispose().await.unwrap();
    assert!(
        owners[0]
            .resources()
            .unwrap()
            .catalog()
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(owners[1].skills().observe().unwrap().catalog().len(), 1);
    assert_eq!(
        runtime
            .invoke(input("b"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "BETA_BODY"
    );
    assert_eq!(models[0].requests.lock().unwrap().len(), 2);
    runtime.shutdown().await.unwrap();
    for registration in registrations {
        assert!(!registration.dispose().unwrap());
    }
    owners[1].dispose().await.unwrap();
}

#[tokio::test]
async fn validation_failure_and_reentrant_cleanup_do_not_publish_or_deadlock() {
    use std::sync::{Mutex, Weak};
    struct InvalidTools;
    #[async_trait]
    impl Toolbox for InvalidTools {
        fn instructions(&self) -> Result<String> {
            Ok("x".repeat(200_001))
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            Err(Error::Integrity)
        }
    }
    struct Reentrant {
        runtime: Runtime,
        dropped: Arc<Mutex<bool>>,
    }
    impl Drop for Reentrant {
        fn drop(&mut self) {
            assert!(!self.runtime.cancel("same".into()).unwrap());
            *self.dropped.lock().unwrap() = true;
        }
    }
    #[async_trait]
    impl Toolbox for Reentrant {
        fn instructions(&self) -> Result<String> {
            assert!(!self.runtime.cancel("same".into())?);
            Ok(String::new())
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            Ok(ToolResult::text("unused"))
        }
    }
    let runtime =
        Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 1).unwrap();
    assert!(
        runtime
            .register_session("same".into(), tagged("bad"), Arc::new(InvalidTools), None)
            .is_err()
    );
    assert!(matches!(
        runtime
            .invoke(input("same"), CancellationToken::new())
            .await,
        Err(Error::Invalid(_))
    ));
    let dropped = Arc::new(Mutex::new(false));
    let tools = Arc::new(Reentrant {
        runtime: runtime.clone(),
        dropped: dropped.clone(),
    });
    let weak: Weak<Reentrant> = Arc::downgrade(&tools);
    let registration = runtime
        .register_session("same".into(), tagged("valid"), tools, None)
        .unwrap();
    assert!(registration.dispose().unwrap());
    assert!(*dropped.lock().unwrap());
    assert!(
        weak.upgrade().is_none(),
        "disposer must not retain adapters"
    );
    let registration = runtime
        .register_session(
            "same".into(),
            tagged("shutdown"),
            Arc::new(Reentrant {
                runtime: runtime.clone(),
                dropped: dropped.clone(),
            }),
            None,
        )
        .unwrap();
    runtime.shutdown().await.unwrap();
    assert!(!registration.dispose().unwrap());
}

#[test]
fn simultaneous_publication_has_one_winner() {
    use std::sync::Barrier;
    struct Prepared(Arc<Barrier>);
    #[async_trait]
    impl Toolbox for Prepared {
        fn instructions(&self) -> Result<String> {
            self.0.wait();
            Ok(String::new())
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            Err(Error::Integrity)
        }
    }
    for _ in 0..64 {
        let runtime =
            Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 1).unwrap();
        // Both validations reach the final host callback before publication.
        let barrier = Arc::new(Barrier::new(2));
        let mut workers = vec![];
        for tag in ["left", "right"] {
            let runtime = runtime.clone();
            let barrier = barrier.clone();
            workers.push(std::thread::spawn(move || {
                runtime.register_session(
                    "same".into(),
                    tagged(tag),
                    Arc::new(Prepared(barrier)),
                    None,
                )
            }));
        }
        let results: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|r| matches!(r, Err(Error::Conflict)))
                .count(),
            1
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_joins_release_of_an_unregistered_runs_adapters() {
    assert_shutdown_joins_run_adapter_release(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_joins_adapter_release_while_a_run_unwinds() {
    assert_shutdown_joins_run_adapter_release(true).await;
}

async fn assert_shutdown_joins_run_adapter_release(panics: bool) {
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    use tokio::sync::Semaphore;
    struct Held {
        panics: bool,
        entered: Arc<Semaphore>,
        complete: Arc<Semaphore>,
        dropping: Arc<Semaphore>,
        release_drop: Mutex<mpsc::Receiver<()>>,
    }
    impl Drop for Held {
        fn drop(&mut self) {
            self.dropping.add_permits(1);
            self.release_drop
                .get_mut()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }
    }
    #[async_trait]
    impl Model for Held {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            self.entered.add_permits(1);
            self.complete.acquire().await.unwrap().forget();
            assert!(!self.panics, "model failed before releasing its adapters");
            ModelResponse::try_new(ModelResponseData {
                text: "done".into(),
                ..Default::default()
            })
        }
    }
    let runtime =
        Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 1).unwrap();
    let entered = Arc::new(Semaphore::new(0));
    let complete = Arc::new(Semaphore::new(0));
    let dropping = Arc::new(Semaphore::new(0));
    let (release, release_drop) = mpsc::channel();
    let registration = runtime
        .register_session(
            "same".into(),
            Arc::new(Held {
                panics,
                entered: entered.clone(),
                complete: complete.clone(),
                dropping: dropping.clone(),
                release_drop: Mutex::new(release_drop),
            }),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let worker_runtime = runtime.clone();
    let worker = tokio::spawn(async move {
        worker_runtime
            .invoke(input("same"), CancellationToken::new())
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), entered.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    registration.dispose().unwrap();
    complete.add_permits(1);
    tokio::time::timeout(Duration::from_secs(5), dropping.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let shutdown = tokio::time::timeout(Duration::from_millis(25), runtime.shutdown()).await;
    release.send(()).unwrap();
    assert!(
        shutdown.is_err(),
        "shutdown must join the run's final adapter release"
    );
    let result = worker.await.unwrap();
    if panics {
        assert!(result.is_err());
        assert!(matches!(runtime.shutdown().await, Err(Error::Integrity)));
    } else {
        result.unwrap();
        runtime.shutdown().await.unwrap();
    }
}

#[test]
fn shared_runtime_rejects_session_registration() {
    let runtime = Runtime::try_new(
        host("alice"),
        tagged("shared"),
        Arc::new(McpTools::default()),
        Arc::new(MemoryStore::default()),
        None,
    )
    .unwrap();
    assert!(matches!(
        runtime.register_session(
            "same".into(),
            tagged("session"),
            Arc::new(McpTools::default()),
            None
        ),
        Err(Error::Invalid(_))
    ));
}

#[test]
fn a_registration_handle_retains_neither_host_nor_adapters() {
    let tools = Arc::new(McpTools::default());
    let weak = Arc::downgrade(&tools);
    let runtime =
        Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 1).unwrap();
    let registration = runtime
        .register_session("same".into(), tagged("weak"), tools, None)
        .unwrap();
    drop(runtime);
    assert!(weak.upgrade().is_none());
    assert!(!registration.dispose().unwrap());
}

#[tokio::test]
async fn unregistered_invocations_never_access_persistence() {
    struct UnreachableStore;
    #[async_trait]
    impl CheckpointStore for UnreachableStore {
        async fn acquire(&self, _: &str) -> Result<Box<dyn SessionLease>> {
            panic!("unregistered acquire")
        }
        async fn load(&self, _: &str) -> Result<Option<Checkpoint>> {
            panic!("unregistered load")
        }
        async fn save(&self, _: &str, _: u64, _: &Checkpoint) -> Result<u64> {
            panic!("unregistered save")
        }
        async fn load_revision(&self, _: &str, _: u64) -> Result<Checkpoint> {
            panic!("unregistered history")
        }
    }
    let runtime = Runtime::try_new_scoped(host("alice"), Arc::new(UnreachableStore), 4096).unwrap();
    assert!(matches!(
        runtime
            .invoke(input("missing"), CancellationToken::new())
            .await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        runtime.try_stream(input("missing"), CancellationToken::new()),
        Err(Error::Invalid(_))
    ));
    runtime.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_shutdown_joins_registered_adapter_release() {
    use std::{
        sync::{Mutex, mpsc},
        time::Duration,
    };
    use tokio::sync::Semaphore;
    struct Held {
        dropping: Arc<Semaphore>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Drop for Held {
        fn drop(&mut self) {
            self.dropping.add_permits(1);
            self.release
                .get_mut()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }
    }
    #[async_trait]
    impl Model for Held {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            Err(Error::Integrity)
        }
    }
    let runtime =
        Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 1).unwrap();
    let dropping = Arc::new(Semaphore::new(0));
    let (release, receiver) = mpsc::channel();
    let _registration = runtime
        .register_session(
            "same".into(),
            Arc::new(Held {
                dropping: dropping.clone(),
                release: Mutex::new(receiver),
            }),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let first_runtime = runtime.clone();
    let first = tokio::spawn(async move { first_runtime.shutdown().await });
    tokio::time::timeout(Duration::from_secs(5), dropping.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    let second = tokio::time::timeout(Duration::from_millis(25), runtime.shutdown()).await;
    release.send(()).unwrap();
    first.await.unwrap().unwrap();
    assert!(
        second.is_err(),
        "every shutdown must join registered adapter release"
    );
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn registered_adapter_release_panic_persistently_fails_shutdown() {
    struct Panics;
    impl Drop for Panics {
        fn drop(&mut self) {
            panic!("adapter release failed");
        }
    }
    #[async_trait]
    impl Model for Panics {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            Err(Error::Integrity)
        }
    }
    let runtime =
        Runtime::try_new_scoped(host("alice"), Arc::new(MemoryStore::default()), 1).unwrap();
    let _registration = runtime
        .register_session(
            "same".into(),
            Arc::new(Panics),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    let first_runtime = runtime.clone();
    // Destructors may panic; every waiter must see the persistent cleanup failure.
    assert!(matches!(
        tokio::spawn(async move { first_runtime.shutdown().await })
            .await
            .unwrap(),
        Err(Error::Integrity)
    ));
    assert!(matches!(runtime.shutdown().await, Err(Error::Integrity)));
}
