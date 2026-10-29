#![cfg(unix)]
use async_trait::async_trait;
use kirin_core::*;
use kirin_skill_shell::*;
use kirin_skills::SkillRegistry;
use kirin_store::FileStore;
use proptest::prelude::*;
use serde_json::json;
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
enum Op {
    Activate,
    Resume,
    Deactivate,
    Change,
    Cancel,
    ModelActivate,
    Conflict,
    Untrusted,
    InvalidResume,
}
fn operations() -> impl Strategy<Value = (bool, Op)> {
    (
        any::<bool>(),
        prop_oneof![
            Just(Op::Activate),
            Just(Op::Resume),
            Just(Op::Deactivate),
            Just(Op::Change),
            Just(Op::Cancel),
            Just(Op::ModelActivate),
            Just(Op::Conflict),
            Just(Op::InvalidResume),
            Just(Op::Untrusted)
        ],
    )
}
struct ModelScript {
    activate: bool,
    call_id: String,
    requests: Mutex<Vec<ModelRequest>>,
}
#[async_trait]
impl Model for ModelScript {
    async fn complete(&self, request: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        let mut requests = self.requests.lock().unwrap();
        requests.push(request);
        if self.activate && requests.len() == 1 {
            ModelResponse::try_new(ModelResponseData {
                calls: vec![
                    ToolCall::try_call(&self.call_id, "activate_skill", json!({"name":"research"}))
                        .unwrap(),
                ],
                ..Default::default()
            })
        } else {
            ModelResponse::try_new(ModelResponseData {
                text: "done".into(),
                ..Default::default()
            })
        }
    }
}
struct Tools;
#[async_trait]
impl Toolbox for Tools {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("unexpected tool")
    }
}

async fn history(ops: Vec<(bool, Op)>) {
    let dir = tempfile::tempdir().unwrap();
    let skills_root = dir.path().join("skills");
    let other_root = dir.path().join("other");
    fs::create_dir_all(&skills_root).unwrap();
    fs::create_dir_all(&other_root).unwrap();
    let state = dir.path().join("state");
    let events = dir.path().join("events");
    let write = |generation| {
        fs::write(skills_root.join("research.md"), format!("---\nname: research\ndescription: Research\n---\n!`printf x >> '../events'; printf 'PREPARED_{generation}_${{HERMES_SESSION_ID}}'`" )).unwrap()
    };
    let mut generation = 0;
    write(generation);
    // Independent abstract state: session -> active source generation. No SUT
    // resolution or checkpoint mutation methods determine transitions.
    let mut active: BTreeMap<bool, Option<u32>> = BTreeMap::new();
    let mut executions = 0;
    for (step, (session, op)) in ops.into_iter().enumerate() {
        let scope = Scope::try_new(ScopeData {
            principal: "u".into(),
            tenant: "t".into(),
            session: format!("session-{session}"),
        })
        .unwrap();
        let key = scope.key().unwrap();
        let store = FileStore::try_new(state.clone()).unwrap();
        let before = serde_json::to_value(store.load(&key).await.unwrap()).unwrap();
        let old = active.get(&session).copied().flatten();
        if matches!(op, Op::Change) {
            generation += 1;
            write(generation);
        } else {
            let source =
                Arc::new(SkillRegistry::discover(std::slice::from_ref(&skills_root)).unwrap());
            let original = source.activate("research").unwrap();
            let trusted = !matches!(op, Op::Untrusted);
            let adapter = InlineShellSource::try_new(
                source,
                InlineShellOptions::try_new(InlineShellOptionsData {
                    trusted_roots: vec![if trusted {
                        skills_root.clone()
                    } else {
                        other_root.clone()
                    }],
                    ..Default::default()
                })
                .unwrap(),
            )
            .unwrap();
            let model = ModelScript {
                activate: matches!(op, Op::ModelActivate),
                call_id: format!("activate-{step}"),
                requests: Mutex::new(vec![]),
            };
            let engine = Engine::try_new(EngineOptions {
                model: &model,
                tools: &Tools,
                store: &store,
                skills: Some(&adapter),
                events: &NoEvents,
                budget: Budget::try_new(BudgetData {
                    history_messages: 128,
                    ..Default::default()
                })
                .unwrap(),
                system: "Help".into(),
            })
            .unwrap();
            let mut data =
                RunInput::try_prompt(scope, "literal !`touch user-input-must-stay-literal`")
                    .unwrap()
                    .into_data();
            if matches!(op, Op::Activate | Op::Conflict) {
                data.skills.push("research".into());
            }
            if matches!(op, Op::Deactivate | Op::Conflict) {
                data.deactivate_skills.push("research".into());
            }
            if matches!(op, Op::InvalidResume) {
                data.local_result = Some(
                    LocalResult::try_new(LocalResultData {
                        call_id: "missing".into(),
                        token: digest("token"),
                        result: ToolResult::text("result"),
                    })
                    .unwrap(),
                );
            }
            let cancel = CancellationToken::new();
            if matches!(op, Op::Cancel) {
                cancel.cancel();
            }
            let result = match RunInput::try_new(data) {
                Ok(input) => engine.run(input, cancel).await,
                Err(error) => Err(error),
            };
            let rejected = matches!(op, Op::Cancel | Op::Conflict | Op::InvalidResume)
                || (old.is_some_and(|v| v != generation)
                    && !matches!(op, Op::Activate | Op::Deactivate));
            assert_eq!(
                result.is_err(),
                rejected,
                "{op:?}, active={old:?}, generation={generation}"
            );
            if rejected {
                assert_eq!(
                    serde_json::to_value(store.load(&key).await.unwrap()).unwrap(),
                    before
                );
                assert!(model.requests.lock().unwrap().is_empty());
            } else {
                assert_eq!(result.unwrap().termination, Termination::FinalResponse);
                let initial = if matches!(op, Op::Deactivate) {
                    None
                } else if matches!(op, Op::Activate) {
                    Some(generation)
                } else {
                    old
                };
                if trusted {
                    executions += usize::from(initial.is_some())
                        + usize::from(matches!(op, Op::ModelActivate));
                }
                let next = if matches!(op, Op::ModelActivate) {
                    Some(generation)
                } else {
                    initial
                };
                active.insert(session, next);
                let cp = FileStore::try_new(state.clone())
                    .unwrap()
                    .load(&key)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(cp.active_skills.len(), usize::from(next.is_some()));
                assert!(
                    matches!((cp.messages.iter().rev().find(|m| matches!(m.as_ref(), MessageData::User { .. })).unwrap()).as_ref(), MessageData::User { text } if text == "literal !`touch user-input-must-stay-literal`")
                );
                let requests = model.requests.lock().unwrap();
                assert_eq!(
                    requests.len(),
                    if matches!(op, Op::ModelActivate) {
                        2
                    } else {
                        1
                    }
                );
                let system = &requests.last().unwrap().system;
                if next.is_some() {
                    assert_eq!(cp.active_skills["research"], original.info.digest);
                    if trusted {
                        assert!(
                            system.contains(&format!("PREPARED_{generation}_session-{session}"))
                        );
                        assert!(!system.contains("!`printf"));
                    } else {
                        assert!(system.contains("!`printf"));
                    }
                } else {
                    assert!(!system.contains("PREPARED_"));
                }
            }
        }
        // Verify effects and persistent state after *every* total operation,
        // including rejected operations and source edits, using a reopened store.
        assert_eq!(
            fs::read(&events).unwrap_or_default(),
            vec![b'x'; executions]
        );
        assert!(!skills_root.join("user-input-must-stay-literal").exists());
        let persisted = FileStore::try_new(state.clone())
            .unwrap()
            .load(&key)
            .await
            .unwrap();
        if matches!(op, Op::Change) {
            assert_eq!(serde_json::to_value(persisted).unwrap(), before);
        }
    }
}
proptest! {
    #![proptest_config(ProptestConfig { cases: 32, failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"))), ..Default::default() })]
    #[test]
    fn shell_activation_histories(ops in prop::collection::vec(operations(), 1..18)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(history(ops));
    }
}

#[tokio::test]
async fn all_initial_selections_are_validated_before_any_shell_runs() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("aaa.md"),
        "---\nname: aaa\ndescription: First\n---\n!`touch sentinel`",
    )
    .unwrap();
    fs::write(
        dir.path().join("zzz.md"),
        "---\nname: zzz\ndescription: Last\nallowed-tools: unavailable\n---\nbody",
    )
    .unwrap();
    let source = Arc::new(SkillRegistry::discover(&[dir.path().into()]).unwrap());
    let adapter = InlineShellSource::try_new(
        source,
        InlineShellOptions::try_new(InlineShellOptionsData {
            trusted_roots: vec![dir.path().into()],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    let store = FileStore::try_new(dir.path().join("state")).unwrap();
    let model = ModelScript {
        activate: false,
        call_id: "unused".into(),
        requests: Mutex::new(vec![]),
    };
    let engine = Engine::try_new(EngineOptions {
        model: &model,
        tools: &Tools,
        store: &store,
        skills: Some(&adapter),
        events: &NoEvents,
        budget: Budget::default(),
        system: "Help".into(),
    })
    .unwrap();
    let scope = Scope::try_new(ScopeData {
        principal: "u".into(),
        tenant: "t".into(),
        session: "s".into(),
    })
    .unwrap();
    let key = scope.key().unwrap();
    let mut data = RunInput::try_prompt(scope, "run").unwrap().into_data();
    data.skills = vec!["aaa".into(), "zzz".into()];
    assert!(
        engine
            .run(RunInput::try_new(data).unwrap(), CancellationToken::new())
            .await
            .is_err()
    );
    assert!(!dir.path().join("sentinel").exists());
    assert!(store.load(&key).await.unwrap().is_none());
    assert!(model.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn invalid_resume_does_not_run_persisted_skill_helpers() {
    history(vec![
        (false, Op::Activate),
        (false, Op::InvalidResume),
        (false, Op::Resume),
    ])
    .await;
}
