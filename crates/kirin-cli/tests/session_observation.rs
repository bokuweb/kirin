use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

struct GateModel {
    entered: Semaphore,
    release: Semaphore,
}
impl Default for GateModel {
    fn default() -> Self {
        Self {
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
        }
    }
}
#[async_trait]
impl Model for GateModel {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        ModelResponse::try_new(ModelResponseData {
            text: "reply".into(),
            ..Default::default()
        })
    }
}
struct Reader {
    store: Arc<MemoryStore>,
    fail: AtomicBool,
    calls: AtomicUsize,
}
#[async_trait]
impl SessionReader for Reader {
    async fn read(&self, query: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::Adapter("unavailable".into()));
        }
        self.store
            .load(&query.scope.key()?)
            .await?
            .map(|checkpoint| {
                SessionSnapshot::try_new(SessionSnapshotData {
                    scope: query.scope.clone(),
                    checkpoint,
                })
            })
            .transpose()
    }
}
fn setup() -> (Runtime, Arc<GateModel>, Arc<Reader>) {
    let store = Arc::new(MemoryStore::default());
    let model = Arc::new(GateModel::default());
    let runtime = Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "help".into(),
            budget: Budget::default(),
        },
        model.clone(),
        Arc::new(McpTools::default()),
        store.clone(),
        None,
    )
    .unwrap();
    (
        runtime,
        model,
        Arc::new(Reader {
            store,
            fail: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
        }),
    )
}
async fn start(
    runtime: &Runtime,
    model: &GateModel,
    prompt: String,
) -> tokio::task::JoinHandle<Result<RunResult>> {
    let runtime = runtime.clone();
    let task = tokio::spawn(async move {
        runtime
            .invoke(
                InvocationData {
                    session: "s".into(),
                    prompt: Some(prompt),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
    });
    model.entered.acquire().await.unwrap().forget();
    task
}
async fn finish(task: tokio::task::JoinHandle<Result<RunResult>>, model: &GateModel) {
    model.release.add_permits(1);
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn live_cut_bypasses_failed_storage_and_remains_detached_after_completion() {
    let (runtime, model, reader) = setup();
    let task = start(&runtime, &model, "first".into()).await;
    reader.fail.store(true, Ordering::SeqCst);
    let before = reader
        .store
        .load(&runtime_scope().key().unwrap())
        .await
        .unwrap()
        .unwrap();
    let cut = runtime
        .observe_session("s", reader.as_ref())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cut.source, SessionObservationSource::Live);
    assert_eq!(cut.checkpoint, before);
    assert_eq!(reader.calls.load(Ordering::SeqCst), 0);
    finish(task, &model).await;
    assert_eq!(cut.checkpoint, before);
    assert!(runtime.observe_session("s", reader.as_ref()).await.is_err());
    reader.fail.store(false, Ordering::SeqCst);
    let cold = runtime
        .observe_session("s", reader.as_ref())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cold.source, SessionObservationSource::Durable);
    assert!(cold.checkpoint.revision > cut.checkpoint.revision);
    runtime.shutdown().await.unwrap();
}
fn runtime_scope() -> Scope {
    Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "s".into(),
    })
    .unwrap()
}
struct ColdGate {
    entered: Semaphore,
    release: Semaphore,
    outcome: u8,
}
#[async_trait]
impl SessionReader for ColdGate {
    async fn read(&self, _: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        match self.outcome {
            0 => Ok(None),
            1 => Err(Error::Integrity),
            _ => {
                let scope = runtime_scope();
                let mut checkpoint = Checkpoint::default().try_bind_session(&scope)?.into_data();
                checkpoint.revision = 1;
                SessionSnapshot::try_new(SessionSnapshotData {
                    scope,
                    checkpoint: Checkpoint::try_new(checkpoint)?,
                })
                .map(Some)
            }
        }
    }
}
#[tokio::test]
async fn live_attachment_during_cold_read_wins_over_all_cold_outcomes() {
    for outcome in 0..3 {
        let (runtime, model, _) = setup();
        let gate = Arc::new(ColdGate {
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
            outcome,
        });
        let query = tokio::spawn({
            let runtime = runtime.clone();
            let gate = gate.clone();
            async move { runtime.observe_session("s", gate.as_ref()).await }
        });
        gate.entered.acquire().await.unwrap().forget();
        let task = start(&runtime, &model, "attached".into()).await;
        gate.release.add_permits(1);
        let cut = query.await.unwrap().unwrap().unwrap();
        assert_eq!(cut.source, SessionObservationSource::Live);
        assert_eq!(cut.scope, runtime_scope());
        assert!(
            cut.checkpoint
                .messages
                .iter()
                .any(|m| matches!(m, Message::User { text } if text == "attached"))
        );
        finish(task, &model).await;
        runtime.shutdown().await.unwrap();
    }
}
#[test]
fn observation_construction_and_deserialization_enforce_source_and_scope() {
    let scope = runtime_scope();
    let checkpoint = Checkpoint::default().try_bind_session(&scope).unwrap();
    let live = SessionObservation::try_new(SessionObservationData {
        source: SessionObservationSource::Live,
        scope: scope.clone(),
        checkpoint,
    })
    .unwrap();
    let mut value = serde_json::to_value(&live).unwrap();
    value["source"] = "durable".into();
    assert!(serde_json::from_value::<SessionObservation>(value).is_err());
    let mut value = serde_json::to_value(&live).unwrap();
    value["scope"]["session"] = "other".into();
    assert!(serde_json::from_value::<SessionObservation>(value).is_err());
    assert!(
        SessionSnapshot::try_new(SessionSnapshotData {
            scope,
            checkpoint: live.checkpoint.clone()
        })
        .is_err()
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn live_and_cold_reads_follow_independent_run_histories(commands in prop::collection::vec(0u8..5, 1..25)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (runtime, model, reader) = setup();
            let mut running = None;
            let mut completed = 0u64;
            let mut unavailable = false;
            for command in commands {
                match command {
                    0 if running.is_none() => running = Some(start(&runtime, &model, format!("turn {}", completed + 1)).await),
                    1 if running.is_some() => { finish(running.take().unwrap(), &model).await; completed += 1; },
                    2 => { unavailable = !unavailable; reader.fail.store(unavailable, Ordering::SeqCst); },
                    3 => assert!(runtime.observe_session("", reader.as_ref()).await.is_err()),
                    _ => {},
                }
                let calls = reader.calls.load(Ordering::SeqCst);
                let cut = runtime.observe_session("s", reader.as_ref()).await;
                if running.is_none() && unavailable {
                    assert!(matches!(cut, Err(Error::Adapter(_))));
                } else if completed == 0 && running.is_none() {
                    assert!(cut.unwrap().is_none());
                } else {
                    let cut = cut.unwrap().unwrap();
                    assert_eq!(cut.source, if running.is_some() { SessionObservationSource::Live } else { SessionObservationSource::Durable });
                    assert_eq!(cut.checkpoint.turn, completed + u64::from(running.is_some()));
                    let users = cut.checkpoint.messages.iter().filter(|m| matches!(m, Message::User { .. })).count();
                    assert_eq!(users as u64, completed + u64::from(running.is_some()));
                    assert_eq!(serde_json::from_value::<SessionObservation>(serde_json::to_value(&cut).unwrap()).unwrap(), cut);
                }
                assert_eq!(reader.calls.load(Ordering::SeqCst) - calls, usize::from(running.is_none()));
            }
            if let Some(task) = running { finish(task, &model).await; }
            runtime.shutdown().await.unwrap();
        });
    }
}

struct InitialStore {
    store: MemoryStore,
    fail_load: bool,
    loaded: Semaphore,
    allow_load: Semaphore,
    saving: Semaphore,
    allow_save: Semaphore,
}
#[async_trait]
impl CheckpointStore for InitialStore {
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
        self.store.acquire(key).await
    }
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
        self.loaded.add_permits(1);
        self.allow_load.acquire().await.unwrap().forget();
        if self.fail_load {
            return Err(Error::Adapter("initialization failed".into()));
        }
        self.store.load(key).await
    }
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64> {
        if expected == 0 {
            self.saving.add_permits(1);
            self.allow_save.acquire().await.unwrap().forget();
        }
        self.store.save(key, expected, checkpoint).await
    }
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
        self.store.load_revision(key, revision).await
    }
}
#[tokio::test]
async fn initialization_wait_can_be_dropped_and_initial_cut_precedes_first_commit() {
    let store = Arc::new(InitialStore {
        store: MemoryStore::default(),
        fail_load: false,
        loaded: Semaphore::new(0),
        allow_load: Semaphore::new(0),
        saving: Semaphore::new(0),
        allow_save: Semaphore::new(0),
    });
    let model = Arc::new(GateModel::default());
    let runtime = Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "help".into(),
            budget: Budget::default(),
        },
        model.clone(),
        Arc::new(McpTools::default()),
        store.clone(),
        None,
    )
    .unwrap();
    let task = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime
                .invoke(
                    InvocationData {
                        session: "s".into(),
                        prompt: Some("first".into()),
                        ..Default::default()
                    },
                    CancellationToken::new(),
                )
                .await
        }
    });
    store.loaded.acquire().await.unwrap().forget();
    let (_, _, reader) = setup();
    reader.fail.store(true, Ordering::SeqCst);
    let mut query = Box::pin(runtime.observe_session("s", reader.as_ref()));
    assert!(futures::poll!(&mut query).is_pending());
    assert_eq!(reader.calls.load(Ordering::SeqCst), 0);
    drop(query);
    store.allow_load.add_permits(1);
    store.saving.acquire().await.unwrap().forget();
    let cut = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        runtime.observe_session("s", reader.as_ref()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(cut.source, SessionObservationSource::Live);
    assert_eq!(cut.checkpoint.revision, 0);
    assert!(cut.checkpoint.messages.is_empty());
    assert_eq!(reader.calls.load(Ordering::SeqCst), 0);
    store.allow_save.add_permits(1);
    model.entered.acquire().await.unwrap().forget();
    finish(task, &model).await;
    assert_eq!(cut.checkpoint.revision, 0);
    runtime.shutdown().await.unwrap();
}
struct ForeignReader;
#[async_trait]
impl SessionReader for ForeignReader {
    async fn read(&self, _: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        let scope = Scope::try_new(ScopeData {
            principal: "bob".into(),
            tenant: "private".into(),
            session: "s".into(),
        })?;
        let mut checkpoint = Checkpoint::default().try_bind_session(&scope)?.into_data();
        checkpoint.revision = 1;
        SessionSnapshot::try_new(SessionSnapshotData {
            scope,
            checkpoint: Checkpoint::try_new(checkpoint)?,
        })
        .map(Some)
    }
}
#[tokio::test]
async fn foreign_adapter_results_fail_closed() {
    let (runtime, _, reader) = setup();
    assert!(matches!(
        runtime.observe_session("s", &ForeignReader).await,
        Err(Error::Integrity)
    ));
    assert!(runtime.observe_session(" ", reader.as_ref()).await.is_err());
    assert_eq!(reader.calls.load(Ordering::SeqCst), 0);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_initialization_releases_waiters_to_cold_fallback() {
    let store = Arc::new(InitialStore {
        store: MemoryStore::default(),
        fail_load: true,
        loaded: Semaphore::new(0),
        allow_load: Semaphore::new(0),
        saving: Semaphore::new(0),
        allow_save: Semaphore::new(0),
    });
    let runtime = Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "help".into(),
            budget: Budget::default(),
        },
        Arc::new(GateModel::default()),
        Arc::new(McpTools::default()),
        store.clone(),
        None,
    )
    .unwrap();
    let task = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime
                .invoke(
                    InvocationData {
                        session: "s".into(),
                        prompt: Some("first".into()),
                        ..Default::default()
                    },
                    CancellationToken::new(),
                )
                .await
        }
    });
    store.loaded.acquire().await.unwrap().forget();
    let (_, _, reader) = setup();
    let mut query = Box::pin(runtime.observe_session("s", reader.as_ref()));
    assert!(futures::poll!(&mut query).is_pending());
    assert_eq!(reader.calls.load(Ordering::SeqCst), 0);
    store.allow_load.add_permits(1);
    assert!(matches!(task.await.unwrap(), Err(Error::Adapter(_))));
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), query)
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    assert_eq!(reader.calls.load(Ordering::SeqCst), 1);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn real_file_store_live_observation_ignores_corrupt_head_without_repair() {
    use kirin_store::{FileStore, FileStoreReader};
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(directory.path()).unwrap());
    let reader = FileStoreReader::try_new(directory.path()).unwrap();
    let model = Arc::new(GateModel::default());
    let runtime = Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "help".into(),
            budget: Budget::default(),
        },
        model.clone(),
        Arc::new(McpTools::default()),
        store.clone(),
        None,
    )
    .unwrap();
    let task = start(&runtime, &model, "live despite corrupt storage".into()).await;
    let scope = runtime_scope();
    let key = scope.key().unwrap();
    let checkpoint = store.load(&key).await.unwrap().unwrap();
    assert!(matches!(store.acquire(&key).await, Err(Error::Conflict)));
    let revision_path = store.revision_path(&key, checkpoint.revision);
    let revision_bytes = std::fs::read(&revision_path).unwrap();
    let head_path = revision_path.parent().unwrap().join("head.json");
    let head_bytes = std::fs::read(&head_path).unwrap();
    std::fs::write(&head_path, b"corrupt head").unwrap();
    let query = SessionQuery::try_new(SessionQueryData {
        scope,
        revision: None,
    })
    .unwrap();
    assert!(reader.read(&query).await.is_err());
    let cut = runtime
        .observe_session("s", &reader)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cut.source, SessionObservationSource::Live);
    assert_eq!(cut.checkpoint, checkpoint);
    assert_eq!(std::fs::read(&head_path).unwrap(), b"corrupt head");
    assert_eq!(std::fs::read(&revision_path).unwrap(), revision_bytes);
    std::fs::write(&head_path, head_bytes).unwrap();
    finish(task, &model).await;
    let cold = runtime
        .observe_session("s", &reader)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cold.source, SessionObservationSource::Durable);
    assert!(cold.checkpoint.revision > cut.checkpoint.revision);
    runtime.shutdown().await.unwrap();
}
