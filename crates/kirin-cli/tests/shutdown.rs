use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime, TaskData};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

fn runtime(model: Arc<dyn Model>, store: Arc<MemoryStore>) -> Runtime {
    Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        model,
        Arc::new(McpTools::default()),
        store,
        None,
    )
    .unwrap()
}
fn input(session: &str) -> InvocationData {
    InvocationData {
        session: session.into(),
        prompt: Some("hello".into()),
        ..Default::default()
    }
}
struct Blocked {
    entered: Semaphore,
    panic: Notify,
}
#[async_trait]
impl Model for Blocked {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.entered.add_permits(1);
        self.panic.notified().await;
        panic!("model task panic")
    }
}
fn model() -> Arc<Blocked> {
    Arc::new(Blocked {
        entered: Semaphore::new(0),
        panic: Notify::new(),
    })
}
async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("shutdown deadline")
}

#[tokio::test]
async fn shutdown_is_permanent_shared_and_rejects_every_invocation_entry_point() {
    let runtime = runtime(model(), Arc::new(MemoryStore::default()));
    runtime.shutdown().await.unwrap();
    runtime.clone().shutdown().await.unwrap();
    assert!(matches!(
        runtime.invoke(input("new"), CancellationToken::new()).await,
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        runtime.try_stream(input("new"), CancellationToken::new()),
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        runtime
            .invoke_task(
                TaskData {
                    task: "hello".into(),
                    session_id: None,
                    cwd: "/tmp".into()
                },
                CancellationToken::new()
            )
            .await,
        Err(Error::Cancelled)
    ));
}

#[tokio::test]
async fn shutdown_cancels_and_joins_detached_runs_across_sessions() {
    let model = model();
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model.clone(), store.clone());
    for session in ["one", "two"] {
        drop(
            runtime
                .try_stream(input(session), CancellationToken::new())
                .unwrap(),
        );
    }
    deadline(model.entered.acquire_many(2))
        .await
        .unwrap()
        .forget();
    let (a, b) = tokio::join!(runtime.shutdown(), runtime.shutdown());
    a.unwrap();
    b.unwrap();
    for session in ["one", "two"] {
        assert!(!runtime.cancel(session.into()).unwrap());
        let scope = Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: session.into(),
        })
        .unwrap();
        assert!(store.load(&scope.key().unwrap()).await.unwrap().is_some());
    }
}

#[tokio::test]
async fn panicking_detached_run_releases_shutdown_with_stable_failure() {
    let model = model();
    let runtime = runtime(model.clone(), Arc::new(MemoryStore::default()));
    let mut stream = runtime
        .try_stream(input("panic"), CancellationToken::new())
        .unwrap();
    deadline(model.entered.acquire()).await.unwrap().forget();
    model.panic.notify_one();
    deadline(async { while stream.recv().await.is_some() {} }).await;
    assert!(matches!(
        deadline(runtime.shutdown()).await,
        Err(Error::Integrity)
    ));
    assert!(matches!(runtime.shutdown().await, Err(Error::Integrity)));
}

#[test]
fn executor_shutdown_before_first_worker_poll_is_reported() {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let runtime = runtime(model(), Arc::new(MemoryStore::default()));
    {
        let _entered = executor.enter();
        drop(
            runtime
                .try_stream(input("unpolled"), CancellationToken::new())
                .unwrap(),
        );
    }
    drop(executor);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            assert!(matches!(
                deadline(runtime.shutdown()).await,
                Err(Error::Integrity)
            ));
            assert!(matches!(runtime.shutdown().await, Err(Error::Integrity)));
        });
}

#[tokio::test]
async fn ordinary_failed_invocation_does_not_poison_shutdown() {
    let store = Arc::new(MemoryStore::default());
    let runtime = runtime(model(), store.clone());
    let scope = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "busy".into(),
    })
    .unwrap();
    let lease = store.acquire(&scope.key().unwrap()).await.unwrap();
    assert!(matches!(
        runtime
            .invoke(input("busy"), CancellationToken::new())
            .await,
        Err(Error::Conflict)
    ));
    runtime.shutdown().await.unwrap();
    drop(lease);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_admission_and_shutdown_never_leave_an_unjoined_run() {
    for _ in 0..64 {
        let runtime = runtime(model(), Arc::new(MemoryStore::default()));
        let start = Arc::new(tokio::sync::Barrier::new(2));
        let peer = runtime.clone();
        let gate = start.clone();
        let admission = tokio::spawn(async move {
            gate.wait().await;
            peer.try_stream(input("race"), CancellationToken::new())
        });
        start.wait().await;
        deadline(runtime.shutdown()).await.unwrap();
        match admission.await.unwrap() {
            Ok(stream) => drop(stream),
            Err(Error::Cancelled) => {}
            Err(error) => panic!("unexpected admission: {error}"),
        }
        assert!(!runtime.cancel("race".into()).unwrap());
        assert!(matches!(
            runtime.try_stream(input("late"), CancellationToken::new()),
            Err(Error::Cancelled)
        ));
        deadline(runtime.shutdown()).await.unwrap();
    }
}

struct Echo;
#[async_trait]
impl Model for Echo {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: request
                .messages
                .iter()
                .rev()
                .find_map(|message| match message.as_ref() {
                    MessageData::User { text } if text.starts_with("step-") => Some(text.clone()),
                    _ => None,
                })
                .unwrap(),
            ..Default::default()
        })
    }
}

#[derive(Clone, Debug)]
enum Command {
    Run(usize, usize),
    Invalid(usize),
    Close(usize),
    Clone(usize, usize),
    Replace(usize),
}
fn commands() -> impl proptest::strategy::Strategy<Value = Vec<Command>> {
    use proptest::prelude::*;
    proptest::collection::vec(
        prop_oneof![
            5 => (0usize..3, 0usize..2).prop_map(|(a,b)| Command::Run(a,b)),
            1 => (0usize..3).prop_map(Command::Invalid),
            2 => (0usize..3).prop_map(Command::Close),
            2 => (0usize..3, 0usize..3).prop_map(|(a,b)| Command::Clone(a,b)),
            2 => (0usize..3).prop_map(Command::Replace),
        ],
        1..61,
    )
}
#[derive(Default)]
struct Expected {
    closed: bool,
    prompts: [Vec<String>; 2],
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn runtime_lifetimes_match_independent_history(commands in commands()) {
        let executor = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        executor.block_on(async {
            let mut stores = (0..3).map(|_| Arc::new(MemoryStore::default())).collect::<Vec<_>>();
            let mut runtimes = stores.iter().map(|store| runtime(Arc::new(Echo), store.clone())).collect::<Vec<_>>();
            let mut expected = (0..3).map(|_| Expected::default()).collect::<Vec<_>>();
            let mut identity = [0usize,1,2];
            for (step, command) in commands.iter().enumerate() {
                match *command {
                    Command::Run(slot, session) => {
                        let generation = identity[slot];
                        let prompt = format!("step-{step}");
                        let mut data = input(&format!("session-{session}"));
                        data.prompt = Some(prompt.clone());
                        let result = runtimes[slot].clone().invoke(data, CancellationToken::new()).await;
                        if expected[generation].closed {
                            proptest::prop_assert!(matches!(result, Err(Error::Cancelled)), "step {} {:?}: {:?}", step, command, result);
                        } else {
                            let result = result.unwrap();
                            proptest::prop_assert_eq!(&result.output, &prompt, "step {} {:?}", step, command);
                            expected[generation].prompts[session].push(prompt);
                        }
                    },
                    Command::Invalid(slot) => {
                        let result = runtimes[slot].invoke(input(""), CancellationToken::new()).await;
                        proptest::prop_assert!(matches!(result, Err(Error::Invalid(_))), "step {} {:?}", step, command);
                    },
                    Command::Close(slot) => {
                        runtimes[slot].clone().shutdown().await.unwrap();
                        expected[identity[slot]].closed = true;
                    },
                    Command::Clone(source, destination) => {
                        runtimes[destination] = runtimes[source].clone();
                        identity[destination] = identity[source];
                    },
                    Command::Replace(slot) => {
                        let store = Arc::new(MemoryStore::default());
                        runtimes[slot] = runtime(Arc::new(Echo), store.clone());
                        identity[slot] = expected.len();
                        stores.push(store);
                        expected.push(Expected::default());
                    },
                }
                for (generation, store) in stores.iter().enumerate() {
                    for session in 0..2 {
                        let scope = Scope::try_new(ScopeData { principal:"alice".into(), tenant:"team".into(), session:format!("session-{session}") }).unwrap();
                        let checkpoint = store.load(&scope.key().unwrap()).await.unwrap();
                        let prompts = checkpoint.as_ref().map(|cp| cp.messages.iter().filter_map(|message| match message.as_ref() {
                            MessageData::User { text } => Some(text.clone()), _ => None,
                        }).collect::<Vec<_>>()).unwrap_or_default();
                        proptest::prop_assert_eq!(&prompts, &expected[generation].prompts[session], "step {} {:?}, generation {}, session {}", step, command, generation, session);
                    }
                }
            }
            Ok(())
        })?;
    }
}
