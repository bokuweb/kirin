//! Shared model-origin histories also execute through the actual pinned
//! DeepSeek skill tool/ToolRuntime. Kirin additionally binds definitions to the
//! selected metadata/digest; rejection reasons are intentionally not equated.
use async_trait::async_trait;
use kirin_core::*;
use kirin_skills::*;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

type Trace = Arc<Mutex<Vec<(String, String)>>>;

struct State {
    model: bool,
    user: bool,
    loaded: Option<(bool, bool)>,
    by_cwd: bool,
}
struct Provider {
    id: String,
    state: Mutex<State>,
    trace: Trace,
}
impl Provider {
    fn definition(&self, context: &SkillLookup, loaded: bool) -> ActiveSkill {
        let state = self.state.lock().unwrap();
        let (model, user) = if loaded {
            state.loaded.unwrap_or((state.model, state.user))
        } else {
            (state.model, state.user)
        };
        let body = if state.by_cwd {
            format!("{}:{}", self.id, context.cwd().display())
        } else {
            self.id.clone()
        };
        ActiveSkill::try_new(ActiveSkillData {
            info: SkillInfo::try_new(SkillInfoData {
                name: "research".into(),
                display_name: None,
                description: body.clone(),
                digest: digest(&body),
                model_invocable: model,
                user_invocable: user,
            })
            .unwrap(),
            instructions: body,
            resource_directory: None,
            allowed_tools: vec![],
            references: vec![],
        })
        .unwrap()
    }
}
#[async_trait]
impl AsyncSkillProvider for Provider {
    async fn list(&self, context: &SkillLookup, _: CancellationToken) -> Result<SkillObservation> {
        SkillObservation::try_new(
            vec![SkillCandidate::try_new(
                self.definition(context, false).info.clone(),
                self.id.clone(),
                0.0,
                Value::String(context.cwd().to_str().unwrap().into()),
            )?],
            true,
        )
    }
    async fn get(
        &self,
        candidate: &SkillCandidate,
        context: &SkillLookup,
        _: CancellationToken,
    ) -> Result<ActiveSkill> {
        assert_eq!(candidate.provider(), self.id);
        assert_eq!(
            candidate.locator(),
            &Value::from(context.cwd().to_str().unwrap())
        );
        self.trace
            .lock()
            .unwrap()
            .push((self.id.clone(), context.cwd().to_str().unwrap().into()));
        Ok(self.definition(context, true))
    }
    async fn reference(
        &self,
        _: &SkillCandidate,
        _: &str,
        _: &SkillLookup,
        _: CancellationToken,
    ) -> Result<String> {
        panic!("activation must not read skill references")
    }
}
fn layer(scope: usize) -> SkillLayer {
    let path = match scope {
        0 => vec![],
        1 => vec!["parent".into()],
        2 => vec!["sibling".into()],
        3 => vec!["child".into()],
        _ => panic!("invalid fixture scope"),
    };
    SkillLayer::try_new(path).unwrap()
}

#[tokio::test]
async fn shared_actual_skill_tool_policy_and_body_access_histories() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/deepseek_skill_invocation.json")).unwrap();
    assert_eq!(cases.len(), 4);
    let mut loads = 0;
    for case in cases {
        let registry = SkillLayers::try_new(2).unwrap();
        let trace: Trace = Arc::default();
        let mut registrations =
            BTreeMap::<String, (usize, Arc<Provider>, SkillRegistration)>::new();
        let mut bindings = BTreeMap::<usize, SkillParentBinding>::new();
        for (step, command) in case["commands"].as_array().unwrap().iter().enumerate() {
            let label = format!("{}, step {step}: {command}", case["name"]);
            let scope = command["scope"].as_u64().map(|n| n as usize);
            let id = command["id"].as_str();
            match command["op"].as_str().unwrap() {
                "register" => {
                    let provider = Arc::new(Provider {
                        id: id.unwrap().into(),
                        state: Mutex::new(State {
                            model: command["model"].as_bool().unwrap(),
                            user: command["user"].as_bool().unwrap(),
                            loaded: None,
                            by_cwd: command["by_cwd"].as_bool().unwrap_or(false),
                        }),
                        trace: trace.clone(),
                    });
                    let handle = registry
                        .register_async_provider(
                            layer(scope.unwrap()),
                            &provider.id,
                            provider.clone(),
                        )
                        .unwrap();
                    registrations.insert(provider.id.clone(), (scope.unwrap(), provider, handle));
                }
                "body_policy" | "update" => {
                    let (_, provider, handle) = &registrations[id.unwrap()];
                    let mut state = provider.state.lock().unwrap();
                    let (model, user) = (
                        command["model"].as_bool().unwrap(),
                        command["user"].as_bool().unwrap(),
                    );
                    if command["op"] == "body_policy" {
                        state.loaded = Some((model, user));
                    } else {
                        state.model = model;
                        state.user = user;
                        state.loaded = None;
                        handle.invalidate().unwrap();
                    }
                }
                "dispose" => {
                    registrations[id.unwrap()].2.dispose().unwrap();
                }
                "dispose_scope" => {
                    for (owner, _, handle) in registrations.values() {
                        if Some(*owner) == scope {
                            handle.dispose().unwrap();
                        }
                    }
                }
                "bind" => {
                    let child = scope.unwrap();
                    bindings.insert(
                        child,
                        registry
                            .bind_parent(
                                layer(child),
                                layer(command["parent"].as_u64().unwrap() as usize),
                            )
                            .unwrap(),
                    );
                }
                "rebind" => {
                    bindings[&scope.unwrap()]
                        .rebind(layer(command["parent"].as_u64().unwrap() as usize))
                        .unwrap();
                }
                "load" => {
                    loads += 1;
                    let lookup =
                        SkillLookup::try_new(PathBuf::from(command["cwd"].as_str().unwrap()))
                            .unwrap();
                    let view = registry.view_in(layer(scope.unwrap()), lookup);
                    view.refresh_async(CancellationToken::new()).await.unwrap();
                    let result = view
                        .activate_for_async(
                            command["name"].as_str().unwrap(),
                            SkillOrigin::Model,
                            CancellationToken::new(),
                        )
                        .await;
                    if let Some(body) = command["body"].as_str() {
                        assert_eq!(result.unwrap().instructions, body, "{label}");
                    } else {
                        assert!(result.is_err(), "rejected body escaped: {label}");
                    }
                    // Scope identity is a registry input, not an adapter input
                    // in Rust. The returned body proves winner visibility; the
                    // trace independently checks exact provider I/O and cwd.
                    let expected: Vec<_> = command["loads"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|load| {
                            (
                                load[0].as_str().unwrap().to_owned(),
                                load[2].as_str().unwrap().to_owned(),
                            )
                        })
                        .collect();
                    assert_eq!(
                        *trace.lock().unwrap(),
                        expected,
                        "provider body-access trace: {label}"
                    );
                }
                unknown => panic!("unknown operation {unknown}"),
            }
        }
    }
    assert_eq!(loads, 31);
}
