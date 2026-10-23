use super::*;
use kirin_cli::SessionPreparation;
use proptest::prelude::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
enum Command {
    Start(usize, u8),
    Complete(usize),
    Dispose(usize),
    CloseScope(usize),
    Stale(usize),
    StaleScope(usize),
    Invalid,
    Shutdown,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        6 => (0usize..3, 0u8..5).prop_map(|(s, mode)| Command::Start(s, mode)),
        5 => (0usize..3).prop_map(Command::Complete),
        3 => (0usize..3).prop_map(Command::Dispose),
        3 => (0usize..3).prop_map(Command::CloseScope),
        2 => (0usize..64).prop_map(Command::Stale),
        2 => (0usize..64).prop_map(Command::StaleScope),
        1 => Just(Command::Invalid),
        1 => Just(Command::Shutdown),
    ]
}
#[derive(Clone, Copy, Debug)]
struct Binding {
    id: usize,
    published: bool,
    fail: bool,
}
#[derive(Debug)]
struct ModelState {
    closed: bool,
    capacity: usize,
    live: [Option<Binding>; 3],
    receipts: BTreeMap<usize, usize>,
}
impl ModelState {
    // Logical command identities and visibility only; no production keys,
    // constructors, adapters, synchronization or persistence implementation.
    fn apply(&mut self, command: &Command, step: usize) -> &'static str {
        match *command {
            Command::Start(session, mode) => {
                if self.closed {
                    "cancelled"
                } else if self.live[session].is_some() {
                    "conflict"
                } else if self.live.iter().flatten().count() == self.capacity {
                    "invalid"
                } else {
                    self.live[session] = Some(Binding {
                        id: step,
                        published: false,
                        fail: matches!(mode, 1..=3),
                    });
                    self.receipts.insert(step, session);
                    "accepted"
                }
            }
            Command::Complete(session) => match self.live[session] {
                None => "noop",
                Some(binding) if binding.published => "ready",
                Some(binding) if binding.fail => {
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
}
struct Tagged(usize);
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
            let mut model = ModelState { closed: false, capacity, live: [None; 3], receipts: BTreeMap::new() };
            let mut receipts = BTreeMap::<usize, Receipt>::new();
            let mut current = [None; 3];
            let mut committed = [None; 3];
            for (step, command) in commands.iter().enumerate() {
                let expected = model.apply(command, step);
                let actual = match *command {
                    Command::Start(session, mode) => {
                        let release = Arc::new(Notify::new());
                        let (send, receive) = tokio::sync::oneshot::channel();
                        let result = host.try_prepare_session(format!("s{session}"), {
                            let release = release.clone();
                            move |setup| async move {
                                assert!(send.send(setup.scope().clone()).is_ok());
                                tokio::select! {
                                    biased;
                                    _ = setup.cancellation().cancelled() => return Err(Error::Cancelled),
                                    _ = release.notified() => {},
                                }
                                if mode == 1 { return Err(Error::Adapter("rejected setup".into())); }
                                let prepared = setup.try_adapters(Arc::new(Tagged(step)), Arc::new(McpTools::default()), None)?;
                                if mode == 0 { return Ok(prepared); }
                                prepared.try_with_commit(move || match mode {
                                    2 => Err(Error::Adapter("rejected commit".into())),
                                    3 => panic!("commit panic"),
                                    _ => Ok(()),
                                })
                            }
                        });
                        match result {
                            Ok(handle) => {
                                let scope = deadline(receive).await.unwrap();
                                receipts.insert(step, Receipt { session, handle, scope, release });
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
                    Command::Shutdown => { host.shutdown().await.unwrap(); current.fill(None); "shutdown" },
                };
                prop_assert_eq!(actual, expected, "step {} {:?}, model {:?}", step, command, model);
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
                        Some(id) => prop_assert!(matches!(checkpoint.and_then(|c| c.messages.last().cloned()), Some(Message::Assistant { text, .. }) if text == id.to_string()), "step {step} {command:?}: durable answer"),
                        None => prop_assert!(checkpoint.is_none(), "step {step} {command:?}: unpublished session wrote persistence"),
                    }
                }
            }
            host.shutdown().await.unwrap();
            for receipt in receipts.values() { receipt.handle.dispose().await.unwrap(); }
            Ok(())
        })?;
    }
}
