//! An independent sequential model of correlation, cancellation and admission.
use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
enum Command {
    Dispatch {
        parent: Option<u8>,
        replay: bool,
        valid: bool,
        checked: bool,
    },
    Cancel(u8),
    Guard(bool),
    Register(bool),
    Dispose,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        7 => (prop::option::of(any::<u8>()), any::<bool>(), any::<bool>(), any::<bool>())
            .prop_map(|(parent, replay, valid, checked)| Command::Dispatch { parent, replay, valid, checked }),
        2 => any::<u8>().prop_map(Command::Cancel),
        2 => any::<bool>().prop_map(Command::Guard),
        2 => any::<bool>().prop_map(Command::Register),
        2 => Just(Command::Dispose),
    ]
}
struct ModelExecution {
    id: String,
    root: String,
    parent: Option<usize>,
    cancelled: bool,
    revision: bool,
}
#[derive(Debug)]
enum Expected {
    Success,
    Cancelled,
    Missing,
    Arguments,
    Denied,
}
fn definition(revision: bool) -> ToolSpec {
    let mut data = ToolSpec::try_read(
        "probe",
        json!({"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}}),
    )
    .unwrap()
    .into_data();
    data.description = if revision { "replacement" } else { "original" }.into();
    data.output_schema = Some(json!({"type":"integer"}));
    ToolSpec::try_new(data).unwrap()
}
#[derive(Default)]
struct Capture {
    bodies: Mutex<Vec<ToolRunContext>>,
    finals: Mutex<Vec<ToolExecution>>,
}
#[async_trait]
impl ToolValueExecutor for Capture {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        self.bodies.lock().unwrap().push(context.clone());
        Ok(json!(7))
    }
}
impl ToolOutput for Capture {
    fn render(&self, _: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(vec![json!({"type":"text","text":"7"})], None, None)
    }
    fn finalize_execution(
        &self,
        execution: &ToolExecution,
        _: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        self.finals.lock().unwrap().push(execution.clone());
        Ok(None)
    }
}
struct Gate(Arc<AtomicBool>);
impl ToolGuard for Gate {
    fn denial(&self, _: &ToolCall) -> Option<ToolDenial> {
        self.0
            .load(Ordering::SeqCst)
            .then(|| ToolDenial::try_new("blocked").unwrap())
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn nested_admission_and_cancellation_match_the_command_model(history in prop::collection::vec(command(), 1..61)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(run_history(history));
    }
}
async fn run_history(history: Vec<Command>) {
    let runtime = ScopedRuntime::try_new(128, 128).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 128)
        .unwrap();
    let registry = runtime.try_tool_registry(128).unwrap();
    let capture = Arc::new(Capture::default());
    let denied = Arc::new(AtomicBool::new(false));
    owner
        .guard_tools(&registry, Arc::new(Gate(denied.clone())))
        .unwrap();
    let register = |revision| {
        owner.register_value_tool(
            &registry,
            NativeTool::try_new(definition(revision), capture.clone(), capture.clone()).unwrap(),
        )
    };
    let mut receipt = register(false).unwrap();
    let view = registry.view(&owner).unwrap();
    view.execute(
        &ToolCall::try_call("seed", "probe", json!({"n":1})).unwrap(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let mut model = vec![ModelExecution {
        id: "seed".into(),
        root: "seed".into(),
        parent: None,
        cancelled: false,
        revision: false,
    }];
    let mut present = true;
    let mut revision = false;
    let mut blocked = false;
    let mut prior_tokens = vec![capture.finals.lock().unwrap()[0].token().clone()];
    for (step, cmd) in history.iter().enumerate() {
        capture.finals.lock().unwrap().clear();
        match cmd {
            Command::Guard(value) => {
                blocked = *value;
                denied.store(*value, Ordering::SeqCst);
            }
            Command::Cancel(raw) => {
                let index = usize::from(*raw) % model.len();
                capture.bodies.lock().unwrap()[index]
                    .cancellation()
                    .cancel();
                model[index].cancelled = true;
                for i in index + 1..model.len() {
                    if model[i].parent.is_some_and(|p| model[p].cancelled) {
                        model[i].cancelled = true;
                    }
                }
            }
            Command::Register(next) => {
                let result = register(*next);
                if present {
                    assert!(
                        matches!(result, Err(Error::Invalid(ref reason)) if reason == "duplicate scoped tool name"),
                        "step {step}: {cmd:?}"
                    );
                } else {
                    receipt = result.unwrap();
                    present = true;
                    revision = *next;
                }
            }
            Command::Dispose => {
                assert_eq!(receipt.dispose().unwrap(), present, "step {step}: {cmd:?}");
                present = false;
            }
            Command::Dispatch {
                parent,
                replay,
                valid,
                checked,
            } => {
                let parent = parent.map(|raw| usize::from(raw) % model.len());
                let cancelled = parent.is_some_and(|p| model[p].cancelled);
                let id = if *replay { "reused" } else { "another" };
                let expected = if *checked && cancelled {
                    Expected::Cancelled
                } else if !present {
                    Expected::Missing
                } else if !valid {
                    Expected::Arguments
                } else if *checked && revision {
                    Expected::Missing
                } else if cancelled {
                    Expected::Cancelled
                } else if blocked {
                    Expected::Denied
                } else {
                    Expected::Success
                };
                let call = ToolCall::try_call(
                    id,
                    "probe",
                    if *valid { json!({"n":1}) } else { json!({}) },
                )
                .unwrap();
                let context = parent.map(|p| capture.bodies.lock().unwrap()[p].clone());
                let result = match (context.as_ref(), checked) {
                    (Some(parent), true) => {
                        view.execute_nested_checked(parent, &definition(false), &call)
                            .await
                    }
                    (Some(parent), false) => view.execute_nested(parent, &call).await,
                    (None, true) => {
                        view.execute_checked(&definition(false), &call, CancellationToken::new())
                            .await
                    }
                    (None, false) => view.execute(&call, CancellationToken::new()).await,
                };
                let matches = match (&expected, &result) {
                    (Expected::Success, Ok(result)) => {
                        !result.is_error && result.value == Some(json!(7))
                    }
                    (_, Err(error)) => match (&expected, error.tool_cause()) {
                        (Expected::Cancelled, Error::Cancelled)
                        | (Expected::Missing, Error::ToolDefinitionChanged) => true,
                        (Expected::Arguments, Error::Invalid(reason)) => {
                            reason == "arguments for probe"
                        }
                        (Expected::Denied, Error::ToolDenied(denial)) => {
                            denial.reason() == "blocked"
                        }
                        _ => false,
                    },
                    _ => false,
                };
                assert!(
                    matches,
                    "step {step}: {cmd:?}, expected {expected:?}, actual {result:?}"
                );
                if matches!(expected, Expected::Success) {
                    model.push(ModelExecution {
                        id: id.into(),
                        root: parent.map_or(id, |p| model[p].root.as_str()).into(),
                        parent,
                        cancelled: false,
                        revision,
                    });
                }
                let finals = capture.finals.lock().unwrap();
                assert_eq!(finals.len(), usize::from(present), "step {step}: {cmd:?}");
                for execution in finals.iter() {
                    assert!(
                        !prior_tokens.contains(execution.token()),
                        "step {step}: {cmd:?}"
                    );
                    prior_tokens.push(execution.token().clone());
                    assert_eq!(execution.call(), &call);
                    assert_eq!(
                        execution.root_call_id(),
                        parent.map_or(id, |p| model[p].root.as_str())
                    );
                    assert_eq!(
                        execution.parent(),
                        parent
                            .map(|p| capture.bodies.lock().unwrap()[p]
                                .execution()
                                .token()
                                .clone())
                            .as_ref()
                    );
                    assert_eq!(execution.definition(), Some(&definition(revision)));
                }
            }
        }
        {
            let bodies = capture.bodies.lock().unwrap();
            assert_eq!(bodies.len(), model.len(), "step {step}: {cmd:?}");
            for (index, (actual, expected)) in bodies.iter().zip(&model).enumerate() {
                let execution = actual.execution();
                assert_eq!(
                    execution.call().id,
                    expected.id,
                    "step {step}: {cmd:?}, execution {index}"
                );
                assert_eq!(execution.root_call_id(), expected.root);
                assert_eq!(
                    execution.parent(),
                    expected.parent.map(|p| bodies[p].execution().token())
                );
                assert_eq!(
                    actual.cancellation().is_cancelled(),
                    expected.cancelled,
                    "step {step}: {cmd:?}, execution {index}"
                );
                assert_eq!(execution.definition(), Some(&definition(expected.revision)));
                assert_eq!(execution.scope(), Some(&ScopePath::default()));
                assert!(
                    bodies[..index]
                        .iter()
                        .all(|b| b.execution().token() != execution.token())
                );
            }
        }
        assert_eq!(
            view.catalog().await.unwrap(),
            if present {
                vec![definition(revision)]
            } else {
                vec![]
            },
            "step {step}: {cmd:?}"
        );
    }
}
