use super::*;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Command {
    Register(usize, usize, usize, bool),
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
        6 => (0..4usize, 0..4usize, 0..8usize, prop::bool::weighted(0.9))
            .prop_map(|(node, name, slot, valid)| Command::Register(node, name, slot, valid)),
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
#[derive(Clone, Debug)]
struct Record {
    id: usize,
    node: usize,
    name: usize,
}
fn expected(records: &[Record], node: usize, parent: usize) -> Vec<(String, usize)> {
    let chain = if node == 0 {
        vec![0]
    } else if node == 3 && parent != 0 {
        vec![0, parent, 3]
    } else {
        vec![0, node]
    };
    let mut result: Vec<(String, usize)> = vec![];
    for ancestor in chain {
        for record in records.iter().filter(|r| r.node == ancestor) {
            let name = format!("name{}", record.name);
            if let Some(entry) = result.iter_mut().find(|(n, _)| *n == name) {
                entry.1 = record.id;
            } else {
                result.push((name, record.id));
            }
        }
    }
    result
}
fn observe(snapshot: &ScopedValueSnapshot<usize>) -> Vec<(String, usize)> {
    snapshot
        .entries()
        .map(|(name, value)| (name.to_owned(), **value))
        .collect()
}
#[derive(Debug, PartialEq)]
enum Outcome {
    Ok,
    Invalid,
    Cancelled,
}
struct Retained {
    snapshot: ScopedValueSnapshot<usize>,
    values: Vec<(String, usize)>,
    revision: u64,
}
struct LiveCursor {
    cursor: ScopedValueCursor<usize>,
    node: usize,
    seen: Vec<usize>,
    detached: bool,
    done: bool,
}
fn outcome<T>(result: &kirin_core::Result<T>) -> Outcome {
    match result {
        Ok(_) => Outcome::Ok,
        Err(Error::Invalid(_)) => Outcome::Invalid,
        Err(Error::Cancelled) => Outcome::Cancelled,
        Err(error) => panic!("unexpected error {error}"),
    }
}

// The model keeps flat live contributions and insertion order, not production
// owner IDs, registry storage, validation or topology/merge implementations.
fn history(registry_capacity: usize, owner_capacity: usize, commands: Vec<Command>) {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async move {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_registry::<usize>(registry_capacity).unwrap();
        let names = ["", "a", "b", "c"];
        let mut owners: Vec<_> = names.iter().map(|n| runtime.try_scope(layer(n), owner_capacity).unwrap()).collect();
        let binding = runtime.topology().write().unwrap().bind_parent(path("c"), path("a")).unwrap();
        let views: Vec<_> = owners.iter().map(|o| registry.view(o).unwrap()).collect();
        let mut parent = 1;
        let mut epoch = 1;
        let mut closed = [false; 4];
        let mut records: Vec<Record> = vec![];
        let mut capabilities: [Option<ScopeRegistration>; 8] = std::array::from_fn(|_| None);
        let mut model_capabilities = [None::<usize>; 8];
        let mut retained: [Option<Retained>; 4] = std::array::from_fn(|_| None);
        let mut cursors: [Option<LiveCursor>; 4] = std::array::from_fn(|_| None);
        for (step, command) in commands.iter().enumerate() {
            let context = format!("step={step}, command={command:?}, closed={closed:?}, live={records:?}, parent={parent}");
            match *command {
                Command::Register(node, name, slot, valid) => {
                    let expected = if closed[node] { Outcome::Cancelled }
                        else if !valid || records.len() == registry_capacity
                            || records.iter().filter(|r| r.node == node).count() == owner_capacity
                            || records.iter().any(|r| r.node == node && r.name == name) { Outcome::Invalid }
                        else { Outcome::Ok };
                    let name_input = if valid { format!("name{name}") } else { String::new() };
                    let result = owners[node].register_value(&registry, &name_input, Arc::new(step));
                    assert_eq!(outcome(&result), expected, "{context}");
                    if let Ok(capability) = result {
                        records.push(Record { id: step, node, name });
                        capabilities[slot] = Some(capability);
                        model_capabilities[slot] = Some(step);
                        epoch += 1;
                    }
                }
                Command::Dispose(slot) => {
                    let position = model_capabilities[slot].and_then(|id| records.iter().position(|r| r.id == id));
                    assert_eq!(capabilities[slot].as_ref().map_or(Ok(false), ScopeRegistration::dispose).unwrap(), position.is_some(), "{context}");
                    if let Some(index) = position { records.remove(index); epoch += 1; }
                }
                Command::Forget(slot) => { capabilities[slot] = None; model_capabilities[slot] = None; }
                Command::Close(node) | Command::Replace(node) => {
                    epoch += records.iter().filter(|r| r.node == node).count() as u64;
                    records.retain(|r| r.node != node);
                    if matches!(command, Command::Close(_)) {
                        owners[node].dispose().await.unwrap();
                        closed[node] = true;
                    } else {
                        owners[node] = runtime.try_scope(layer(names[node]), owner_capacity).unwrap();
                        closed[node] = false;
                    }
                }
                Command::Rebind(next) => {
                    let result = binding.rebind(path(names[next]));
                    if next == 3 { assert!(matches!(result, Err(Error::Invalid(_))), "{context}"); }
                    else {
                        assert_eq!(result.unwrap(), next != parent, "{context}");
                        if next != parent { epoch += 1; parent = next; }
                    }
                }
                Command::Capture(node, slot) => {
                    retained[slot] = Some(Retained {
                        snapshot: views[node].snapshot().unwrap(),
                        values: expected(&records, node, parent),
                        revision: epoch,
                    });
                }
                Command::OpenCursor(node, slot) => {
                    let cursor = views[node].local_entries().unwrap();
                    assert_eq!(cursor.is_some(), records.iter().any(|r| r.node == node), "{context}");
                    cursors[slot] = cursor.map(|cursor| LiveCursor { cursor, node, seen: vec![], detached: false, done: false });
                }
                Command::NextCursor(slot) => {
                    if let Some(cursor) = &mut cursors[slot] {
                        let next = records.iter().find(|r| !cursor.detached && !cursor.done && r.node == cursor.node && !cursor.seen.contains(&r.id));
                        let wanted = next.map(|r| (format!("name{}", r.name), r.id));
                        assert_eq!(cursor.cursor.try_next().unwrap().map(|(name, value)| (name, *value)), wanted, "{context}");
                        if let Some(record) = next { cursor.seen.push(record.id); }
                        else { cursor.done = true; }
                    }
                }
            }
            // A layer draining detaches every existing cursor, even if another
            // contribution is inserted before that cursor's next operation.
            for cursor in cursors.iter_mut().flatten() {
                if !records.iter().any(|r| r.node == cursor.node) { cursor.detached = true; }
            }
            assert_eq!(runtime.topology().revision().unwrap(), epoch, "{context}");
            for (node, view) in views.iter().enumerate() {
                let snapshot = view.snapshot().unwrap();
                let wanted = expected(&records, node, parent);
                assert_eq!(snapshot.revision(), epoch, "{context}");
                assert_eq!(snapshot.len(), wanted.len(), "{context}");
                assert_eq!(observe(&snapshot), wanted, "{context}");
                for name in 0..4 {
                    let name = format!("name{name}");
                    assert_eq!(view.get(&name).unwrap().as_deref().copied(), wanted.iter().find(|(n, _)| *n == name).map(|(_, v)| *v), "{context}");
                }
            }
            for retained in retained.iter().flatten() {
                assert_eq!(retained.snapshot.revision(), retained.revision, "{context}");
                assert_eq!(observe(&retained.snapshot), retained.values, "{context}");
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
    fn named_values_match_independent_histories(
        registry_capacity in 1..9usize,
        owner_capacity in 1..5usize,
        commands in prop::collection::vec(command(), 1..81),
    ) { history(registry_capacity, owner_capacity, commands); }
}
