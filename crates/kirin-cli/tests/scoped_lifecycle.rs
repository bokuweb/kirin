use async_trait::async_trait;
use kirin_cli::{
    HostData, Runtime, ScopedSessionLifecycle, SessionLifecycle, SessionLifecycleEvent,
    SessionLifecycleKind as Kind,
};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_runtime::{RuntimeScope, ScopedRuntime};
use kirin_skills::SkillLayer;
use kirin_store::MemoryStore;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Log = Arc<Mutex<Vec<(usize, Kind)>>>;
struct Listener {
    id: usize,
    log: Log,
    fail: Option<Kind>,
    panic: bool,
}
#[async_trait]
impl SessionLifecycle for Listener {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        self.log.lock().unwrap().push((self.id, event.kind()));
        if self.fail == Some(event.kind()) {
            assert!(!self.panic, "listener panic");
            return Err(Error::Adapter("listener failed".into()));
        }
        Ok(())
    }
}
struct FactoryPanic {
    log: Log,
    fail: Kind,
}
// Exercise a panic before an async-trait callback even returns its future.
impl SessionLifecycle for FactoryPanic {
    fn on_event<'life0, 'async_trait>(
        &'life0 self,
        event: SessionLifecycleEvent,
        _: CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.log.lock().unwrap().push((1, event.kind()));
        assert_ne!(event.kind(), self.fail, "callback factory panic");
        Box::pin(async { Ok(()) })
    }
}
fn listener(id: usize, log: &Log) -> Arc<dyn SessionLifecycle> {
    Arc::new(Listener {
        id,
        log: log.clone(),
        fail: None,
        panic: false,
    })
}
fn owner(runtime: &ScopedRuntime, path: &[&str]) -> RuntimeScope {
    runtime
        .try_scope(
            SkillLayer::try_new(path.iter().map(|s| (*s).into()).collect()).unwrap(),
            256,
        )
        .unwrap()
}
fn host(store: Arc<MemoryStore>) -> Runtime {
    Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        1,
    )
    .unwrap()
}
struct Answer;
#[async_trait]
impl Model for Answer {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: "ready".into(),
            ..Default::default()
        })
    }
}
fn prepare(host: &Runtime, observer: ScopedSessionLifecycle) -> kirin_cli::SessionPreparation {
    host.try_prepare_session("one".into(), move |setup| async move {
        setup
            .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
            .try_with_lifecycle(Arc::new(observer))
    })
    .unwrap()
}
fn expected(ids: &[usize]) -> Vec<(usize, Kind)> {
    [
        Kind::SessionCreated,
        Kind::AgentCreated,
        Kind::AgentDisposed,
        Kind::SessionDisposed,
    ]
    .into_iter()
    .flat_map(|kind| ids.iter().map(move |id| (*id, kind)))
    .collect()
}

#[tokio::test]
async fn routes_upward_in_registration_order_and_tracks_rebind_and_exact_removal() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime
        .try_anonymous_registry::<dyn SessionLifecycle>(8)
        .unwrap();
    let global = owner(&runtime, &[]);
    let a = owner(&runtime, &["a"]);
    let b = owner(&runtime, &["b"]);
    let child = owner(&runtime, &["child"]);
    let below = owner(&runtime, &["child", "below"]);
    let binding = runtime
        .topology()
        .bind_parent(
            ScopePath::try_new(vec!["child".into()]).unwrap(),
            ScopePath::try_new(vec!["a".into()]).unwrap(),
        )
        .unwrap();
    let log = Log::default();
    let first = child.append_value(&registry, listener(3, &log)).unwrap();
    global.append_value(&registry, listener(0, &log)).unwrap();
    a.append_value(&registry, listener(1, &log)).unwrap();
    b.append_value(&registry, listener(2, &log)).unwrap();
    below.append_value(&registry, listener(4, &log)).unwrap();
    let adapter = ScopedSessionLifecycle::try_new(&registry, &child).unwrap();
    let host = host(Arc::new(MemoryStore::default()));
    let p = prepare(&host, adapter.clone());
    p.ready().await.unwrap();
    p.dispose().await.unwrap();
    assert_eq!(*log.lock().unwrap(), expected(&[3, 0, 1]));
    log.lock().unwrap().clear();
    assert!(first.dispose().unwrap());
    child.append_value(&registry, listener(5, &log)).unwrap();
    assert!(!first.dispose().unwrap());
    binding
        .rebind(ScopePath::try_new(vec!["b".into()]).unwrap())
        .unwrap();
    let p = prepare(&host, adapter);
    p.ready().await.unwrap();
    p.dispose().await.unwrap();
    assert_eq!(*log.lock().unwrap(), expected(&[0, 2, 5]));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn foreign_subject_rejected_and_adapter_does_not_retain_listener_owner() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime
        .try_anonymous_registry::<dyn SessionLifecycle>(1)
        .unwrap();
    let foreign_runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let foreign = owner(&foreign_runtime, &[]);
    assert!(matches!(
        ScopedSessionLifecycle::try_new(&registry, &foreign),
        Err(Error::Invalid(_))
    ));
    let subject = owner(&runtime, &["one"]);
    let log = Log::default();
    subject.append_value(&registry, listener(1, &log)).unwrap();
    let adapter = ScopedSessionLifecycle::try_new(&registry, &subject).unwrap();
    drop(subject);
    let host = host(Arc::new(MemoryStore::default()));
    let p = prepare(&host, adapter);
    p.ready().await.unwrap();
    p.dispose().await.unwrap();
    assert!(log.lock().unwrap().is_empty());
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn creation_failure_stops_serial_dispatch_but_disposal_failure_never_starves_observers() {
    for mode in 0..3 {
        for fail in [
            Kind::SessionCreated,
            Kind::AgentCreated,
            Kind::AgentDisposed,
            Kind::SessionDisposed,
        ] {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let registry = runtime
                .try_anonymous_registry::<dyn SessionLifecycle>(3)
                .unwrap();
            let subject = owner(&runtime, &[]);
            let log = Log::default();
            subject.append_value(&registry, listener(0, &log)).unwrap();
            let failing: Arc<dyn SessionLifecycle> = if mode == 2 {
                Arc::new(FactoryPanic {
                    log: log.clone(),
                    fail,
                })
            } else {
                Arc::new(Listener {
                    id: 1,
                    log: log.clone(),
                    fail: Some(fail),
                    panic: mode == 1,
                })
            };
            subject.append_value(&registry, failing).unwrap();
            subject.append_value(&registry, listener(2, &log)).unwrap();
            let host = host(Arc::new(MemoryStore::default()));
            let p = prepare(
                &host,
                ScopedSessionLifecycle::try_new(&registry, &subject).unwrap(),
            );
            let creation = matches!(fail, Kind::SessionCreated | Kind::AgentCreated);
            assert_eq!(p.ready().await.is_err(), creation);
            assert_eq!(p.dispose().await.is_err(), !creation);
            let mut want = expected(&[0, 1, 2]);
            if creation {
                want.retain(|(id, kind)| !(*id == 2 && *kind == fail));
                if fail == Kind::SessionCreated {
                    want.retain(|(_, kind)| {
                        !matches!(kind, Kind::AgentCreated | Kind::AgentDisposed)
                    });
                }
            }
            assert_eq!(*log.lock().unwrap(), want, "{fail:?}, mode={mode}");
            assert_eq!(host.shutdown().await.is_err(), !creation);
        }
    }
}

struct Pause {
    log: Log,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait]
impl SessionLifecycle for Pause {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        self.log.lock().unwrap().push((0, event.kind()));
        if event.kind() == Kind::SessionCreated {
            self.entered.notify_one();
            self.release.notified().await;
        }
        Ok(())
    }
}
async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("notification deadline")
}
#[tokio::test]
async fn accepted_snapshot_survives_owner_close_and_later_edges_see_new_listeners() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime
        .try_anonymous_registry::<dyn SessionLifecycle>(3)
        .unwrap();
    let global = owner(&runtime, &[]);
    let subject = owner(&runtime, &["one"]);
    let log = Log::default();
    let pause = Arc::new(Pause {
        log: log.clone(),
        entered: Default::default(),
        release: Default::default(),
    });
    global.append_value(&registry, pause.clone()).unwrap();
    let second = listener(1, &log);
    let retained = Arc::downgrade(&second);
    subject.append_value(&registry, second).unwrap();
    let host = host(Arc::new(MemoryStore::default()));
    let p = prepare(
        &host,
        ScopedSessionLifecycle::try_new(&registry, &subject).unwrap(),
    );
    deadline(pause.entered.notified()).await;
    subject.dispose().await.unwrap();
    assert!(
        retained.upgrade().is_some(),
        "accepted snapshot retains its callbacks"
    );
    global.append_value(&registry, listener(2, &log)).unwrap();
    pause.release.notify_one();
    deadline(p.ready()).await.unwrap();
    assert!(retained.upgrade().is_none());
    deadline(p.dispose()).await.unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            (0, Kind::SessionCreated),
            (1, Kind::SessionCreated),
            (0, Kind::AgentCreated),
            (2, Kind::AgentCreated),
            (0, Kind::AgentDisposed),
            (2, Kind::AgentDisposed),
            (0, Kind::SessionDisposed),
            (2, Kind::SessionDisposed),
        ]
    );
    host.shutdown().await.unwrap();
}

#[derive(Clone, Debug)]
enum Command {
    Append(usize, usize),
    Remove(usize),
    Close(usize),
    Replace(usize),
    Rebind(usize),
}
fn command() -> impl proptest::strategy::Strategy<Value = Command> {
    use proptest::prelude::*;
    prop_oneof![
        5 => (0..4usize, 0..8usize).prop_map(|(node, slot)| Command::Append(node, slot)),
        3 => (0..8usize).prop_map(Command::Remove),
        1 => (0..4usize).prop_map(Command::Close),
        2 => (0..4usize).prop_map(Command::Replace),
        2 => (0..3usize).prop_map(Command::Rebind),
    ]
}
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn public_listener_histories_match_independent_model(commands in proptest::collection::vec(command(), 1..33)) {
        let executor = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        executor.block_on(async {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let registry = runtime.try_anonymous_registry::<dyn SessionLifecycle>(64).unwrap();
            let paths: [&[&str]; 4] = [&[], &["a"], &["b"], &["child"]];
            let mut owners: Vec<_> = paths.iter().map(|path| owner(&runtime, path)).collect();
            let path = |node: usize| ScopePath::try_new(paths[node].iter().map(|s| (*s).into()).collect()).unwrap();
            let binding = runtime.topology().bind_parent(path(3), path(0)).unwrap();
            let adapters: Vec<_> = owners.iter().map(|owner| ScopedSessionLifecycle::try_new(&registry, owner).unwrap()).collect();
            let mut receipts = vec![None; 8];
            let mut receipt_ids = [None; 8];
            let mut closed = [false; 4];
            // Pure model: only publication order, owner identity and routing edge.
            let mut entries: Vec<(usize, usize)> = vec![];
            let mut parent = 0;
            let store = Arc::new(MemoryStore::default());
            let host = host(store.clone());
            let log = Log::default();
            for (step, command) in commands.iter().enumerate() {
                let context = format!("step {step}: {command:?}");
                match *command {
                    Command::Append(node, slot) => {
                        let actual = owners[node].append_value(&registry, listener(step, &log));
                        if closed[node] {
                            assert!(matches!(actual, Err(Error::Cancelled)), "{context}");
                        } else {
                            receipts[slot] = Some(actual.unwrap());
                            receipt_ids[slot] = Some(step);
                            entries.push((step, node));
                        }
                    }
                    Command::Remove(slot) => {
                        if let Some(receipt) = &receipts[slot] {
                            let want = entries.iter().any(|(id, _)| Some(*id) == receipt_ids[slot]);
                            assert_eq!(receipt.dispose().unwrap(), want, "{context}");
                            entries.retain(|(id, _)| Some(*id) != receipt_ids[slot]);
                        }
                    }
                    Command::Close(node) | Command::Replace(node) => {
                        owners[node].dispose().await.unwrap();
                        entries.retain(|(_, n)| *n != node);
                        closed[node] = true;
                        if matches!(command, Command::Replace(_)) {
                            owners[node] = owner(&runtime, paths[node]);
                            closed[node] = false;
                        }
                    }
                    Command::Rebind(node) => {
                        binding.rebind(path(node)).unwrap();
                        parent = node;
                    }
                }
                for (node, adapter) in adapters.iter().enumerate() {
                    let ids: Vec<_> = entries.iter().filter(|(_, n)| {
                        *n == 0 || *n == node || (node == 3 && *n == parent)
                    }).map(|(id, _)| *id).collect();
                    let p = prepare(&host, adapter.clone());
                    deadline(p.ready()).await.unwrap();
                    deadline(p.dispose()).await.unwrap();
                    assert_eq!(*log.lock().unwrap(), expected(&ids), "{context}, subject {node}");
                    log.lock().unwrap().clear();
                }
                // Process-local listener operations must not invent checkpoints.
                let key = Scope::try_new(ScopeData { principal: "alice".into(), tenant: "team".into(), session: "one".into() }).unwrap().key().unwrap();
                assert!(store.load(&key).await.unwrap().is_none(), "{context}");
            }
            host.shutdown().await.unwrap();
        });
    }
}
