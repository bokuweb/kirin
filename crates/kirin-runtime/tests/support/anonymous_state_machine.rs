use super::*;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Command {
    Append(usize, usize, usize),
    Dispose(usize),
    Forget(usize),
    Close(usize),
    Replace(usize),
    Rebind(usize),
    Capture(usize, usize),
    OpenCursor(usize, usize),
    NextCursor(usize),
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        6 => (0..4usize, 0..3usize, 0..8usize).prop_map(|(node, value, slot)| Command::Append(node, value, slot)),
        3 => (0..8usize).prop_map(Command::Dispose),
        1 => (0..8usize).prop_map(Command::Forget),
        1 => (0..4usize).prop_map(Command::Close),
        2 => (0..4usize).prop_map(Command::Replace),
        2 => (0..4usize).prop_map(Command::Rebind),
        2 => (0..4usize, 0..4usize).prop_map(|(node, slot)| Command::Capture(node, slot)),
        2 => (0..4usize, 0..4usize).prop_map(|(node, slot)| Command::OpenCursor(node, slot)),
        3 => (0..4usize).prop_map(Command::NextCursor),
    ]
}
#[derive(Debug)]
struct Contribution {
    step: usize,
    node: usize,
    value: usize,
}
fn expected(live: &[Contribution], node: usize, parent: usize) -> Vec<usize> {
    let mut chain = vec![0];
    if node == 3 && parent != 0 {
        chain.push(parent);
    }
    if node != 0 {
        chain.push(node);
    }
    chain
        .into_iter()
        .flat_map(|ancestor| {
            live.iter()
                .filter(move |r| r.node == ancestor)
                .map(|r| r.value)
        })
        .collect()
}
#[derive(Debug, PartialEq)]
enum Outcome {
    Ok,
    Invalid,
    Cancelled,
}
fn outcome<T>(result: &kirin_core::Result<T>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(Error::Invalid(_)) => Outcome::Invalid,
        Err(Error::Cancelled) => Outcome::Cancelled,
        Err(error) => panic!("unexpected error {error}"),
    }
}
struct Retained {
    snapshot: ScopedAnonymousSnapshot<usize>,
    values: Vec<usize>,
    epoch: u64,
}
struct LiveCursor {
    cursor: ScopedAnonymousCursor<usize>,
    node: usize,
    seen: Vec<usize>,
    detached: bool,
    done: bool,
}

// Flat contributions with command-index identity predict observations; no
// production storage, IDs, topology helpers or admission logic is reused.
fn history(capacity: usize, budget: usize, commands: Vec<Command>) {
    let executor = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    executor.block_on(async move {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_anonymous_registry::<usize>(capacity).unwrap();
        let names = ["", "a", "b", "c"];
        let mut owners: Vec<_> = names.iter().map(|name| runtime.try_scope(layer(name), budget).unwrap()).collect();
        let path = |node| kirin_core::ScopePath::try_new(layer(names[node]).path().to_vec()).unwrap();
        let binding = runtime.topology().write().unwrap().bind_parent(path(3), path(1)).unwrap();
        let views: Vec<_> = owners.iter().map(|owner| registry.view(owner).unwrap()).collect();
        let mut parent = 1;
        let mut epoch = 1;
        let mut closed = [false; 4];
        let mut live: Vec<Contribution> = vec![];
        let mut handles: [Option<ScopeRegistration>; 8] = std::array::from_fn(|_| None);
        let mut handle_steps = [None; 8];
        let mut retained: [Option<Retained>; 4] = std::array::from_fn(|_| None);
        let mut cursors: [Option<LiveCursor>; 4] = std::array::from_fn(|_| None);
        for (step, command) in commands.iter().enumerate() {
            let context = format!("step={step}, command={command:?}, live={live:?}, closed={closed:?}, parent={parent}");
            match *command {
                Command::Append(node, value, slot) => {
                    let wanted = if closed[node] { Outcome::Cancelled }
                        else if live.len() == capacity || live.iter().filter(|r| r.node == node).count() == budget { Outcome::Invalid }
                        else { Outcome::Ok };
                    let result = owners[node].append_value(&registry, Arc::new(value));
                    assert_eq!(outcome(&result), wanted, "{context}");
                    if let Ok(handle) = result {
                        live.push(Contribution { step, node, value });
                        handles[slot] = Some(handle);
                        handle_steps[slot] = Some(step);
                        epoch += 1;
                    }
                }
                Command::Dispose(slot) => {
                    let position = handle_steps[slot].and_then(|id| live.iter().position(|r| r.step == id));
                    assert_eq!(handles[slot].as_ref().map_or(Ok(false), ScopeRegistration::dispose).unwrap(), position.is_some(), "{context}");
                    if let Some(index) = position { live.remove(index); epoch += 1; }
                }
                Command::Forget(slot) => { handles[slot] = None; handle_steps[slot] = None; }
                Command::Close(node) | Command::Replace(node) => {
                    epoch += live.iter().filter(|r| r.node == node).count() as u64;
                    live.retain(|r| r.node != node);
                    if matches!(command, Command::Close(_)) {
                        owners[node].dispose().await.unwrap();
                        closed[node] = true;
                    } else {
                        owners[node] = runtime.try_scope(layer(names[node]), budget).unwrap();
                        closed[node] = false;
                    }
                }
                Command::Rebind(next) => {
                    let result = binding.rebind(path(next));
                    if next == 3 { assert!(matches!(result, Err(Error::Invalid(_))), "{context}"); }
                    else {
                        assert_eq!(result.unwrap(), next != parent, "{context}");
                        if next != parent { parent = next; epoch += 1; }
                    }
                }
                Command::Capture(node, slot) => retained[slot] = Some(Retained {
                    snapshot: views[node].snapshot().unwrap(), values: expected(&live, node, parent), epoch,
                }),
                Command::OpenCursor(node, slot) => {
                    let cursor = views[node].local_values().unwrap();
                    assert_eq!(cursor.is_some(), live.iter().any(|r| r.node == node), "{context}");
                    cursors[slot] = cursor.map(|cursor| LiveCursor { cursor, node, seen: vec![], detached: false, done: false });
                }
                Command::NextCursor(slot) => {
                    if let Some(cursor) = &mut cursors[slot] {
                        let next = live.iter().find(|r| !cursor.detached && !cursor.done && r.node == cursor.node && !cursor.seen.contains(&r.step));
                        assert_eq!(cursor.cursor.try_next().unwrap().map(|value| *value), next.map(|r| r.value), "{context}");
                        if let Some(record) = next { cursor.seen.push(record.step); }
                        else { cursor.done = true; }
                    }
                }
            }
            for cursor in cursors.iter_mut().flatten() {
                if !live.iter().any(|r| r.node == cursor.node) { cursor.detached = true; }
            }
            assert_eq!(runtime.topology().revision().unwrap(), epoch, "{context}");
            for (node, view) in views.iter().enumerate() {
                let snapshot = view.snapshot().unwrap();
                let wanted = expected(&live, node, parent);
                assert_eq!(snapshot.revision(), epoch, "{context}");
                assert_eq!(snapshot.len(), wanted.len(), "{context}");
                assert_eq!(snapshot.is_empty(), wanted.is_empty(), "{context}");
                assert_eq!(observed(&snapshot), wanted, "{context}");
            }
            for old in retained.iter().flatten() {
                assert_eq!(old.snapshot.revision(), old.epoch, "{context}");
                assert_eq!(observed(&old.snapshot), old.values, "{context}");
            }
        }
        for owner in &owners { owner.dispose().await.unwrap(); }
        for cursor in cursors.iter_mut().flatten() { assert!(cursor.cursor.try_next().unwrap().is_none()); }
        for view in views { assert!(view.snapshot().unwrap().is_empty()); }
    });
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn anonymous_values_match_independent_histories(
        capacity in 1..9usize, budget in 1..5usize,
        commands in prop::collection::vec(command(), 1..81),
    ) { history(capacity, budget, commands); }
}
