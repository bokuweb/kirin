use super::*;
use proptest::prelude::*;

const NAMES: [&str; 4] = ["root", "a", "b", "leaf"];
const BODIES: [&str; 4] = ["root", "child", "peer", "leaf"];
const PARENTS: [Option<usize>; 4] = [None, Some(0), Some(0), Some(1)];

#[derive(Clone, Debug)]
enum Command {
    Register {
        node: usize,
        kind: usize,
        slot: usize,
        valid: bool,
    },
    Dispose(usize),
    Invalidate(usize),
    Forget(usize),
    Close(usize),
    Drop(usize),
    ReplaceTree,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        6 => (0..4usize, 0..2usize, 0..8usize, prop::bool::weighted(0.9))
            .prop_map(|(node, kind, slot, valid)| Command::Register { node, kind, slot, valid }),
        2 => (0..8usize).prop_map(Command::Dispose),
        1 => (0..8usize).prop_map(Command::Invalidate),
        1 => (0..8usize).prop_map(Command::Forget),
        1 => (0..4usize).prop_map(Command::Close),
        1 => (0..4usize).prop_map(Command::Drop),
        2 => Just(Command::ReplaceTree),
    ]
}
#[derive(Clone, Copy, Debug)]
struct Capability {
    generation: u64,
    node: usize,
    kind: usize,
    registration: usize,
}
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Ok,
    Invalid,
    Cancelled,
    NoHandle,
}
struct Model {
    open: [bool; 4],
    handles: [bool; 4],
    active: [[Option<usize>; 2]; 4],
    generation: u64,
    epoch: u64,
    capabilities: [Option<Capability>; 8],
}
impl Model {
    fn close(&mut self, node: usize) {
        // Fixed reference tree: root owns a and b; a owns leaf. Ownership is
        // unrelated to routing paths. No production topology/transition is used.
        for target in 0..4 {
            if node == 0 || node == target || (node == 1 && target == 3) {
                self.open[target] = false;
                self.epoch += self.active[target].iter().flatten().count() as u64;
                self.active[target] = [None; 2];
            }
        }
    }
    fn registration(&self, node: usize, kind: usize, valid: bool, capacity: usize) -> Outcome {
        if !self.handles[node] {
            return Outcome::NoHandle;
        }
        if !self.open[node] {
            return Outcome::Cancelled;
        }
        let children = (0..4)
            .filter(|&i| PARENTS[i] == Some(node) && self.open[i])
            .count();
        let owned = self.active[node].iter().flatten().count() + children;
        if !valid
            || self.active[node][kind].is_some()
            || owned == capacity
            || (kind == 1 && self.active.iter().filter(|v| v[1].is_some()).count() == 3)
        {
            Outcome::Invalid
        } else {
            Outcome::Ok
        }
    }
}
fn tree(runtime: &ScopedRuntime, capacities: [usize; 4]) -> [Option<RuntimeScope>; 4] {
    let root = runtime.try_scope(layer(NAMES[0]), capacities[0]).unwrap();
    let a = root.try_child(layer(NAMES[1]), capacities[1]).unwrap();
    let b = root.try_child(layer(NAMES[2]), capacities[2]).unwrap();
    let leaf = a.try_child(layer(NAMES[3]), capacities[3]).unwrap();
    [Some(root), Some(a), Some(b), Some(leaf)]
}
fn history(extra: usize, commands: Vec<Command>) {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        let capacities = [2 + extra, 1 + extra, extra.max(1), extra.max(1)];
        let runtime = ScopedRuntime::try_new(3, 4).unwrap();
        let mut owners = tree(&runtime, capacities);
        let mut capabilities: [Option<ScopeRegistration>; 8] = std::array::from_fn(|_| None);
        let mut model = Model {
            open: [true; 4],
            handles: [true; 4],
            active: [[None; 2]; 4],
            generation: 0,
            epoch: 0,
            capabilities: [None; 8],
        };
        for (step, command) in commands.iter().enumerate() {
            let context = format!(
                "step {step}, {command:?}; open={:?}, handles={:?}, active={:?}, generation={}",
                model.open, model.handles, model.active, model.generation
            );
            match *command {
                Command::Register {
                    node,
                    kind,
                    slot,
                    valid,
                } => {
                    let expected = model.registration(node, kind, valid, capacities[node]);
                    let result = owners[node].as_ref().map(|owner| {
                        if kind == 0 {
                            owner.register_skill_provider(
                                if valid { "shared" } else { "" },
                                Arc::new(Provider(BODIES[node])),
                            )
                        } else {
                            owner.register_resource(
                                if valid { "docs" } else { "" },
                                Arc::new(Provider(BODIES[node])),
                            )
                        }
                    });
                    let actual = match &result {
                        None => Outcome::NoHandle,
                        Some(Ok(_)) => Outcome::Ok,
                        Some(Err(Error::Cancelled)) => Outcome::Cancelled,
                        Some(Err(Error::Invalid(_))) => Outcome::Invalid,
                        Some(Err(error)) => panic!("{context}: unexpected {error}"),
                    };
                    assert_eq!(actual, expected, "{context}");
                    if let Some(Ok(handle)) = result {
                        capabilities[slot] = Some(handle);
                        model.capabilities[slot] = Some(Capability {
                            generation: model.generation,
                            node,
                            kind,
                            registration: step,
                        });
                        model.active[node][kind] = Some(step);
                        model.epoch += 1;
                    }
                }
                Command::Dispose(slot) | Command::Invalidate(slot) => {
                    let removing = matches!(command, Command::Dispose(_));
                    let cap = model.capabilities[slot];
                    let changed = cap.is_some_and(|c| {
                        c.generation == model.generation
                            && model.active[c.node][c.kind] == Some(c.registration)
                            && (removing || c.kind == 0)
                    });
                    let actual = capabilities[slot].as_ref().map_or(Ok(false), |cap| {
                        if removing {
                            cap.dispose()
                        } else {
                            cap.invalidate()
                        }
                    });
                    assert_eq!(actual.unwrap(), changed, "{context}");
                    if changed {
                        model.epoch += 1;
                        if removing {
                            let c = cap.unwrap();
                            model.active[c.node][c.kind] = None;
                        }
                    }
                }
                Command::Forget(slot) => {
                    capabilities[slot] = None;
                    model.capabilities[slot] = None;
                }
                Command::Close(node) => {
                    if let Some(owner) = &owners[node] {
                        model.close(node);
                        owner.dispose().await.unwrap();
                    }
                }
                Command::Drop(node) => {
                    if model.handles[node] && node == 0 {
                        model.close(0);
                    }
                    model.handles[node] = false;
                    owners[node] = None;
                }
                Command::ReplaceTree => {
                    model.close(0);
                    model.open = [true; 4];
                    model.handles = [true; 4];
                    model.generation += 1;
                    owners = tree(&runtime, capacities);
                }
            }
            assert_eq!(
                runtime.topology().revision().unwrap(),
                model.epoch,
                "{context}"
            );
            for node in 0..4 {
                assert_eq!(owners[node].is_some(), model.handles[node], "{context}");
                let view = runtime.skill_layers().view(layer(NAMES[node]));
                view.refresh().unwrap();
                let expected: Vec<_> = model.active[node][0]
                    .map(|_| BODIES[node])
                    .into_iter()
                    .collect();
                assert_eq!(
                    view.catalog()
                        .iter()
                        .map(|s| s.description.as_str())
                        .collect::<Vec<_>>(),
                    expected,
                    "{context}, node {node}"
                );
                if model.active[node][0].is_some() {
                    assert_eq!(
                        view.activate("research").unwrap().instructions,
                        BODIES[node],
                        "{context}"
                    );
                }
                let resources = runtime
                    .resource_registry()
                    .view(McpResourceScope::try_new(layer(NAMES[node]).path().to_vec()).unwrap())
                    .unwrap();
                assert_eq!(
                    resources.catalog().await.unwrap().is_empty(),
                    model.active[node][1].is_none(),
                    "{context}, node {node}"
                );
                if model.active[node][1].is_some() {
                    let call = ToolCall::try_call(
                        "nested-call",
                        "read_mcp_resource",
                        json!({"server":"docs","uri":"docs://same"}),
                    )
                    .unwrap();
                    assert_eq!(
                        resources
                            .execute(&call, CancellationToken::new())
                            .await
                            .unwrap()
                            .data(),
                        json!({"provider":BODIES[node]}),
                        "{context}, node {node}"
                    );
                }
            }
        }
    });
}
proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]
    #[test]
    fn mixed_tree_histories(extra in 0..=2usize, sequence in prop::collection::vec(command(), 1..81)) {
        history(extra, sequence);
    }
}
