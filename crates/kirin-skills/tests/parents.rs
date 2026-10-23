use kirin_core::*;
use kirin_skills::*;
use tokio_util::sync::CancellationToken;

fn layer(path: &[&str]) -> SkillLayer {
    SkillLayer::try_new(path.iter().map(|s| (*s).into()).collect()).unwrap()
}
fn skill(body: &str) -> ActiveSkill {
    ActiveSkill::try_new(ActiveSkillData {
        resource_directory: None,
        info: SkillInfo::try_new(SkillInfoData {
            display_name: None,
            name: "research".into(),
            description: "Research".into(),
            digest: digest(body),
            model_invocable: true,
            user_invocable: true,
        })
        .unwrap(),
        instructions: body.into(),
        allowed_tools: vec![],
        references: vec![],
    })
    .unwrap()
}

#[tokio::test]
async fn existing_cached_views_follow_parent_changes_and_reject_stale_loads() {
    let registry = SkillLayers::try_new(8).unwrap();
    let first = registry
        .register_skill(layer(&["a"]), skill("first"))
        .unwrap();
    let second = registry
        .register_skill(layer(&["b"]), skill("second"))
        .unwrap();
    let view = registry.view(layer(&["a", "child", "leaf"]));
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "first");
    let mut changes = registry.subscribe();
    let binding = registry
        .bind_parent(layer(&["a", "child"]), layer(&["a"]))
        .unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    let revision = registry.revision().unwrap();
    assert!(!binding.rebind(layer(&["a"])).unwrap());
    assert_eq!(registry.revision().unwrap(), revision);
    assert!(!changes.has_changed().unwrap());
    view.refresh().unwrap();
    assert!(binding.rebind(layer(&["b"])).unwrap());
    assert!(matches!(view.activate("research"), Err(Error::Integrity)));
    view.refresh_async(CancellationToken::new()).await.unwrap();
    assert_eq!(
        view.activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
            .await
            .unwrap()
            .instructions,
        "second"
    );
    assert!(
        registry
            .bind_parent(layer(&["a", "child"]), layer(&[]))
            .is_err()
    );
    drop(binding);
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "second");
    assert!(
        registry
            .bind_parent(layer(&["a", "child"]), layer(&[]))
            .is_err()
    );
    first.dispose().unwrap();
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "second");
    second.dispose().unwrap();
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
}

#[test]
fn parent_cycles_capacity_and_lifetime_are_validated_before_publication() {
    let registry = SkillLayers::try_new(1).unwrap();
    let revision = registry.revision().unwrap();
    for (child, parent) in [
        (layer(&[]), layer(&["a"])),
        (layer(&["a"]), layer(&["a"])),
        (layer(&["a"]), layer(&["a", "child"])),
    ] {
        assert!(matches!(
            registry.bind_parent(child, parent),
            Err(Error::Invalid(_))
        ));
        assert_eq!(registry.revision().unwrap(), revision);
    }
    let binding = registry.bind_parent(layer(&["a"]), layer(&["b"])).unwrap();
    let revision = registry.revision().unwrap();
    assert!(matches!(
        registry.bind_parent(layer(&["b"]), layer(&["a", "child"])),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        binding.rebind(layer(&["a", "child"])),
        Err(Error::Invalid(_))
    ));
    assert_eq!(registry.revision().unwrap(), revision);
    drop(registry);
    assert!(matches!(binding.rebind(layer(&[])), Err(Error::Cancelled)));

    let registry = SkillLayers::try_new(1).unwrap();
    let mut bindings = Vec::new();
    let identities: Vec<_> = (0..256)
        .map(|i| SkillLayer::try_new(vec![format!("scope-{i}")]).unwrap())
        .collect();
    for (i, child) in identities.iter().enumerate() {
        let parent = i
            .checked_sub(1)
            .map_or_else(|| layer(&[]), |n| identities[n].clone());
        bindings.push(registry.bind_parent(child.clone(), parent).unwrap());
    }
    let revision = registry.revision().unwrap();
    assert!(
        registry
            .bind_parent(layer(&["overflow"]), layer(&[]))
            .is_err()
    );
    assert!(bindings[0].rebind(identities[255].clone()).is_err());
    assert_eq!(registry.revision().unwrap(), revision);
    let _provider = registry
        .register_skill(identities[0].clone(), skill("root"))
        .unwrap();
    let view = registry.view(identities[255].clone());
    view.refresh().unwrap();
    assert_eq!(view.activate("research").unwrap().instructions, "root");
    assert!(bindings[255].rebind(layer(&[])).unwrap());
    view.refresh().unwrap();
    assert!(view.catalog().is_empty());
}

mod histories {
    use super::*;
    use proptest::prelude::*;
    use serde_json::Value;
    use std::sync::Arc;

    fn scope(node: usize) -> SkillLayer {
        match node {
            0 => layer(&[]),
            1 => layer(&["a"]),
            2 => layer(&["b"]),
            3 => layer(&["a", "child"]),
            4 => layer(&["a", "child", "leaf"]),
            _ => layer(&["b", "child"]),
        }
    }
    struct Provider {
        name: String,
        rank: i8,
        value: ActiveSkill,
    }
    impl SkillProvider for Provider {
        fn list(&self) -> Result<SkillObservation> {
            SkillObservation::try_new(
                vec![SkillCandidate::try_new(
                    self.value.info.clone(),
                    self.name.clone(),
                    self.rank.into(),
                    Value::Null,
                )?],
                true,
            )
        }
        fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
            Ok(self.value.clone())
        }
        fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
            Err(Error::Integrity)
        }
    }
    #[derive(Clone, Debug)]
    enum Command {
        Register(usize, i8),
        Dispose(usize),
        Bind(usize, usize),
        Reparent(usize, usize),
        DropBinding(usize),
        Observe,
    }
    #[derive(Clone, Debug)]
    struct Row {
        rank: i8,
        order: u64,
        active: bool,
    }
    // This oracle computes a transitive-closure matrix, rather than walking
    // the production ancestry iterator or duplicating its depth comparator.
    fn closure(parents: &[usize; 6]) -> [[bool; 6]; 6] {
        let mut reach = [[false; 6]; 6];
        for node in 0..6 {
            reach[node][node] = true;
            reach[node][parents[node]] = true;
        }
        for via in 0..6 {
            for from in 0..6 {
                for to in 0..6 {
                    reach[from][to] |= reach[from][via] && reach[via][to];
                }
            }
        }
        reach
    }
    fn commands() -> impl Strategy<Value = Vec<Command>> {
        prop::collection::vec(
            prop_oneof![
                5 => (0usize..12, -2i8..3).prop_map(|(slot, rank)| Command::Register(slot, rank)),
                3 => (0usize..12).prop_map(Command::Dispose),
                3 => (0usize..6, 0usize..6).prop_map(|(child, parent)| Command::Bind(child, parent)),
                6 => (0usize..6, 0usize..6).prop_map(|(child, parent)| Command::Reparent(child, parent)),
                1 => (0usize..6).prop_map(Command::DropBinding),
                1 => Just(Command::Observe),
            ],
            1..73,
        )
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(96))]
        #[test]
        fn parent_and_provider_histories_match_independent_graph(commands in commands(), capacity in 0usize..9) {
            let registry = SkillLayers::try_new(capacity).unwrap();
            let views: Vec<_> = (0..6).map(|node| registry.view(scope(node))).collect();
            let mut changes = registry.subscribe();
            let mut bindings: Vec<Option<SkillParentBinding>> = (0..6).map(|_| None).collect();
            let mut handles: Vec<Option<SkillRegistration>> = (0..12).map(|_| None).collect();
            let mut rows: Vec<Option<Row>> = vec![None; 12];
            let mut parents = [0, 0, 0, 1, 3, 2];
            let mut bound = [false; 6];
            let mut owned = [false; 6];
            let (mut revision, mut order) = (0, 0);
            for (step, command) in commands.iter().enumerate() {
                let before = revision;
                match *command {
                    Command::Register(slot, rank) => {
                        let name = format!("provider-{}", slot % 2);
                        let result = registry.register_provider(scope(slot / 2), &name, Arc::new(Provider {
                            name: name.clone(), rank, value: skill(&format!("registration-{}", order + 1)),
                        }));
                        if rows[slot].as_ref().is_some_and(|row| row.active) {
                            prop_assert!(matches!(result, Err(Error::Invalid(_))), "step {step}: {command:?}");
                        } else {
                            handles[slot] = Some(result.unwrap()); order += 1; revision += 1;
                            rows[slot] = Some(Row { rank, order, active: true });
                        }
                    }
                    Command::Dispose(slot) => {
                        let active = rows[slot].as_ref().is_some_and(|row| row.active);
                        let actual = handles[slot].as_ref().is_some_and(|handle| handle.dispose().unwrap());
                        prop_assert_eq!(actual, active, "step {}: {:?}", step, command);
                        if active { rows[slot].as_mut().unwrap().active = false; revision += 1; }
                    }
                    Command::Bind(child, parent) | Command::Reparent(child, parent) => {
                        let rebind = matches!(command, Command::Reparent(..)) && owned[child];
                        let invalid = (!rebind && bound[child]) || child == 0 || closure(&parents)[parent][child];
                        let actual = if rebind {
                            bindings[child].as_ref().unwrap().rebind(scope(parent))
                        } else {
                            registry.bind_parent(scope(child), scope(parent)).map(|binding| {
                                bindings[child] = Some(binding); true
                            })
                        };
                        if invalid {
                            prop_assert!(matches!(actual, Err(Error::Invalid(_))), "step {step}: {command:?}, {parents:?}");
                        } else {
                            let changed = !rebind || parents[child] != parent;
                            prop_assert_eq!(actual.unwrap(), changed, "step {}: {:?}", step, command);
                            parents[child] = parent; bound[child] = true; owned[child] = true;
                            if changed { revision += 1; }
                        }
                    }
                    Command::DropBinding(child) => { bindings[child] = None; owned[child] = false; }
                    Command::Observe => {}
                }
                prop_assert_eq!(registry.revision().unwrap(), revision, "step {}: {:?}", step, command);
                prop_assert_eq!(changes.has_changed().unwrap(), revision != before, "step {}: {:?}", step, command);
                changes.borrow_and_update();
                let reach = closure(&parents);
                for (node, view) in views.iter().enumerate() {
                    let visible: Vec<_> = rows.iter().enumerate().filter_map(|(slot, row)| {
                        row.as_ref().filter(|row| row.active && reach[node][slot / 2]).map(|row| (slot, row))
                    }).collect();
                    let expected = visible.iter().filter(|(slot, _)| !visible.iter().any(|(other, _)| {
                        other / 2 != slot / 2 && reach[other / 2][slot / 2]
                    })).min_by_key(|(_, row)| (row.rank, row.order));
                    let snapshot = view.observe().unwrap();
                    prop_assert!(snapshot.is_complete(), "step {step}: {command:?}, view {node}");
                    prop_assert_eq!(snapshot.revision(), revision);
                    let provider = expected.map(|(slot, _)| format!("provider-{}", slot % 2));
                    prop_assert_eq!(snapshot.provider("research"), provider.as_deref(), "step {}: {:?}, view {}", step, command, node);
                    view.refresh().unwrap();
                    if let Some((_, row)) = expected {
                        let body = format!("registration-{}", row.order);
                        let catalog = view.catalog();
                        let active = view.activate("research").unwrap();
                        prop_assert_eq!(&catalog[0].digest, &digest(&body), "step {}: {:?}, view {}", step, command, node);
                        prop_assert_eq!(&active.instructions, &body, "step {}: {:?}, view {}", step, command, node);
                    } else {
                        prop_assert!(view.catalog().is_empty());
                        prop_assert!(matches!(view.activate("research"), Err(Error::Invalid(_))));
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn parent_changes_during_discovery_and_loading_do_not_publish_old_results() {
    use async_trait::async_trait;
    use serde_json::Value;
    use std::sync::Arc;
    use tokio::sync::Notify;

    struct Gated {
        loading: bool,
        started: Notify,
        release: Notify,
    }
    impl Gated {
        async fn gate(&self) {
            self.started.notify_one();
            self.release.notified().await;
        }
    }
    #[async_trait]
    impl AsyncSkillProvider for Gated {
        async fn list(&self, _: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
            if !self.loading {
                self.gate().await;
            }
            SkillObservation::try_new(
                vec![SkillCandidate::try_new(
                    skill("old").info.clone(),
                    "gated".into(),
                    0.0,
                    Value::Null,
                )?],
                true,
            )
        }
        async fn get(
            &self,
            _: &SkillCandidate,
            _: &SkillLookup,
            _: CancellationToken,
        ) -> Result<ActiveSkill> {
            if self.loading {
                self.gate().await;
            }
            Ok(skill("old"))
        }
        async fn reference(
            &self,
            _: &SkillCandidate,
            _: &str,
            _: &SkillLookup,
            _: CancellationToken,
        ) -> Result<String> {
            Err(Error::Integrity)
        }
    }
    for loading in [false, true] {
        let registry = SkillLayers::try_new(4).unwrap();
        let gated = Arc::new(Gated {
            loading,
            started: Notify::new(),
            release: Notify::new(),
        });
        let _old = registry
            .register_async_provider(layer(&["a"]), "gated", gated.clone())
            .unwrap();
        let _new = registry
            .register_skill(layer(&["b"]), skill("new"))
            .unwrap();
        let binding = registry
            .bind_parent(layer(&["child"]), layer(&["a"]))
            .unwrap();
        let view = registry.view_in(
            layer(&["child"]),
            SkillLookup::try_new(std::env::temp_dir()).unwrap(),
        );
        if loading {
            view.refresh_async(CancellationToken::new()).await.unwrap();
        }
        let task_view = view.clone();
        let pending = tokio::spawn(async move {
            if loading {
                task_view
                    .activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
                    .await
                    .map(|_| ())
            } else {
                task_view.refresh_async(CancellationToken::new()).await
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), gated.started.notified())
            .await
            .unwrap();
        binding.rebind(layer(&["b"])).unwrap();
        gated.release.notify_one();
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap();
        if loading {
            assert!(matches!(result, Err(Error::Integrity)));
        } else {
            result.unwrap();
            assert_eq!(view.catalog()[0].digest, digest("new"));
        }
        view.refresh_async(CancellationToken::new()).await.unwrap();
        assert_eq!(
            view.activate_for_async("research", SkillOrigin::Model, CancellationToken::new())
                .await
                .unwrap()
                .instructions,
            "new"
        );
    }
}
