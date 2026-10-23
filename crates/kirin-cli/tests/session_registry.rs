use async_trait::async_trait;
use kirin_cli::{
    HostData, Runtime, SessionLifecycle, SessionLifecycleEvent, SessionLifecycleKind,
    SessionLifecycleRegistry, SessionPreparation, SessionRef,
};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use proptest::prelude::*;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn runtime() -> Runtime {
    runtime_on(Arc::new(MemoryStore::default()))
}
fn runtime_on(store: Arc<dyn CheckpointStore>) -> Runtime {
    Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store,
        4,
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
async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("registry deadline")
}
async fn prepare(host: &Runtime, id: &str, parent: Option<SessionRef>) -> SessionPreparation {
    let preparation = host
        .try_prepare_session(id.into(), move |setup| async move {
            let adapters =
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?;
            match parent {
                Some(parent) => adapters.try_with_parent(&parent),
                None => Ok(adapters),
            }
        })
        .unwrap();
    deadline(preparation.ready()).await.unwrap();
    preparation
}
fn ids(refs: &[SessionRef]) -> Vec<&str> {
    refs.iter()
        .map(|session| session.scope().session.as_str())
        .collect()
}

#[tokio::test]
async fn ownership_uses_exact_host_and_generation_and_preserves_publication_order() {
    let host = runtime();
    let parent = prepare(&host, "z-parent", None).await;
    let old = host.get_session("z-parent").unwrap().unwrap();
    let child = prepare(&host, "a-child", Some(old.clone())).await;
    let child_ref = host.get_session("a-child").unwrap().unwrap();
    assert_eq!(ids(&host.sessions().unwrap()), ["z-parent", "a-child"]);
    assert_eq!(host.root_sessions().unwrap(), vec![old.clone()]);
    assert!(host.is_session_owned_by(&child_ref, &old).unwrap());
    deadline(parent.dispose()).await.unwrap();
    // Disposing an owner neither closes nor promotes its independently owned child.
    assert_eq!(ids(&host.sessions().unwrap()), ["a-child"]);
    assert!(host.root_sessions().unwrap().is_empty());
    assert!(host.is_session_owned_by(&child_ref, &old).unwrap());
    let replacement = prepare(&host, "z-parent", None).await;
    let new = host.get_session("z-parent").unwrap().unwrap();
    assert_ne!(old, new);
    assert_eq!(ids(&host.sessions().unwrap()), ["a-child", "z-parent"]);
    assert_eq!(host.root_sessions().unwrap(), vec![new.clone()]);
    assert!(!host.is_session_owned_by(&child_ref, &new).unwrap());
    assert!(!host.is_session_owned_by(&old, &new).unwrap());
    // A checked parent reference keeps its exact identity even after detachment.
    let grandchild = prepare(&host, "b-child", Some(old.clone())).await;
    let grandchild_ref = host.get_session("b-child").unwrap().unwrap();
    assert!(host.is_session_owned_by(&grandchild_ref, &old).unwrap());
    let foreign = runtime();
    let foreign_parent = prepare(&foreign, "z-parent", None).await;
    let foreign_ref = foreign.get_session("z-parent").unwrap().unwrap();
    assert_ne!(foreign_ref, new);
    assert!(matches!(
        host.is_session_owned_by(&child_ref, &foreign_ref),
        Err(Error::Invalid(_))
    ));
    let rejected = host
        .try_prepare_session("foreign".into(), move |setup| async move {
            let adapters =
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?;
            assert!(matches!(
                adapters.try_with_parent(&foreign_ref),
                Err(Error::Invalid(_))
            ));
            Err(Error::Adapter("expected rejection".into()))
        })
        .unwrap();
    assert!(matches!(
        deadline(rejected.ready()).await,
        Err(Error::Integrity)
    ));
    assert!(host.get_session("foreign").unwrap().is_none());
    deadline(child.dispose()).await.unwrap();
    assert!(!host.is_session_owned_by(&child_ref, &old).unwrap());
    deadline(grandchild.dispose()).await.unwrap();
    deadline(replacement.dispose()).await.unwrap();
    deadline(foreign_parent.dispose()).await.unwrap();
}

#[tokio::test]
async fn registration_references_do_not_own_adapters_or_registration() {
    let host = runtime();
    assert!(matches!(host.get_session(""), Err(Error::Invalid(_))));
    let model = Arc::new(Answer);
    let weak = Arc::downgrade(&model);
    let registration = host
        .register_session(
            "one".into(),
            model.clone(),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    drop(model);
    let old = registration.session().clone();
    assert_eq!(host.get_session("one").unwrap(), Some(old.clone()));
    assert_eq!(host.root_sessions().unwrap(), vec![old.clone()]);
    assert!(registration.dispose().unwrap());
    assert!(weak.upgrade().is_none());
    let replacement = host
        .register_session(
            "one".into(),
            Arc::new(Answer),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    assert_ne!(old, *replacement.session());
    drop(registration);
    assert_eq!(
        host.sessions().unwrap(),
        vec![replacement.session().clone()]
    );
    deadline(host.shutdown()).await.unwrap();
    assert!(host.sessions().unwrap().is_empty());
    assert!(!replacement.dispose().unwrap());
}

#[tokio::test]
async fn durable_resume_preserves_history_without_inheriting_previous_live_ownership() {
    let store = Arc::new(MemoryStore::default());
    let host = runtime_on(store.clone());
    let parent = prepare(&host, "parent", None).await;
    let parent_ref = host.get_session("parent").unwrap().unwrap();
    let key = Scope::try_new(ScopeData {
        principal: "alice".into(),
        tenant: "team".into(),
        session: "child".into(),
    })
    .unwrap()
    .key()
    .unwrap();
    let mut original = None;
    let mut old = None;
    for mode in [SessionMode::Create, SessionMode::Adopt] {
        let reference = parent_ref.clone();
        let child = host
            .try_prepare_durable_session(
                "child".into(),
                SessionAdmission::try_new(SessionAdmissionData {
                    mode,
                    binding: SessionBinding::try_new(SessionBindingData {
                        cwd: "/work".into(),
                        profile: digest("profile"),
                    })
                    .unwrap(),
                })
                .unwrap(),
                move |setup| async move {
                    let adapters = setup.try_adapters(
                        Arc::new(Answer),
                        Arc::new(McpTools::default()),
                        None,
                    )?;
                    if mode == SessionMode::Create {
                        let adapters = adapters.try_with_parent(&reference)?;
                        assert!(matches!(
                            adapters.try_with_parent(&reference),
                            Err(Error::Invalid(_))
                        ));
                        // Rejected duplicate consumed only the builder, not setup or history.
                        setup
                            .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                            .try_with_parent(&reference)
                    } else {
                        Ok(adapters)
                    }
                },
            )
            .unwrap();
        deadline(child.ready()).await.unwrap();
        let current = host.get_session("child").unwrap().unwrap();
        assert_eq!(
            host.is_session_owned_by(&current, &parent_ref).unwrap(),
            mode == SessionMode::Create
        );
        let checkpoint = store.load(&key).await.unwrap().unwrap();
        if mode == SessionMode::Create {
            original = Some(checkpoint.clone());
            old = Some(current.clone());
            assert_eq!(host.root_sessions().unwrap(), vec![parent_ref.clone()]);
        } else {
            assert_ne!(old.as_ref(), Some(&current));
            assert_eq!(
                host.root_sessions().unwrap(),
                vec![parent_ref.clone(), current]
            );
            assert_eq!(Some(&checkpoint), original.as_ref());
        }
        deadline(child.dispose()).await.unwrap();
        assert_eq!(store.load(&key).await.unwrap(), original);
    }
    deadline(parent.dispose()).await.unwrap();
}

struct Observer {
    host: Runtime,
    observed: Arc<Mutex<Vec<SessionRef>>>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
    fail: bool,
}
#[async_trait]
impl SessionLifecycle for Observer {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        let current = self.host.get_session(&event.scope().session)?;
        if matches!(
            event.kind(),
            SessionLifecycleKind::SessionCreated | SessionLifecycleKind::AgentCreated
        ) {
            self.observed.lock().unwrap().push(event.session().clone());
            assert_eq!(current.as_ref(), Some(event.session()));
            if event.kind() == SessionLifecycleKind::AgentCreated {
                self.entered.notify_one();
                deadline(self.release.notified()).await;
                if self.fail {
                    return Err(Error::Adapter("creation rejected".into()));
                }
            }
        } else {
            assert!(current.is_none(), "detached before disposal announcement");
            assert_eq!(self.observed.lock().unwrap().first(), Some(event.session()));
        }
        Ok(())
    }
}

#[tokio::test]
async fn registry_publication_and_detachment_bracket_announcements_and_joined_cleanup() {
    for (fail, shutdown) in [(false, false), (false, true), (true, false)] {
        let host = runtime();
        let observed = Arc::new(Mutex::new(vec![]));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let cleaning = Arc::new(Notify::new());
        let cleaned = Arc::new(Notify::new());
        let preparation = host
            .try_prepare_session("one".into(), {
                let observer = Arc::new(Observer {
                    host: host.clone(),
                    observed: observed.clone(),
                    entered: entered.clone(),
                    release: release.clone(),
                    fail,
                });
                let cleaning = cleaning.clone();
                let cleaned = cleaned.clone();
                move |setup| async move {
                    setup
                        .scope()
                        .try_effect(move |effect| async move {
                            effect.defer(move || async move {
                                cleaning.notify_one();
                                deadline(cleaned.notified()).await;
                                Ok(())
                            })?;
                            Ok(())
                        })?
                        .ready()
                        .await?;
                    setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_lifecycle(observer)
                }
            })
            .unwrap();
        deadline(entered.notified()).await;
        let reference = host.get_session("one").unwrap().unwrap();
        assert_eq!(
            *observed.lock().unwrap(),
            vec![reference.clone(), reference.clone()]
        );
        release.notify_one();
        if !fail {
            deadline(preparation.ready()).await.unwrap();
        }
        let ready = preparation.clone();
        let closing = tokio::spawn({
            let host = host.clone();
            async move {
                if shutdown {
                    host.shutdown().await
                } else {
                    preparation.dispose().await
                }
            }
        });
        deadline(cleaning.notified()).await;
        assert_eq!(host.get_session("one").unwrap(), Some(reference));
        assert!(!closing.is_finished());
        cleaned.notify_one();
        deadline(closing).await.unwrap().unwrap();
        assert_eq!(deadline(ready.ready()).await.is_err(), fail);
        assert!(host.sessions().unwrap().is_empty());
    }
}

#[tokio::test]
async fn retained_reference_cannot_keep_preparation_alive_after_final_handle_drop() {
    let host = runtime();
    let preparation = prepare(&host, "one", None).await;
    let reference = host.get_session("one").unwrap().unwrap();
    drop(preparation);
    deadline(async {
        while host.get_session("one").unwrap().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(host.sessions().unwrap().is_empty());
    let replacement = prepare(&host, "one", None).await;
    assert_ne!(host.get_session("one").unwrap(), Some(reference));
    deadline(replacement.dispose()).await.unwrap();
}

#[derive(Clone, Debug)]
enum Command {
    Start(u8, u8),
    Close(u8),
    OldClose(u8),
    Shutdown,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        18 => (0u8..3, 0u8..5).prop_map(|(id, parent)| Command::Start(id, parent)),
        10 => (0u8..3).prop_map(Command::Close),
        6 => (0u8..3).prop_map(Command::OldClose),
        1 => Just(Command::Shutdown),
    ]
}
// Independent oracle: chronological generations and immutable optional owners.
// References outlive registrations; owner lookup never resolves a session id.
#[derive(Debug)]
struct Expected {
    id: u8,
    generation: usize,
    parent: Option<usize>,
}
#[derive(Default)]
struct EventLog(Mutex<Vec<SessionLifecycleEvent>>);
#[async_trait]
impl SessionLifecycle for EventLog {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        assert_eq!(event.scope(), event.session().scope());
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}

#[tokio::test]
async fn retained_events_identify_exact_generations_without_retaining_host_or_adapters() {
    let events = Arc::new(EventLog::default());
    let mut issued = vec![];
    for _ in 0..2 {
        let store = Arc::new(MemoryStore::default());
        let weak_store = Arc::downgrade(&store);
        let host = runtime_on(store);
        for _ in 0..2 {
            let model = Arc::new(Answer);
            let weak_model = Arc::downgrade(&model);
            let observer = events.clone();
            let preparation = host
                .try_prepare_session("one".into(), move |setup| async move {
                    setup
                        .try_adapters(model, Arc::new(McpTools::default()), None)?
                        .try_with_lifecycle(observer)
                })
                .unwrap();
            deadline(preparation.ready()).await.unwrap();
            let reference = host.get_session("one").unwrap().unwrap();
            assert!(
                issued.iter().all(|old: &SessionRef| {
                    old != &reference && old.scope() == reference.scope()
                })
            );
            deadline(preparation.dispose()).await.unwrap();
            assert!(host.get_session("one").unwrap().is_none());
            assert!(weak_model.upgrade().is_none());
            issued.push(reference);
        }
        deadline(host.shutdown()).await.unwrap();
        drop(host);
        assert!(
            weak_store.upgrade().is_none(),
            "retained events kept host alive"
        );
    }
    let log = events.0.lock().unwrap();
    assert_eq!(log.len(), 16);
    for (batch, reference) in log.chunks_exact(4).zip(&issued) {
        assert!(batch.iter().all(|event| event.session() == reference));
        assert_eq!(
            batch
                .iter()
                .map(SessionLifecycleEvent::kind)
                .collect::<Vec<_>>(),
            [
                SessionLifecycleKind::SessionCreated,
                SessionLifecycleKind::AgentCreated,
                SessionLifecycleKind::AgentDisposed,
                SessionLifecycleKind::SessionDisposed
            ]
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn registry_matches_generation_model(commands in prop::collection::vec(command(), 1..65)) {
        for automatic in [false, true] {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let store = Arc::new(MemoryStore::default());
            let events = Arc::new(EventLog::default());
            let host = if automatic {
                let registry = SessionLifecycleRegistry::try_new(8).unwrap();
                registry.try_listen(events.clone()).unwrap();
                Runtime::try_new_scoped_with_lifecycle(HostData {
                    principal: "alice".into(), tenant: "team".into(), system: "Help".into(), budget: Budget::default(),
                }, store.clone(), 4, registry).unwrap()
            } else { runtime_on(store.clone()) };
            let mut local_logs: Vec<Arc<EventLog>> = vec![];
            let mut closed = false;
            let mut expected: Vec<Expected> = vec![];
            let mut preparations: Vec<(u8, SessionPreparation)> = vec![];
            let mut references: Vec<SessionRef> = vec![];
            for (step, command) in commands.iter().enumerate() {
                match *command {
                    Command::Start(id, parent) => {
                        // Fixed generation coordinates retain their meaning under shrinking.
                        let owner = if parent < 4 { references.get(usize::from(parent)).cloned() } else { None };
                        let selected = owner.as_ref().and_then(|r| references.iter().position(|v| v == r));
                        let observer = events.clone();
                        let local = Arc::new(EventLog::default());
                        let local_observer = local.clone();
                        let result = host.try_prepare_session(format!("s{id}"), move |setup| async move {
                            let adapters = setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?;
                            let adapters = if automatic {
                                setup.try_listen_lifecycle(local_observer)?;
                                adapters
                            } else { adapters.try_with_lifecycle(observer)? };
                            match owner { Some(owner) => adapters.try_with_parent(&owner), None => Ok(adapters) }
                        });
                        if closed {
                            prop_assert!(matches!(result, Err(Error::Cancelled)), "step {step}: {command:?}");
                        } else if expected.iter().any(|entry| entry.id == id) {
                            prop_assert!(matches!(result, Err(Error::Conflict)), "step {step}: {command:?}");
                        } else {
                            let preparation = result.unwrap();
                            deadline(preparation.ready()).await.unwrap();
                            expected.push(Expected { id, generation: references.len(), parent: selected });
                            references.push(host.get_session(&format!("s{id}")).unwrap().unwrap());
                            preparations.push((id, preparation));
                            local_logs.push(local);
                        }
                    }
                    Command::Close(id) => {
                        if let Some(entry) = expected.iter().find(|entry| entry.id == id) {
                            let index = entry.generation;
                            deadline(preparations[index].1.dispose()).await.unwrap();
                            expected.retain(|entry| entry.id != id);
                        }
                    }
                    Command::OldClose(index) => {
                        if let Some((_, preparation)) = preparations.get(usize::from(index)) {
                            deadline(preparation.dispose()).await.unwrap();
                            expected.retain(|entry| entry.generation != usize::from(index));
                        }
                    }
                    Command::Shutdown => {
                        deadline(host.shutdown()).await.unwrap();
                        closed = true;
                        expected.clear();
                    }
                }
                let actual = host.sessions().unwrap();
                {
                    let log = events.0.lock().unwrap();
                    prop_assert!(log.iter().all(|event| references.contains(event.session())), "unissued event identity at step {step}: {command:?}");
                    for (generation, reference) in references.iter().enumerate() {
                        let actual: Vec<_> = log.iter().filter(|event| event.session() == reference).map(SessionLifecycleEvent::kind).collect();
                        let mut wanted = vec![SessionLifecycleKind::SessionCreated, SessionLifecycleKind::AgentCreated];
                        if !expected.iter().any(|entry| entry.generation == generation) {
                            wanted.extend([SessionLifecycleKind::AgentDisposed, SessionLifecycleKind::SessionDisposed]);
                        }
                        prop_assert_eq!(actual, wanted, "step {}: {:?}; generation {}", step, command, generation);
                    }
                }
                if automatic {
                    for (generation, local) in local_logs.iter().enumerate() {
                        let log = local.0.lock().unwrap();
                        prop_assert!(log.iter().all(|event| event.session() == &references[generation]), "foreign local event at step {step}");
                        prop_assert_eq!(log.iter().map(SessionLifecycleEvent::kind).collect::<Vec<_>>(), vec![SessionLifecycleKind::SessionCreated, SessionLifecycleKind::AgentCreated], "local generation {} at step {}", generation, step);
                    }
                }
                let wanted: Vec<_> = expected.iter().map(|entry| references[entry.generation].clone()).collect();
                prop_assert_eq!(&actual, &wanted, "step {}: {:?}; model {:?}", step, command, expected);
                let roots: Vec<_> = expected.iter().filter(|entry| entry.parent.is_none()).map(|entry| references[entry.generation].clone()).collect();
                prop_assert_eq!(host.root_sessions().unwrap(), roots, "step {}: {:?}", step, command);
                for id in 0..3 {
                    let wanted = expected.iter().find(|entry| entry.id == id).map(|entry| references[entry.generation].clone());
                    prop_assert_eq!(host.get_session(&format!("s{id}")).unwrap(), wanted, "step {}: {:?}", step, command);
                    let key = Scope::try_new(ScopeData { principal: "alice".into(), tenant: "team".into(), session: format!("s{id}") }).unwrap().key().unwrap();
                    prop_assert!(store.load(&key).await.unwrap().is_none(), "registry operation created durable history at step {step}: {command:?}");
                }
                for (child, child_ref) in references.iter().enumerate() {
                    for (parent, parent_ref) in references.iter().enumerate() {
                        let owned = expected.iter().any(|entry| entry.generation == child && entry.parent == Some(parent));
                        prop_assert_eq!(host.is_session_owned_by(child_ref, parent_ref).unwrap(), owned, "step {}: {:?}; child {} parent {}", step, command, child, parent);
                    }
                }
            }
            deadline(host.shutdown()).await.unwrap();
            Ok(())
        })?;
        }
    }
}
