use super::*;
use kirin_cli::{
    SessionLifecycle, SessionLifecycleEvent, SessionLifecycleKind as Kind, SessionPreparation,
};
use proptest::prelude::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
enum Command {
    Start(usize, u8, usize),
    Complete(usize),
    Dispose(usize),
    CloseScope(usize),
    Stale(usize),
    StaleScope(usize),
    CloseParent(usize),
    ReplaceParent(usize),
    Invalid,
    Shutdown,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        6 => (0usize..3, 0u8..9, 0usize..3).prop_map(|(s, mode, p)| Command::Start(s, mode, p)),
        5 => (0usize..3).prop_map(Command::Complete),
        3 => (0usize..3).prop_map(Command::Dispose),
        3 => (0usize..3).prop_map(Command::CloseScope),
        2 => (0usize..64).prop_map(Command::Stale),
        2 => (0usize..64).prop_map(Command::StaleScope),
        3 => (0usize..2).prop_map(Command::CloseParent),
        2 => (0usize..2).prop_map(Command::ReplaceParent),
        1 => Just(Command::Invalid),
        1 => Just(Command::Shutdown),
    ]
}
#[derive(Clone, Copy, Debug)]
struct Binding {
    id: usize,
    published: bool,
    mode: u8,
    parent: usize,
}
#[derive(Debug)]
struct ModelState {
    closed: bool,
    capacity: usize,
    live: [Option<Binding>; 3],
    receipts: BTreeMap<usize, usize>,
    parents: [bool; 2],
    events: BTreeMap<usize, Vec<Kind>>,
}
impl ModelState {
    // Logical command identities and visibility only; no production keys,
    // constructors, adapters, synchronization or persistence implementation.
    fn apply(&mut self, command: &Command, step: usize) -> &'static str {
        let before = self.live;
        let result = self.transition(command, step);
        for (session, old) in before.into_iter().enumerate() {
            if let Some(old) = old.filter(|old| old.published)
                && self.live[session].is_none_or(|now| now.id != old.id)
            {
                self.events
                    .entry(old.id)
                    .or_default()
                    .extend([Kind::AgentDisposed, Kind::SessionDisposed]);
            }
            if let Some(now) = self.live[session].filter(|now| now.published)
                && old.is_none_or(|old| !old.published)
            {
                self.events
                    .entry(now.id)
                    .or_default()
                    .extend([Kind::SessionCreated, Kind::AgentCreated]);
            }
        }
        result
    }
    fn transition(&mut self, command: &Command, step: usize) -> &'static str {
        match *command {
            Command::Start(session, mode, parent) => {
                if self.closed {
                    "cancelled"
                } else if self.live[session].is_some() {
                    "conflict"
                } else if self.live.iter().flatten().count() == self.capacity {
                    "invalid"
                } else if parent < 2 && !self.parents[parent] {
                    "cancelled"
                } else if parent < 2
                    && self
                        .live
                        .iter()
                        .flatten()
                        .filter(|b| b.parent == parent)
                        .count()
                        == 2
                {
                    "invalid"
                } else {
                    self.live[session] = Some(Binding {
                        id: step,
                        published: false,
                        mode,
                        parent,
                    });
                    self.receipts.insert(step, session);
                    "accepted"
                }
            }
            Command::Complete(session) => match self.live[session] {
                None => "noop",
                Some(binding) if binding.published => "ready",
                Some(binding) if matches!(binding.mode, 1..=3 | 5..=8) => {
                    if matches!(binding.mode, 5..=8) {
                        let events = if matches!(binding.mode, 5 | 7) {
                            vec![Kind::SessionCreated, Kind::SessionDisposed]
                        } else {
                            vec![
                                Kind::SessionCreated,
                                Kind::AgentCreated,
                                Kind::AgentDisposed,
                                Kind::SessionDisposed,
                            ]
                        };
                        self.events.insert(binding.id, events);
                    }
                    self.live[session] = None;
                    "failed"
                }
                Some(mut binding) => {
                    binding.published = true;
                    self.live[session] = Some(binding);
                    "ready"
                }
            },
            Command::Dispose(session) | Command::CloseScope(session) => {
                if self.live[session].take().is_some() {
                    "disposed"
                } else {
                    "noop"
                }
            }
            Command::Stale(id) | Command::StaleScope(id) => {
                if let Some(&session) = self.receipts.get(&id) {
                    if self.live[session].is_some_and(|binding| binding.id == id) {
                        self.live[session] = None;
                    }
                    "disposed"
                } else {
                    "noop"
                }
            }
            Command::Invalid => "invalid",
            Command::CloseParent(parent) | Command::ReplaceParent(parent) => {
                let replace = matches!(command, Command::ReplaceParent(_));
                self.parents[parent] = replace;
                for live in &mut self.live {
                    if live.is_some_and(|binding| binding.parent == parent) {
                        *live = None;
                    }
                }
                if replace { "replaced" } else { "closed" }
            }
            Command::Shutdown => {
                self.closed = true;
                self.live.fill(None);
                "shutdown"
            }
        }
    }
}
struct Receipt {
    session: usize,
    handle: SessionPreparation,
    scope: kirin_runtime::RuntimeScope,
    release: Arc<Notify>,
    parent: usize,
}
struct Tagged(usize);
struct HistoryObserver {
    id: usize,
    mode: u8,
    events: Arc<Mutex<BTreeMap<usize, Vec<Kind>>>>,
}
#[async_trait]
impl SessionLifecycle for HistoryObserver {
    async fn on_event(&self, event: SessionLifecycleEvent, _: CancellationToken) -> Result<()> {
        self.events
            .lock()
            .unwrap()
            .entry(self.id)
            .or_default()
            .push(event.kind());
        if (matches!(self.mode, 5 | 7) && event.kind() == Kind::SessionCreated)
            || (matches!(self.mode, 6 | 8) && event.kind() == Kind::AgentCreated)
        {
            assert!(self.mode < 7, "announcement panic");
            return Err(Error::Adapter("announcement failure".into()));
        }
        Ok(())
    }
}
#[async_trait]
impl kirin_core::Model for Tagged {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: self.0.to_string(),
            ..Default::default()
        })
    }
}
fn error_code(error: Error) -> &'static str {
    match error {
        Error::Invalid(_) => "invalid",
        Error::Conflict => "conflict",
        Error::Cancelled => "cancelled",
        _ => "unexpected",
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn independent_preparation_histories(capacity in 1usize..4, commands in prop::collection::vec(command(), 1..65)) {
        let executor = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        executor.block_on(async {
            let store = Arc::new(MemoryStore::default());
            let host = Runtime::try_new_scoped(HostData {
                principal: "alice".into(), tenant: "team".into(), system: "Help".into(), budget: Budget::default(),
            }, store.clone(), capacity).unwrap();
            let mut model = ModelState { closed: false, capacity, live: [None; 3], receipts: BTreeMap::new(), parents: [true; 2], events: BTreeMap::new() };
            let events = Arc::new(Mutex::new(BTreeMap::new()));
            let new_parent = || kirin_runtime::ScopedRuntime::try_new(4, 0).unwrap().try_scope(Default::default(), 2).unwrap();
            let mut parents = [new_parent(), new_parent()];
            let mut receipts = BTreeMap::<usize, Receipt>::new();
            let mut current = [None; 3];
            let mut committed = [None; 3];
            for (step, command) in commands.iter().enumerate() {
                let expected = model.apply(command, step);
                let actual = match *command {
                    Command::Start(session, mode, parent) => {
                        let release = Arc::new(Notify::new());
                        let (send, receive) = tokio::sync::oneshot::channel();
                        let setup = {
                            let release = release.clone();
                            let events = events.clone();
                            move |setup: kirin_cli::SessionSetup| async move {
                                assert!(send.send(setup.scope().clone()).is_ok());
                                tokio::select! {
                                    biased;
                                    _ = setup.cancellation().cancelled() => return Err(Error::Cancelled),
                                    _ = release.notified() => {},
                                }
                                if mode == 1 { return Err(Error::Adapter("rejected setup".into())); }
                                let prepared = setup.try_adapters(Arc::new(Tagged(step)), Arc::new(McpTools::default()), None)?
                                    .try_with_lifecycle(Arc::new(HistoryObserver { id: step, mode, events }))?;
                                if mode == 0 { return Ok(prepared); }
                                prepared.try_with_commit(move || match mode {
                                    2 => Err(Error::Adapter("rejected commit".into())),
                                    3 => panic!("commit panic"),
                                    _ => Ok(()),
                                })
                            }
                        };
                        let result = if parent < 2 {
                            host.try_prepare_session_in(&parents[parent], format!("s{session}"), setup)
                        } else {
                            host.try_prepare_session(format!("s{session}"), setup)
                        };
                        match result {
                            Ok(handle) => {
                                let scope = deadline(receive).await.unwrap();
                                receipts.insert(step, Receipt { session, handle, scope, release, parent });
                                current[session] = Some(step); "accepted"
                            },
                            Err(error) => error_code(error),
                        }
                    }
                    Command::Complete(session) => {
                        if let Some(id) = current[session] {
                            let receipt = &receipts[&id];
                            receipt.release.notify_one();
                            match receipt.handle.ready().await {
                                Ok(()) => "ready",
                                Err(Error::Integrity) => { current[session] = None; "failed" },
                                Err(_) => "unexpected",
                            }
                        } else { "noop" }
                    }
                    Command::Dispose(session) => {
                        if let Some(id) = current[session].take() { receipts[&id].handle.dispose().await.unwrap(); "disposed" } else { "noop" }
                    }
                    Command::CloseScope(session) => {
                        if let Some(id) = current[session].take() {
                            let receipt = &receipts[&id];
                            deadline(receipt.scope.dispose()).await.unwrap();
                            prop_assert!(matches!(host.invoke(input(&format!("s{session}")), CancellationToken::new()).await,
                                Err(Error::Cancelled | Error::Invalid(_))), "scope closure left host admission open");
                            deadline(receipt.handle.dispose()).await.unwrap();
                            "disposed"
                        } else { "noop" }
                    }
                    Command::Stale(id) | Command::StaleScope(id) => {
                        if let Some(receipt) = receipts.get(&id) {
                            if matches!(command, Command::StaleScope(_)) {
                                deadline(receipt.scope.dispose()).await.unwrap();
                                if current[receipt.session] == Some(id) {
                                    prop_assert!(matches!(host.invoke(input(&format!("s{}", receipt.session)), CancellationToken::new()).await,
                                        Err(Error::Cancelled | Error::Invalid(_))), "stale receipt left host admission open");
                                }
                            }
                            receipt.handle.dispose().await.unwrap();
                            if current[receipt.session] == Some(id) { current[receipt.session] = None; }
                            "disposed"
                        } else { "noop" }
                    }
                    Command::Invalid => match host.try_prepare_session(String::new(), |_| async { panic!("invalid setup") }) {
                        Err(error) => error_code(error), Ok(_) => "unexpected",
                    },
                    Command::CloseParent(parent) | Command::ReplaceParent(parent) => {
                        deadline(parents[parent].dispose()).await.unwrap();
                        for id in &mut current {
                            if id.is_some_and(|id| receipts[&id].parent == parent) { *id = None; }
                        }
                        if matches!(command, Command::ReplaceParent(_)) {
                            parents[parent] = new_parent();
                            "replaced"
                        } else { "closed" }
                    }
                    Command::Shutdown => { host.shutdown().await.unwrap(); current.fill(None); "shutdown" },
                };
                prop_assert_eq!(actual, expected, "step {} {:?}, model {:?}", step, command, model);
                prop_assert_eq!(&*events.lock().unwrap(), &model.events, "step {} {:?}: announcements", step, command);
                for (session, committed) in committed.iter_mut().enumerate() {
                    let visible = model.live[session].filter(|binding| binding.published);
                    let result = host.invoke(input(&format!("s{session}")), CancellationToken::new()).await;
                    match result {
                        Ok(result) => {
                            prop_assert!(!model.closed && visible.is_some(), "step {step} {command:?}, unexpected publication");
                            let id = visible.unwrap().id;
                            prop_assert_eq!(&result.output, &id.to_string(), "step {} {:?}", step, command);
                            *committed = Some(id);
                        }
                        Err(Error::Cancelled) => prop_assert!(model.closed, "step {step} {command:?}"),
                        Err(Error::Invalid(_)) => prop_assert!(!model.closed && visible.is_none(), "step {step} {command:?}"),
                        result => prop_assert!(false, "step {step} {command:?}: {result:?}"),
                    }
                    let key = Scope::try_new(ScopeData { principal: "alice".into(), tenant: "team".into(), session: format!("s{session}") }).unwrap().key().unwrap();
                    let checkpoint = store.load(&key).await.unwrap();
                    match committed {
                        Some(id) => prop_assert!(matches!((checkpoint.and_then(|c| c.messages.last().cloned())).as_ref().map(Message::as_ref), Some(MessageData::Assistant { text, .. }) if text == &id.to_string()), "step {step} {command:?}: durable answer"),
                        None => prop_assert!(checkpoint.is_none(), "step {step} {command:?}: unpublished session wrote persistence"),
                    }
                }
            }
            model.apply(&Command::Shutdown, commands.len());
            host.shutdown().await.unwrap();
            for receipt in receipts.values() { receipt.handle.dispose().await.unwrap(); }
            for parent in parents { parent.dispose().await.unwrap(); }
            prop_assert_eq!(&*events.lock().unwrap(), &model.events, "final shutdown announcements");
            Ok(())
        })?;
    }
}
