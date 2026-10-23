use kirin_core::{Error, ScopePath, ScopeTopology};
fn path(parts: &[&str]) -> ScopePath {
    ScopePath::try_new(parts.iter().map(|s| s.to_string()).collect()).unwrap()
}

#[test]
fn checked_paths_and_foreign_capabilities_cannot_bypass_validation() {
    let maximum = vec!["é".repeat(64); 32];
    let valid = ScopePath::try_new(maximum).unwrap();
    assert_eq!(
        serde_json::from_str::<ScopePath>(&serde_json::to_string(&valid).unwrap()).unwrap(),
        valid
    );
    for invalid in [
        vec!["a".into(); 33],
        vec!["é".repeat(65)],
        vec!["\u{7f}".into()],
        vec![" ".into()],
    ] {
        assert!(matches!(
            ScopePath::try_new(invalid.clone()),
            Err(Error::Invalid(_))
        ));
        assert!(serde_json::from_value::<ScopePath>(serde_json::json!(invalid)).is_err());
    }
    let first = ScopeTopology::try_new(1).unwrap();
    let second = ScopeTopology::try_new(1).unwrap();
    let binding = first.bind_parent(path(&["child"]), path(&["a"])).unwrap();
    assert!(matches!(
        second.write().unwrap().rebind(&binding, path(&["b"])),
        Err(Error::Invalid(_))
    ));
    assert_eq!(first.revision().unwrap(), 1);
    assert_eq!(second.revision().unwrap(), 0);
    assert_eq!(
        first.read().unwrap().chain(&path(&["child"])),
        vec![path(&["child"]), path(&["a"]), path(&[])]
    );
}
#[test]
fn checked_shared_topology_rejects_cycles_without_publication() {
    assert!(ScopeTopology::try_new(0).is_err());
    assert!(ScopeTopology::try_new(257).is_err());
    assert!(ScopePath::try_new(vec!["\n".into()]).is_err());
    let topology = ScopeTopology::try_new(2).unwrap();
    let receiver = topology.subscribe();
    let binding = topology.bind_parent(path(&["a"]), path(&["b"])).unwrap();
    let epoch = topology.revision().unwrap();
    assert_eq!(epoch, 1);
    assert_eq!(
        topology.read().unwrap().chain(&path(&["a", "child"])),
        vec![path(&["a", "child"]), path(&["a"]), path(&["b"]), path(&[])]
    );
    assert!(matches!(
        binding.rebind(path(&["a", "child"])),
        Err(Error::Invalid(_))
    ));
    assert!(!binding.rebind(path(&["b"])).unwrap());
    assert_eq!(topology.revision().unwrap(), epoch);
    assert_eq!(*receiver.borrow(), epoch);
    assert!(topology.bind_parent(path(&["a"]), path(&[])).is_err());
    let other = topology.bind_parent(path(&["b"]), path(&[])).unwrap();
    assert!(topology.bind_parent(path(&["c"]), path(&[])).is_err());
    assert!(binding.rebind(path(&[])).unwrap());
    drop(other);
    assert!(topology.bind_parent(path(&["b"]), path(&[])).is_err());
    drop(topology);
    assert!(matches!(binding.rebind(path(&[])), Err(Error::Cancelled)));
}
