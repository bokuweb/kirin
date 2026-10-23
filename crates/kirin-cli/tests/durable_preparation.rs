use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::{FileStore, MemoryStore};
use std::sync::Arc;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("durable preparation deadline")
}
fn runtime(store: Arc<dyn CheckpointStore>) -> Runtime {
    Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        3,
    )
    .unwrap()
}
fn key(session: &str) -> String {
    Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: session.into(),
    })
    .unwrap()
    .key()
    .unwrap()
}
fn admission(mode: SessionMode, cwd: &str) -> SessionAdmission {
    SessionAdmission::try_new(SessionAdmissionData {
        mode,
        binding: SessionBinding::try_new(SessionBindingData {
            cwd: cwd.into(),
            profile: digest("test-profile"),
        })
        .unwrap(),
    })
    .unwrap()
}
fn input(session: &str) -> InvocationData {
    InvocationData {
        session: session.into(),
        prompt: Some("hello".into()),
        ..Default::default()
    }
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

#[tokio::test]
async fn create_then_resume_preserves_history_and_excludes_other_store_instances() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(FileStore::try_new(directory.path()).unwrap());
    let other_store = Arc::new(FileStore::try_new(directory.path()).unwrap());
    let host = runtime(store.clone());
    let created = host
        .try_prepare_durable_session(
            "one".into(),
            admission(SessionMode::Create, "/a"),
            |setup| async move {
                let checkpoint = setup.checkpoint().expect("detached creation checkpoint");
                assert_eq!(checkpoint.revision, 0);
                assert_eq!(checkpoint.turn, 0);
                assert!(checkpoint.created_at_ms.is_some());
                assert_eq!(checkpoint.session_scope.as_ref().unwrap().session, "one");
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            },
        )
        .unwrap();
    deadline(created.ready()).await.unwrap();
    let initial = store.load(&key("one")).await.unwrap().unwrap();
    assert_eq!(initial.revision, 1);
    assert_eq!(initial.turn, 0);
    assert!(initial.created_at_ms.is_some());
    assert_eq!(initial.session_binding.as_ref().unwrap().cwd, "/a");
    assert!(matches!(
        other_store.acquire(&key("one")).await,
        Err(Error::Conflict)
    ));
    assert_eq!(
        host.invoke(input("one"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    let saved = store.load(&key("one")).await.unwrap().unwrap();
    assert_eq!(saved.turn, 1);
    assert_eq!(saved.created_at_ms, initial.created_at_ms);
    deadline(created.dispose()).await.unwrap();
    assert_eq!(store.load(&key("one")).await.unwrap(), Some(saved.clone()));
    host.shutdown().await.unwrap();

    let reopened = runtime(other_store.clone());
    let resumed = reopened
        .try_prepare_durable_session(
            "one".into(),
            admission(SessionMode::Adopt, "/a"),
            move |setup| async move {
                assert_eq!(setup.checkpoint(), Some(&saved));
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            },
        )
        .unwrap();
    deadline(resumed.ready()).await.unwrap();
    reopened
        .invoke(input("one"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        other_store.load(&key("one")).await.unwrap().unwrap().turn,
        2
    );
    resumed.dispose().await.unwrap();
    reopened.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_setup_and_commit_leave_no_creation_and_release_the_lease() {
    for mode in 0..3 {
        let store = Arc::new(MemoryStore::default());
        let host = runtime(store.clone());
        let preparation = host
            .try_prepare_durable_session(
                "one".into(),
                admission(SessionMode::Create, "/a"),
                move |setup| async move {
                    if mode == 0 {
                        return Err(Error::Adapter("setup rejected".into()));
                    }
                    setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_commit(move || {
                            if mode == 1 {
                                return Err(Error::Adapter("commit rejected".into()));
                            }
                            panic!("commit panic")
                        })
                },
            )
            .unwrap();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Integrity)
        ));
        assert!(store.load(&key("one")).await.unwrap().is_none());
        drop(store.acquire(&key("one")).await.unwrap());
        preparation.dispose().await.unwrap();
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn staged_create_holds_write_ownership_and_stays_unpublished_until_commit() {
    let store = Arc::new(MemoryStore::default());
    let host = runtime(store.clone());
    let release = Arc::new(Notify::new());
    let entered = Arc::new(Notify::new());
    let preparation = host
        .try_prepare_durable_session("one".into(), admission(SessionMode::Create, "/a"), {
            let entered = entered.clone();
            let release = release.clone();
            move |setup| async move {
                entered.notify_one();
                release.notified().await;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    deadline(entered.notified()).await;
    assert!(matches!(
        store.acquire(&key("one")).await,
        Err(Error::Conflict)
    ));
    assert!(store.load(&key("one")).await.unwrap().is_none());
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    release.notify_one();
    deadline(preparation.ready()).await.unwrap();
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

#[path = "support/durable_model.rs"]
mod durable_model;
#[path = "support/durable_parent.rs"]
mod durable_parent;
#[path = "support/durable_races.rs"]
mod durable_races;
#[path = "support/durable_repair.rs"]
mod durable_repair;
