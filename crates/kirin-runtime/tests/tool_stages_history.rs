//! Sequential model of owned admissions suspended across registry changes.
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
    Prepare {
        checked: bool,
        valid: bool,
        cancelled: bool,
        replay: bool,
    },
    Dispatch(u8),
    Finish(u8),
    Cancel(u8),
    Guard(bool),
    Register(bool),
    Dispose,
}
fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        6 => (any::<bool>(), prop_oneof![5 => Just(true), 1 => Just(false)], prop_oneof![5 => Just(false), 1 => Just(true)], any::<bool>()).prop_map(|(checked,valid,cancelled,replay)| Command::Prepare{checked,valid,cancelled,replay}),
        5 => any::<u8>().prop_map(Command::Dispatch),
        5 => any::<u8>().prop_map(Command::Finish),
        2 => any::<u8>().prop_map(Command::Cancel),
        2 => any::<bool>().prop_map(Command::Guard),
        3 => any::<bool>().prop_map(Command::Register),
        1 => Just(Command::Dispose),
    ]
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Prepared,
    Dispatched,
    Finished,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Ready,
    Success,
    Missing,
    Arguments,
    Cancelled,
    BeforeDispatch,
    Denied,
}
#[derive(Debug)]
struct ModelCall {
    phase: Phase,
    outcome: Outcome,
    cancelled: bool,
    revision: Option<bool>,
}
enum Live {
    Prepared(PreparedTool),
    Dispatched(DispatchedTool),
}
struct Slot {
    live: Option<Live>,
    cancel: CancellationToken,
    execution: ToolExecution,
}
type Events = Arc<Mutex<Vec<(&'static str, ToolExecution)>>>;
struct Recorder(Events);
impl Recorder {
    fn record(&self, label: &'static str, execution: &ToolExecution) {
        self.0.lock().unwrap().push((label, execution.clone()));
    }
}
#[async_trait]
impl ToolValueExecutor for Recorder {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        self.record("body", context.execution());
        Ok(json!(7))
    }
}
#[async_trait]
impl ToolPrePolicy for Recorder {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        self.record("pre", next.execution());
        next.run().await
    }
}
#[async_trait]
impl ToolPostPolicy for Recorder {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        self.record("post", next.execution());
        next.run().await
    }
}
impl ToolOutput for Recorder {
    fn render(&self, _: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(vec![json!({"type":"text","text":"7"})], None, None)
    }
    fn project_execution(
        &self,
        execution: &ToolExecution,
        _: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        self.record("project", execution);
        Ok(None)
    }
    fn finalize_execution(
        &self,
        execution: &ToolExecution,
        _: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        self.record("final", execution);
        Ok(None)
    }
}
fn spec(revision: bool) -> ToolSpec {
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
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn suspended_stages_match_the_command_model(history in prop::collection::vec(command(), 1..61)) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(run(history));
    }
}
async fn run(history: Vec<Command>) {
    let runtime = ScopedRuntime::try_new(128, 128).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 128)
        .unwrap();
    let registry = runtime.try_tool_registry(128).unwrap();
    let events = Events::default();
    let recorder = Arc::new(Recorder(events.clone()));
    let gate = Arc::new(AtomicBool::new(false));
    let observed_gate = gate.clone();
    owner
        .guard_tools(
            &registry,
            Arc::new(move |_: &ToolCall| {
                observed_gate
                    .load(Ordering::SeqCst)
                    .then(|| ToolDenial::try_new("blocked").unwrap())
            }),
        )
        .unwrap();
    owner.before_tools(&registry, recorder.clone()).unwrap();
    owner.after_tools(&registry, recorder.clone()).unwrap();
    let register = |revision| {
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(spec(revision), recorder.clone(), recorder.clone()).unwrap(),
            )
            .unwrap()
    };
    let mut receipt = register(false);
    let view = registry.view(&owner).unwrap();
    let mut present = Some(false);
    let mut blocked = false;
    let mut model: Vec<ModelCall> = vec![];
    let mut slots: Vec<Slot> = vec![];
    let mut expected_events: Vec<(usize, &'static str)> = vec![];
    // Append drains as ordinary commands so even a short shrunk history observes
    // every prepared rejection and every body result through finalization.
    let mut commands = history;
    let drain_count = commands
        .iter()
        .filter(|c| matches!(c, Command::Prepare { .. }))
        .count();
    for i in 0..drain_count {
        commands.extend([Command::Dispatch(i as u8), Command::Finish(i as u8)]);
    }
    for (step, cmd) in commands.iter().enumerate() {
        match cmd {
            Command::Prepare {
                checked,
                valid,
                cancelled,
                replay,
            } => {
                let outcome = if *checked && *cancelled {
                    Outcome::Cancelled
                } else if present.is_none() {
                    Outcome::Missing
                } else if !valid {
                    Outcome::Arguments
                } else if *checked && present == Some(true) {
                    Outcome::Missing
                } else if *cancelled {
                    Outcome::Cancelled
                } else if blocked {
                    Outcome::Denied
                } else {
                    Outcome::Ready
                };
                let index = model.len();
                if matches!(outcome, Outcome::Ready | Outcome::Denied) {
                    expected_events.push((index, "pre"));
                }
                model.push(ModelCall {
                    phase: Phase::Prepared,
                    outcome,
                    cancelled: *cancelled,
                    revision: present,
                });
                let cancel = CancellationToken::new();
                if *cancelled {
                    cancel.cancel();
                }
                let id = if *replay {
                    "reused".into()
                } else {
                    format!("call{step}")
                };
                let call = ToolCall::try_call(
                    &id,
                    "probe",
                    if *valid { json!({"n":1}) } else { json!({}) },
                )
                .unwrap();
                let prepared = if *checked {
                    view.try_prepare_checked(&spec(false), &call, cancel.clone())
                        .await
                } else {
                    view.try_prepare(&call, cancel.clone()).await
                }
                .unwrap();
                assert_eq!(
                    prepared.requires_dispatch(),
                    outcome == Outcome::Ready,
                    "step {step}: {cmd:?}"
                );
                let execution = prepared.execution().clone();
                assert!(
                    slots
                        .iter()
                        .all(|s| s.execution.token() != execution.token()),
                    "step {step}: repeated token"
                );
                assert_eq!(execution.call(), &call);
                assert_eq!(execution.root_call_id(), call.id);
                assert_eq!(execution.parent(), None);
                slots.push(Slot {
                    live: Some(Live::Prepared(prepared)),
                    cancel,
                    execution,
                });
            }
            Command::Dispatch(raw) if !model.is_empty() => {
                let i = usize::from(*raw) % model.len();
                if model[i].phase == Phase::Prepared {
                    model[i].phase = Phase::Dispatched;
                    if model[i].outcome == Outcome::Ready {
                        model[i].outcome = if model[i].cancelled {
                            Outcome::BeforeDispatch
                        } else {
                            expected_events.push((i, "body"));
                            Outcome::Success
                        };
                    }
                    let Some(Live::Prepared(prepared)) = slots[i].live.take() else {
                        panic!("step {step}: expected prepared")
                    };
                    slots[i].live = Some(Live::Dispatched(prepared.dispatch().await));
                }
            }
            Command::Finish(raw) if !model.is_empty() => {
                let i = usize::from(*raw) % model.len();
                if model[i].phase == Phase::Dispatched {
                    model[i].phase = Phase::Finished;
                    if matches!(
                        model[i].outcome,
                        Outcome::Denied | Outcome::BeforeDispatch | Outcome::Success
                    ) {
                        expected_events.extend([(i, "project"), (i, "post")]);
                    }
                    if model[i].revision.is_some() {
                        expected_events.push((i, "final"));
                    }
                    let Some(Live::Dispatched(dispatched)) = slots[i].live.take() else {
                        panic!("step {step}: expected dispatched")
                    };
                    let result = dispatched.finish().await;
                    let expected = if model[i].outcome == Outcome::Success && model[i].cancelled {
                        Outcome::Cancelled
                    } else {
                        model[i].outcome
                    };
                    let matches = match (&result, expected) {
                        (Ok(result), Outcome::Success) => {
                            !result.is_error && result.value == Some(json!(7))
                        }
                        (Err(error), expected) => match (error.tool_cause(), expected) {
                            (Error::Cancelled, Outcome::Cancelled)
                            | (Error::ToolDefinitionChanged, Outcome::Missing)
                            | (Error::ToolCancelledBeforeDispatch, Outcome::BeforeDispatch) => true,
                            (Error::ToolDenied(reason), Outcome::Denied) => {
                                reason.reason() == "blocked"
                            }
                            (Error::Invalid(reason), Outcome::Arguments) => {
                                reason == "arguments for probe"
                            }
                            _ => false,
                        },
                        _ => false,
                    };
                    assert!(
                        matches,
                        "step {step}: {cmd:?}: expected {expected:?}, got {result:?}, model {model:?}"
                    );
                }
            }
            Command::Cancel(raw) if !model.is_empty() => {
                let i = usize::from(*raw) % model.len();
                model[i].cancelled = true;
                slots[i].cancel.cancel();
            }
            Command::Guard(value) => {
                blocked = *value;
                gate.store(*value, Ordering::SeqCst);
            }
            Command::Register(value) => {
                receipt.dispose().unwrap();
                receipt = register(*value);
                present = Some(*value);
            }
            Command::Dispose => {
                assert_eq!(receipt.dispose().unwrap(), present.is_some());
                present = None;
            }
            _ => (),
        }
        {
            let observed = events.lock().unwrap();
            assert_eq!(
                observed.len(),
                expected_events.len(),
                "step {step}: {cmd:?}, model {model:?}"
            );
            for ((stage, execution), (i, expected_stage)) in observed.iter().zip(&expected_events) {
                assert_eq!(stage, expected_stage, "step {step}: {cmd:?}");
                assert_eq!(
                    execution.token(),
                    slots[*i].execution.token(),
                    "step {step}: {cmd:?}"
                );
                assert_eq!(
                    execution.definition().map(|d| d.description.as_str()),
                    model[*i]
                        .revision
                        .map(|r| if r { "replacement" } else { "original" })
                );
            }
        }
        for (slot, expected) in slots.iter().zip(&model) {
            assert_eq!(slot.cancel.is_cancelled(), expected.cancelled);
            assert!(matches!(
                (&slot.live, expected.phase),
                (Some(Live::Prepared(_)), Phase::Prepared)
                    | (Some(Live::Dispatched(_)), Phase::Dispatched)
                    | (None, Phase::Finished)
            ));
        }
        let catalog = view.catalog().await.unwrap();
        assert_eq!(
            catalog.len(),
            usize::from(present.is_some()),
            "step {step}: {cmd:?}"
        );
        assert_eq!(
            catalog.first().map(|d| d.description.as_str()),
            present.map(|r| if r { "replacement" } else { "original" })
        );
    }
}
