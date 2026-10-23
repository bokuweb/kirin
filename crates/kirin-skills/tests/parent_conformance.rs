//! Shared histories also execute against the actual pinned Cordis/SkillRegistry
//! via scripts/check_skill_parents_reference.mjs. Scope disposal is adapted here
//! to disposing registrations owned by that scope; Kirin has no Cordis fibers.
use kirin_core::*;
use kirin_skills::*;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

fn layer(node: usize) -> SkillLayer {
    let segments = match node {
        0 => vec![],
        1 => vec!["a"],
        2 => vec!["b"],
        3 => vec!["child"],
        _ => vec!["leaf"],
    };
    SkillLayer::try_new(segments.into_iter().map(str::to_owned).collect()).unwrap()
}
fn definition(body: &str) -> ActiveSkill {
    ActiveSkill::try_new(ActiveSkillData {
        resource_directory: None,
        info: SkillInfo::try_new(SkillInfoData {
            display_name: None,
            name: "research".into(),
            description: body.into(),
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
struct Provider {
    name: String,
    rank: f64,
    state: Mutex<(ActiveSkill, bool, bool)>,
}
impl SkillProvider for Provider {
    fn list(&self) -> Result<SkillObservation> {
        let state = self.state.lock().unwrap();
        if state.2 {
            return Err(Error::Transient);
        }
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                state.0.info.clone(),
                self.name.clone(),
                self.rank,
                Value::Null,
            )?],
            state.1,
        )
    }
    fn get(&self, _: &SkillCandidate) -> Result<ActiveSkill> {
        Ok(self.state.lock().unwrap().0.clone())
    }
    fn reference(&self, _: &SkillCandidate, _: &str) -> Result<String> {
        Err(Error::Integrity)
    }
}

#[test]
fn shared_upstream_skill_parent_and_provider_histories() {
    #[derive(Default)]
    struct Reports(Mutex<Vec<SkillProviderDiagnostic>>);
    impl SkillDiagnosticSink for Reports {
        fn report(&self, diagnostic: &SkillProviderDiagnostic) {
            self.0.lock().unwrap().push(diagnostic.clone());
        }
    }
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_skill_parents.json")).unwrap();
    assert_eq!(cases.len(), 7);
    for case in cases {
        let reports = Arc::new(Reports::default());
        let registry = SkillLayers::try_with_diagnostics(
            case["capacity"].as_u64().unwrap() as usize,
            reports.clone(),
        )
        .unwrap();
        let views: Vec<_> = (0..5).map(|node| registry.view(layer(node))).collect();
        let mut bindings = BTreeMap::<usize, SkillParentBinding>::new();
        let mut registrations =
            BTreeMap::<String, (usize, Arc<Provider>, SkillRegistration)>::new();
        for (step, command) in case["commands"].as_array().unwrap().iter().enumerate() {
            let context = format!("{}, step {step}: {command}", case["name"]);
            let node = command["scope"].as_u64().map(|n| n as usize);
            let id = command["id"].as_str();
            match command["op"].as_str().unwrap() {
                "register" => {
                    let provider = Arc::new(Provider {
                        name: command["provider"].as_str().unwrap().into(),
                        rank: command["rank"].as_f64().unwrap(),
                        state: Mutex::new((
                            definition(id.unwrap()),
                            command["complete"].as_bool().unwrap_or(true),
                            command["fail"].as_bool().unwrap_or(false),
                        )),
                    });
                    let node = node.unwrap();
                    let handle = registry
                        .register_provider(layer(node), &provider.name, provider.clone())
                        .unwrap();
                    registrations.insert(id.unwrap().into(), (node, provider, handle));
                }
                "dispose" => {
                    registrations[id.unwrap()].2.dispose().unwrap();
                }
                "dispose_scope" => {
                    for (owner, _, handle) in registrations.values() {
                        if Some(*owner) == node {
                            handle.dispose().unwrap();
                        }
                    }
                }
                "update" => {
                    let (_, provider, handle) = &registrations[id.unwrap()];
                    *provider.state.lock().unwrap() = (
                        definition(command["body"].as_str().unwrap()),
                        command["complete"].as_bool().unwrap_or(true),
                        command["fail"].as_bool().unwrap_or(false),
                    );
                    handle.invalidate().unwrap();
                }
                "bind" | "rebind" => {
                    let child = node.unwrap();
                    let parent = layer(command["parent"].as_u64().unwrap() as usize);
                    let result = if command["op"] == "bind" {
                        registry.bind_parent(layer(child), parent).map(|binding| {
                            bindings.insert(child, binding);
                        })
                    } else {
                        bindings[&child].rebind(parent).map(|_| ())
                    };
                    if command["error"].as_bool().unwrap_or(false) {
                        assert!(matches!(result, Err(Error::Invalid(_))), "{context}");
                    } else {
                        result.unwrap();
                    }
                }
                "drop_binding" => {
                    bindings.remove(&node.unwrap());
                }
                "check" => {
                    for (node, selected) in
                        command["selected"].as_array().unwrap().iter().enumerate()
                    {
                        let view = &views[node];
                        reports.0.lock().unwrap().clear();
                        let snapshot = view.observe().unwrap();
                        assert_eq!(
                            reports.0.lock().unwrap().as_slice(),
                            snapshot.diagnostics(),
                            "{context}, view {node}: host reports"
                        );
                        let complete = command["complete"][node].as_bool().unwrap_or(true);
                        assert_eq!(snapshot.is_complete(), complete, "{context}, view {node}");
                        if let Some(issues) = command["issues"][node].as_array() {
                            let expected: Vec<_> = issues
                                .iter()
                                .map(|issue| {
                                    (
                                        layer(issue[0].as_u64().unwrap() as usize),
                                        issue[1].as_str().unwrap(),
                                        if issue[2] == "failed" {
                                            SkillProviderDiagnosticKind::Failed(
                                                SkillProviderFailure::Transient,
                                            )
                                        } else {
                                            assert_eq!(issue[2], "incomplete");
                                            SkillProviderDiagnosticKind::Incomplete
                                        },
                                    )
                                })
                                .collect();
                            let actual: Vec<_> = snapshot
                                .diagnostics()
                                .iter()
                                .map(|issue| {
                                    (issue.layer().clone(), issue.provider(), issue.kind())
                                })
                                .collect();
                            assert_eq!(actual, expected, "{context}, view {node}");
                        }
                        let actual: Vec<_> = snapshot
                            .catalog()
                            .iter()
                            .map(|info| {
                                (
                                    info.description.clone(),
                                    snapshot.provider(&info.name).unwrap().to_owned(),
                                )
                            })
                            .collect();
                        let expected = if selected.is_null() {
                            vec![]
                        } else {
                            vec![(
                                selected[0].as_str().unwrap().to_owned(),
                                selected[1].as_str().unwrap().to_owned(),
                            )]
                        };
                        assert_eq!(actual, expected, "{context}, view {node}");
                        if complete {
                            view.refresh().unwrap();
                            if let Some((body, _)) = expected.first() {
                                assert_eq!(
                                    &view.activate("research").unwrap().instructions,
                                    body,
                                    "{context}, view {node}"
                                );
                            } else {
                                assert!(
                                    matches!(view.activate("research"), Err(Error::Invalid(_))),
                                    "{context}"
                                );
                            }
                        }
                    }
                }
                unknown => panic!("unknown fixture operation {unknown}"),
            }
        }
        for (_, _, registration) in registrations.values() {
            registration.dispose().unwrap();
        }
        for view in views {
            assert!(view.observe().unwrap().catalog().is_empty());
        }
    }
}
