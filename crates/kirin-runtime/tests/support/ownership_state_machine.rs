use super::*;
use proptest::prelude::*;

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
    Replace(usize),
}
fn commands() -> impl Strategy<Value = Command> {
    prop_oneof![
        5 => (0..3usize, 0..2usize, 0..8usize, prop::bool::weighted(0.9))
            .prop_map(|(node, kind, slot, valid)| Command::Register { node, kind, slot, valid }),
        2 => (0..8usize).prop_map(Command::Dispose),
        1 => (0..8usize).prop_map(Command::Invalidate),
        1 => (0..8usize).prop_map(Command::Forget),
        1 => (0..3usize).prop_map(Command::Close),
        2 => (0..3usize).prop_map(Command::Replace),
    ]
}
#[derive(Clone, Copy, Debug)]
struct Capability {
    node: usize,
    generation: u64,
    kind: usize,
    registration: usize,
}
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Ok,
    Invalid,
    Cancelled,
}
fn outcome<T>(result: &Result<T>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(Error::Invalid(_)) => Outcome::Invalid,
        Err(Error::Cancelled) => Outcome::Cancelled,
        Err(error) => panic!("unexpected result: {error}"),
    }
}

// The oracle stores only live registrations, owner generations, and capabilities.
// It does not inspect Owner, topology state, production validation or transitions.
fn history(capacity: usize, commands: Vec<Command>) {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async move {
        let runtime = ScopedRuntime::try_new(2, 4).unwrap();
        let names = ["", "a", "b"];
        let bodies = ["global", "child", "peer"];
        let mut owners: Vec<_> = names.iter().map(|name| runtime.try_scope(layer(name), capacity).unwrap()).collect();
        let mut capabilities: [Option<ScopeRegistration>; 8] = std::array::from_fn(|_| None);
        let mut model_capabilities = [None::<Capability>; 8];
        let mut generation = [0u64; 3];
        let mut closed = [false; 3];
        // Kind 0 is skills, kind 1 is MCP. Registration presence is independent.
        let mut active = [[None::<usize>; 2]; 3];
        let mut epoch = 0u64;
        for (step, command) in commands.iter().enumerate() {
            let context = format!("step {step}, {command:?}; live={active:?}, closed={closed:?}, generations={generation:?}");
            match *command {
                Command::Register { node, kind, slot, valid } => {
                    let expected = if closed[node] { Outcome::Cancelled }
                        else if !valid || active[node][kind].is_some() || active[node].iter().filter(|v| v.is_some()).count() == capacity
                            || (kind == 1 && active.iter().filter(|v| v[1].is_some()).count() == 2) { Outcome::Invalid }
                        else { Outcome::Ok };
                    let result = if kind == 0 {
                        owners[node].register_skill_provider(if valid { "shared" } else { "" }, Arc::new(Provider(bodies[node])))
                    } else {
                        owners[node].register_resource(if valid { "docs" } else { "" }, Arc::new(Provider(bodies[node])))
                    };
                    assert_eq!(outcome(&result), expected, "{context}");
                    if let Ok(handle) = result {
                        active[node][kind] = Some(step);
                        epoch += 1;
                        capabilities[slot] = Some(handle);
                        model_capabilities[slot] = Some(Capability { node, generation:generation[node], kind, registration:step });
                    }
                }
                Command::Dispose(slot) | Command::Invalidate(slot) => {
                    let cap = model_capabilities[slot];
                    let live = cap.is_some_and(|c| c.generation == generation[c.node] && active[c.node][c.kind] == Some(c.registration));
                    let removing = matches!(command, Command::Dispose(_));
                    let changed = live && (removing || cap.is_some_and(|c| c.kind == 0));
                    let result = capabilities[slot].as_ref().map_or(Ok(false), |cap| {
                        if removing { cap.dispose() } else { cap.invalidate() }
                    });
                    assert_eq!(result.unwrap(), changed, "{context}");
                    if changed {
                        epoch += 1;
                        if removing { let c = cap.unwrap(); active[c.node][c.kind] = None; }
                    }
                }
                Command::Forget(slot) => { capabilities[slot] = None; model_capabilities[slot] = None; }
                Command::Close(node) => {
                    epoch += active[node].iter().filter(|v| v.is_some()).count() as u64;
                    active[node] = [None; 2];
                    closed[node] = true;
                    owners[node].dispose().await.unwrap();
                }
                Command::Replace(node) => {
                    epoch += active[node].iter().filter(|v| v.is_some()).count() as u64;
                    active[node] = [None; 2];
                    generation[node] += 1;
                    closed[node] = false;
                    owners[node] = runtime.try_scope(layer(names[node]), capacity).unwrap();
                }
            }
            assert_eq!(runtime.topology().revision().unwrap(), epoch, "{context}");
            for (node, owner) in owners.iter().enumerate() {
                let winner = |kind: usize| if active[node][kind].is_some() { Some(node) } else if active[0][kind].is_some() { Some(0) } else { None };
                let view = owner.skills();
                view.refresh().unwrap();
                let expected: Vec<_> = winner(0).map(|i| bodies[i]).into_iter().collect();
                let catalog = view.catalog();
                assert_eq!(catalog.iter().map(|s| s.description.as_str()).collect::<Vec<_>>(), expected, "{context}, node {node}");
                if let Some(i) = winner(0) { assert_eq!(view.activate("research").unwrap().instructions, bodies[i], "{context}"); }
                let resources = owner.resources().unwrap();
                assert_eq!(resources.catalog().await.unwrap().is_empty(), winner(1).is_none(), "{context}, node {node}");
                if let Some(i) = winner(1) {
                    let call = ToolCall::try_call("model-call", "read_mcp_resource", json!({"server":"docs","uri":"docs://same"})).unwrap();
                    assert_eq!(resources.execute(&call, CancellationToken::new()).await.unwrap().data(), json!({"provider":bodies[i]}), "{context}, node {node}");
                }
            }
        }
    });
}
proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]
    #[test]
    fn mixed_owner_histories(capacity in 1..=3usize, sequence in prop::collection::vec(commands(), 1..81)) {
        history(capacity, sequence);
    }
}
