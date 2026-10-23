use super::*;
use kirin_runtime::ScopeEffect;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Command {
    Register {
        node: usize,
        slot: usize,
        count: usize,
        gated: bool,
    },
    Dispose(usize),
    Forget(usize),
    Close(usize),
    ReleaseAll,
    Replace,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        5 => (0..3usize, 0..6usize, 1..4usize, any::<bool>()).prop_map(|(node,slot,count,gated)| Command::Register { node,slot,count,gated }),
        3 => (0..6usize).prop_map(Command::Dispose),
        1 => (0..6usize).prop_map(Command::Forget),
        2 => (0..3usize).prop_map(Command::Close),
        2 => Just(Command::ReleaseAll),
        2 => Just(Command::Replace),
    ]
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Active,
    Closing,
    Done,
}
struct ExpectedEffect {
    generation: usize,
    node: usize,
    count: usize,
    blocked: bool,
    phase: Phase,
}
impl ExpectedEffect {
    fn close(&mut self) {
        self.phase = if self.blocked {
            Phase::Closing
        } else {
            Phase::Done
        };
    }
}
struct ObservedEffect {
    effect: ScopeEffect,
    release: Option<oneshot::Sender<()>>,
}
fn owned_tree(runtime: &ScopedRuntime) -> [RuntimeScope; 3] {
    let root = runtime.try_scope(layer("root"), 3).unwrap();
    let child = root.try_child(layer("child"), 2).unwrap();
    let peer = runtime.try_scope(layer("peer"), 2).unwrap();
    [root, child, peer]
}
fn below(parent: usize, node: usize) -> bool {
    parent == node || (parent == 0 && node == 1)
}
fn close_model(
    node: usize,
    generation: usize,
    open: &mut [bool; 3],
    expected: &mut [ExpectedEffect],
) {
    for (target, open) in open.iter_mut().enumerate() {
        if below(node, target) {
            *open = false;
        }
    }
    for effect in expected {
        if effect.generation == generation
            && below(node, effect.node)
            && effect.phase == Phase::Active
        {
            effect.close();
        }
    }
}

fn history(commands: Vec<Command>) {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let mut owners = owned_tree(&runtime);
        let mut open = [true; 3];
        let mut generation = 0;
        let mut slots = [None; 6];
        let mut expected: Vec<ExpectedEffect> = vec![];
        let mut observed: Vec<ObservedEffect> = vec![];
        let events = Arc::new(Mutex::new(vec![]));
        for (step, command) in commands.iter().enumerate() {
            let context = format!(
                "step {step}, {command:?}, generation {generation}, open {open:?}, slots {slots:?}"
            );
            match *command {
                Command::Register {
                    node,
                    slot,
                    count,
                    gated,
                } => {
                    let id = expected.len();
                    let occupied = expected
                        .iter()
                        .filter(|e| {
                            e.generation == generation && e.node == node && e.phase != Phase::Done
                        })
                        .count();
                    let child_retained = node == 0
                        && (open[1]
                            || expected.iter().any(|e| {
                                e.generation == generation && e.node == 1 && e.phase != Phase::Done
                            }));
                    let full = occupied + usize::from(child_retained) == [3, 2, 2][node];
                    let (send, receive) = oneshot::channel();
                    let result = owners[node].try_effect({
                        let events = events.clone();
                        move |setup| async move {
                            let mut receive = Some(receive);
                            for index in 0..count {
                                let gate = if index + 1 == count && gated {
                                    receive.take()
                                } else {
                                    None
                                };
                                setup.defer({
                                    let events = events.clone();
                                    move || async move {
                                        events.lock().unwrap().push((id, index, false));
                                        if let Some(gate) = gate {
                                            gate.await.map_err(|_| Error::Integrity)?;
                                        }
                                        events.lock().unwrap().push((id, index, true));
                                        Ok(())
                                    }
                                })?;
                            }
                            Ok(())
                        }
                    });
                    match result {
                        Ok(effect) => {
                            assert!(open[node] && !full, "{context}: unexpected admission");
                            effect.ready().await.unwrap();
                            slots[slot] = Some(id);
                            expected.push(ExpectedEffect {
                                generation,
                                node,
                                count,
                                blocked: gated,
                                phase: Phase::Active,
                            });
                            observed.push(ObservedEffect {
                                effect,
                                release: Some(send),
                            });
                        }
                        Err(Error::Cancelled) => assert!(!open[node], "{context}"),
                        Err(Error::Invalid(_)) => assert!(open[node] && full, "{context}"),
                        Err(error) => panic!("{context}: {error}"),
                    }
                }
                Command::Dispose(slot) => {
                    if let Some(id) = slots[slot] {
                        expected[id].close();
                        let future = observed[id].effect.dispose();
                        tokio::pin!(future);
                        let result = futures::poll!(future);
                        assert_eq!(
                            result.is_ready(),
                            expected[id].phase == Phase::Done,
                            "{context}"
                        );
                        if let std::task::Poll::Ready(result) = result {
                            result.unwrap();
                        }
                        // Dropping an unfinished waiter deliberately tests cancellation.
                    }
                }
                Command::Forget(slot) => slots[slot] = None,
                Command::Close(node) => {
                    close_model(node, generation, &mut open, &mut expected);
                    let blocked = expected.iter().any(|e| {
                        e.generation == generation
                            && below(node, e.node)
                            && e.phase == Phase::Closing
                    });
                    let future = owners[node].dispose();
                    tokio::pin!(future);
                    let result = futures::poll!(future);
                    assert_eq!(result.is_pending(), blocked, "{context}");
                    if let std::task::Poll::Ready(result) = result {
                        result.unwrap();
                    }
                }
                Command::ReleaseAll => {
                    for (actual, model) in observed.iter_mut().zip(&mut expected) {
                        if let Some(send) = actual.release.take() {
                            let _ = send.send(());
                        }
                        model.blocked = false;
                        if model.phase == Phase::Closing {
                            model.phase = Phase::Done;
                        }
                    }
                }
                Command::Replace => {
                    close_model(0, generation, &mut open, &mut expected);
                    close_model(2, generation, &mut open, &mut expected);
                    owners = owned_tree(&runtime);
                    generation += 1;
                    open = [true; 3];
                }
            }
            for (id, (actual, model)) in observed.iter().zip(&expected).enumerate() {
                if model.phase == Phase::Done {
                    timeout(Duration::from_secs(5), actual.effect.dispose())
                        .await
                        .unwrap()
                        .unwrap();
                }
                let actual_events: Vec<_> = events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(effect, _, _)| *effect == id)
                    .map(|(_, index, end)| (*index, *end))
                    .collect();
                let expected_events: Vec<_> = match model.phase {
                    Phase::Active => vec![],
                    Phase::Closing => vec![(model.count - 1, false)],
                    Phase::Done => (0..model.count)
                        .rev()
                        .flat_map(|i| [(i, false), (i, true)])
                        .collect(),
                };
                assert_eq!(
                    actual_events, expected_events,
                    "{context}, effect {id}, {:?}",
                    model.phase
                );
            }
            assert_eq!(
                runtime.topology().revision().unwrap(),
                0,
                "{context}: effects cannot change routing epochs"
            );
        }
        // Release external resources, then join current and forgotten generations.
        for actual in &mut observed {
            if let Some(send) = actual.release.take() {
                let _ = send.send(());
            }
        }
        for owner in &owners {
            owner.dispose().await.unwrap();
        }
        for actual in &observed {
            actual.effect.dispose().await.unwrap();
        }
    });
}
proptest! {
    #![proptest_config(ProptestConfig { cases:64, ..ProptestConfig::default() })]
    #[test]
    fn mixed_effect_histories(commands in prop::collection::vec(command(),1..81)) { history(commands); }
}
