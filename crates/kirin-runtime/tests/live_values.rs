use kirin_runtime::*;
use kirin_skills::SkillLayer;
use std::sync::Arc;

fn layer(name: &str) -> SkillLayer {
    SkillLayer::try_new(if name.is_empty() {
        vec![]
    } else {
        vec![name.into()]
    })
    .unwrap()
}

#[test]
fn named_cursor_observes_insertion_deletion_and_reinsertion_in_one_generation() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_registry::<usize>(8).unwrap();
    let owner = runtime.try_scope(layer("a"), 8).unwrap();
    let view = registry.view(&owner).unwrap();
    assert!(view.local_entries().unwrap().is_none());
    assert_eq!(runtime.topology().revision().unwrap(), 0);
    let first = owner.register_value(&registry, "a", Arc::new(1)).unwrap();
    let removed = owner.register_value(&registry, "b", Arc::new(2)).unwrap();
    let mut cursor = view.local_entries().unwrap().unwrap();
    assert_eq!(
        cursor.try_next().unwrap().map(|(k, v)| (k, *v)),
        Some(("a".into(), 1))
    );
    removed.dispose().unwrap();
    first.dispose().unwrap();
    owner.register_value(&registry, "c", Arc::new(3)).unwrap();
    // Draining ends the old generation even before the next read.
    assert!(cursor.try_next().unwrap().is_none());
    let mut cursor = view.local_entries().unwrap().unwrap();
    owner.register_value(&registry, "a", Arc::new(4)).unwrap();
    assert_eq!(
        cursor.try_next().unwrap().map(|(k, v)| (k, *v)),
        Some(("c".into(), 3))
    );
    assert_eq!(
        cursor.try_next().unwrap().map(|(k, v)| (k, *v)),
        Some(("a".into(), 4))
    );
    assert!(cursor.try_next().unwrap().is_none());
    owner.register_value(&registry, "b", Arc::new(5)).unwrap();
    assert!(cursor.try_next().unwrap().is_none());
}

#[test]
fn anonymous_cursor_is_exact_layer_and_does_not_keep_owner_or_values_alive() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_anonymous_registry::<usize>(8).unwrap();
    let global = runtime.try_scope(layer(""), 8).unwrap();
    let owner = runtime.try_scope(layer("a"), 8).unwrap();
    let view = registry.view(&owner).unwrap();
    global.append_value(&registry, Arc::new(0)).unwrap();
    assert!(view.local_values().unwrap().is_none());
    let value = Arc::new(1);
    let weak = Arc::downgrade(&value);
    let first = owner.append_value(&registry, value.clone()).unwrap();
    owner.append_value(&registry, value).unwrap();
    let mut cursor = view.local_values().unwrap().unwrap();
    let mut other = view.local_values().unwrap().unwrap();
    assert_eq!(*cursor.try_next().unwrap().unwrap(), 1);
    first.dispose().unwrap();
    owner.append_value(&registry, Arc::new(2)).unwrap();
    assert_eq!(*cursor.try_next().unwrap().unwrap(), 1);
    assert_eq!(*other.try_next().unwrap().unwrap(), 1);
    assert_eq!(*cursor.try_next().unwrap().unwrap(), 2);
    drop(owner);
    assert!(weak.upgrade().is_none());
    assert!(cursor.try_next().unwrap().is_none());
    assert!(other.try_next().unwrap().is_none());
    assert!(view.local_values().unwrap().is_none());
    assert_eq!(
        *view.snapshot().unwrap().values().next().unwrap().as_ref(),
        0
    );
}

#[test]
fn shared_histories_match_actual_deepseek_entry_iterators() {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    let cases: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_live_values.json")).unwrap();
    for named in [true, false] {
        for case in cases.as_array().unwrap() {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let registry = runtime.try_registry::<usize>(16).unwrap();
            let anonymous = runtime.try_anonymous_registry::<usize>(16).unwrap();
            let owner = runtime.try_scope(layer("a"), 16).unwrap();
            let mut handles = BTreeMap::<String, ScopeRegistration>::new();
            let mut cursors = BTreeMap::<String, ScopedValueCursor<usize>>::new();
            let mut anonymous_cursors = BTreeMap::<String, ScopedAnonymousCursor<usize>>::new();
            for (step, command) in case["commands"].as_array().unwrap().iter().enumerate() {
                let id = command["id"].as_str().unwrap();
                match command["op"].as_str().unwrap() {
                    "insert" => {
                        let value = Arc::new(command["value"].as_u64().unwrap() as usize);
                        let receipt = if named {
                            owner.register_value(
                                &registry,
                                command["name"].as_str().unwrap(),
                                value,
                            )
                        } else {
                            owner.append_value(&anonymous, value)
                        }
                        .unwrap();
                        handles.insert(id.into(), receipt);
                    }
                    "dispose" => {
                        handles[id].dispose().unwrap();
                    }
                    "open" => {
                        if named {
                            cursors.insert(
                                id.into(),
                                registry
                                    .view(&owner)
                                    .unwrap()
                                    .local_entries()
                                    .unwrap()
                                    .unwrap(),
                            );
                        } else {
                            anonymous_cursors.insert(
                                id.into(),
                                anonymous
                                    .view(&owner)
                                    .unwrap()
                                    .local_values()
                                    .unwrap()
                                    .unwrap(),
                            );
                        }
                    }
                    "next" => {
                        let epoch = runtime.topology().revision().unwrap();
                        let actual = if named {
                            cursors
                                .get_mut(id)
                                .unwrap()
                                .try_next()
                                .unwrap()
                                .map(|(name, value)| json!([name, *value]))
                        } else {
                            anonymous_cursors
                                .get_mut(id)
                                .unwrap()
                                .try_next()
                                .unwrap()
                                .map(|value| json!(*value))
                        }
                        .unwrap_or(Value::Null);
                        let expected = if named || command["expected"].is_null() {
                            command["expected"].clone()
                        } else {
                            command["expected"][1].clone()
                        };
                        assert_eq!(
                            actual, expected,
                            "named={named}, case={}, step={step}",
                            case["name"]
                        );
                        assert_eq!(runtime.topology().revision().unwrap(), epoch);
                    }
                    op => panic!("unknown fixture operation {op}"),
                }
            }
        }
    }
}

#[test]
fn cursor_and_layer_drain_races_never_visit_a_replacement_generation() {
    for _ in 0..64 {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_anonymous_registry::<usize>(2).unwrap();
        let owner = runtime.try_scope(layer("a"), 2).unwrap();
        let old = owner.append_value(&registry, Arc::new(1)).unwrap();
        let mut cursor = registry
            .view(&owner)
            .unwrap()
            .local_values()
            .unwrap()
            .unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let reader_barrier = barrier.clone();
        let reader = std::thread::spawn(move || {
            reader_barrier.wait();
            let value = cursor.try_next().unwrap().map(|value| *value);
            (cursor, value)
        });
        barrier.wait();
        old.dispose().unwrap();
        owner.append_value(&registry, Arc::new(2)).unwrap();
        let (mut cursor, value) = reader.join().unwrap();
        assert!(value.is_none() || value == Some(1));
        assert!(cursor.try_next().unwrap().is_none());
        assert_eq!(runtime.topology().revision().unwrap(), 3);
    }
}

#[test]
fn owners_sharing_a_layer_keep_the_generation_until_its_last_contribution_is_removed() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let registry = runtime.try_registry::<usize>(4).unwrap();
    let first = runtime.try_scope(layer("a"), 4).unwrap();
    let second = runtime.try_scope(layer("a"), 4).unwrap();
    first.register_value(&registry, "a", Arc::new(1)).unwrap();
    second.register_value(&registry, "b", Arc::new(2)).unwrap();
    let mut cursor = registry
        .view(&first)
        .unwrap()
        .local_entries()
        .unwrap()
        .unwrap();
    drop(first);
    second.register_value(&registry, "a", Arc::new(3)).unwrap();
    assert_eq!(
        cursor.try_next().unwrap().map(|(n, v)| (n, *v)),
        Some(("b".into(), 2))
    );
    assert_eq!(
        cursor.try_next().unwrap().map(|(n, v)| (n, *v)),
        Some(("a".into(), 3))
    );
    drop(second);
    assert!(cursor.try_next().unwrap().is_none());
}
