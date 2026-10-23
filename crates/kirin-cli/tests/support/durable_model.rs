use super::*;
use kirin_cli::SessionPreparation;
use proptest::prelude::*;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicUsize, Ordering},
};

#[derive(Clone, Debug)]
enum Command {
    Open {
        host: usize,
        session: usize,
        adopt: bool,
        cwd: u8,
        failure: u8,
    },
    Run(usize, usize),
    Close(usize, usize),
    Stale(usize),
    Restart(usize),
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        7 => (0usize..2, 0usize..3, any::<bool>(), 0u8..2, prop_oneof![6 => Just(0u8), 1 => Just(1u8), 1 => Just(2u8)]).prop_map(|(host, session, adopt, cwd, failure)| Command::Open { host, session, adopt, cwd, failure }),
        5 => (0usize..2, 0usize..3).prop_map(|(h,s)| Command::Run(h,s)),
        3 => (0usize..2, 0usize..3).prop_map(|(h,s)| Command::Close(h,s)),
        2 => (0usize..48).prop_map(Command::Stale),
        1 => (0usize..2).prop_map(Command::Restart),
    ]
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Record {
    cwd: u8,
    turns: u64,
}
#[derive(Clone, Copy, Debug)]
struct Live {
    host: usize,
    id: usize,
}
#[derive(Debug, Default)]
struct StateModel {
    records: [Option<Record>; 3],
    live: [Option<Live>; 3],
    receipts: BTreeMap<usize, usize>,
}
impl StateModel {
    // Pure logical ownership and history rules; no production keys, adapters,
    // checkpoints, validation helpers, locks or store implementation.
    fn apply(&mut self, command: &Command, id: usize) -> (&'static str, usize) {
        match *command {
            Command::Open {
                host,
                session,
                adopt,
                cwd,
                failure,
            } => {
                if let Some(live) = self.live[session] {
                    return (
                        if live.host == host {
                            "conflict"
                        } else {
                            "failed"
                        },
                        0,
                    );
                }
                let valid = if adopt {
                    self.records[session].is_some_and(|record| record.cwd == cwd)
                } else {
                    self.records[session].is_none()
                };
                if !valid {
                    return ("failed", 0);
                }
                if failure > 0 {
                    return ("failed", 1);
                }
                if !adopt {
                    self.records[session] = Some(Record { cwd, turns: 0 });
                }
                self.live[session] = Some(Live { host, id });
                self.receipts.insert(id, session);
                ("ready", 1)
            }
            Command::Run(host, session) => {
                if self.live[session].is_some_and(|live| live.host == host) {
                    self.records[session].as_mut().unwrap().turns += 1;
                    ("ran", 0)
                } else {
                    ("invalid", 0)
                }
            }
            Command::Close(host, session) => {
                if self.live[session].is_some_and(|live| live.host == host) {
                    self.live[session] = None;
                    ("closed", 0)
                } else {
                    ("noop", 0)
                }
            }
            Command::Stale(receipt) => {
                if let Some(&session) = self.receipts.get(&receipt) {
                    if self.live[session].is_some_and(|live| live.id == receipt) {
                        self.live[session] = None;
                    }
                    ("closed", 0)
                } else {
                    ("noop", 0)
                }
            }
            Command::Restart(host) => {
                for live in &mut self.live {
                    if live.is_some_and(|live| live.host == host) {
                        *live = None;
                    }
                }
                ("restarted", 0)
            }
        }
    }
}
struct Receipt {
    host: usize,
    session: usize,
    handle: SessionPreparation,
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn independent_durable_session_histories(commands in prop::collection::vec(command(), 1..49)) {
        let executor = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        executor.block_on(async {
            let store = Arc::new(MemoryStore::default());
            let mut hosts = [runtime(store.clone()), runtime(store.clone())];
            let mut model = StateModel::default();
            let mut current = BTreeMap::<(usize,usize), usize>::new();
            let mut receipts = BTreeMap::<usize, Receipt>::new();
            let mut previous: [Option<Checkpoint>; 3] = [None, None, None];
            for (step, command) in commands.iter().enumerate() {
                let before = model.records;
                let (expected, expected_calls) = model.apply(command, step);
                let calls = Arc::new(AtomicUsize::new(0));
                let actual = match *command {
                    Command::Open { host, session, adopt, cwd, failure } => {
                        let result = hosts[host].try_prepare_durable_session(format!("s{session}"), admission(
                            if adopt { SessionMode::Adopt } else { SessionMode::Create }, if cwd == 0 { "/a" } else { "/b" },
                        ), {
                            let calls = calls.clone();
                            move |setup| async move {
                                calls.fetch_add(1, Ordering::SeqCst);
                                if failure == 1 { return Err(Error::Adapter("setup rejected".into())); }
                                let prepared = setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?;
                                if failure == 2 { prepared.try_with_commit(|| Err(Error::Adapter("commit rejected".into()))) }
                                else { Ok(prepared) }
                            }
                        });
                        match result {
                            Err(Error::Conflict) => "conflict",
                            Err(error) => panic!("unexpected open {error:?}"),
                            Ok(handle) => match deadline(handle.ready()).await {
                                Ok(()) => {
                                    current.insert((host,session), step);
                                    receipts.insert(step, Receipt { host, session, handle });
                                    "ready"
                                }
                                Err(Error::Integrity) => { handle.dispose().await.unwrap(); "failed" }
                                Err(error) => panic!("unexpected readiness {error:?}"),
                            }
                        }
                    }
                    Command::Run(host, session) => match hosts[host].invoke(input(&format!("s{session}")), CancellationToken::new()).await {
                        Ok(result) => { assert_eq!(result.output, "ready"); "ran" }
                        Err(Error::Invalid(_)) => "invalid",
                        Err(error) => panic!("unexpected invocation {error:?}"),
                    },
                    Command::Close(host, session) => match current.remove(&(host,session)) {
                        Some(id) => { receipts[&id].handle.dispose().await.unwrap(); "closed" }
                        None => "noop",
                    },
                    Command::Stale(id) => match receipts.get(&id) {
                        Some(receipt) => {
                            receipt.handle.dispose().await.unwrap();
                            if current.get(&(receipt.host,receipt.session)) == Some(&id) {
                                current.remove(&(receipt.host,receipt.session));
                            }
                            "closed"
                        }
                        None => "noop",
                    },
                    Command::Restart(host) => {
                        hosts[host].shutdown().await.unwrap();
                        current.retain(|(h,_),_| *h != host);
                        hosts[host] = runtime(store.clone());
                        "restarted"
                    }
                };
                assert_eq!(actual, expected, "step {step}: {command:?}; model {model:?}");
                assert_eq!(calls.load(Ordering::SeqCst), expected_calls, "setup dispatch at {step}: {command:?}");
                // Observe actual persisted state, immutable history and real write
                // ownership after every command, including rejected operations.
                for session in 0..3 {
                    let key = key(&format!("s{session}"));
                    let actual = store.load(&key).await.unwrap();
                    match (model.records[session], actual.as_ref()) {
                        (None, None) => {},
                        (Some(record), Some(cp)) => {
                            assert_eq!(cp.turn, record.turns, "step {step}: {command:?}");
                            assert_eq!(cp.session_binding.as_ref().unwrap().cwd, if record.cwd == 0 { "/a" } else { "/b" });
                            assert_eq!(cp.messages.len() as u64, record.turns * 2);
                            if before[session] == model.records[session] { assert_eq!(actual, previous[session]); }
                            else { assert!(cp.revision > previous[session].as_ref().map_or(0, |cp| cp.revision)); }
                        }
                        pair => panic!("history presence mismatch at {step}: {command:?}: {pair:?}"),
                    }
                    if let Some(prior) = &previous[session] {
                        assert_eq!(store.load_revision(&key, prior.revision).await.unwrap(), *prior);
                    }
                    let claim = store.acquire(&key).await;
                    if model.live[session].is_some() { assert!(matches!(claim, Err(Error::Conflict))); }
                    else { drop(claim.unwrap()); }
                    previous[session] = actual;
                }
            }
            for host in &hosts { host.shutdown().await.unwrap(); }
        });
    }
}
