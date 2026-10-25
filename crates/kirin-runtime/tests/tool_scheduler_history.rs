//! Sequential public queue/registry command model. Controlled interleavings are
//! tested separately in tool_scheduler.rs; no persistence or evaluator claim.
use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
struct Input {
    observe_settlement: bool,
    observe_hooks: bool,
    checked: bool,
    valid: bool,
    replay: bool,
}
#[derive(Clone, Debug)]
enum Command {
    Wave(Vec<Input>),
    Register(bool),
    Dispose,
    Guard(bool),
    Cancel,
    Restart,
}
fn command() -> impl Strategy<Value = Command> {
    let input = (
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop_oneof![5 => Just(true), 1 => Just(false)],
        any::<bool>(),
    )
        .prop_map(
            |(observe_settlement, observe_hooks, checked, valid, replay)| Input {
                observe_settlement,
                observe_hooks,
                checked: checked || observe_hooks,
                valid,
                replay,
            },
        );
    prop_oneof![
        8 => prop::collection::vec(input, 1..6).prop_map(Command::Wave),
        3 => any::<bool>().prop_map(Command::Register),
        1 => Just(Command::Dispose), 2 => any::<bool>().prop_map(Command::Guard),
        1 => Just(Command::Cancel), 3 => Just(Command::Restart),
    ]
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Success,
    Missing,
    Arguments,
    Denied,
    Cancelled,
}
#[derive(Debug)]
struct Model {
    revision: Option<bool>,
    blocked: bool,
    cancelled: bool,
}
impl Model {
    fn outcome(&self, input: &Input) -> Outcome {
        if self.cancelled {
            Outcome::Cancelled
        } else if self.revision.is_none() {
            Outcome::Missing
        } else if !input.valid {
            Outcome::Arguments
        } else if input.checked && self.revision == Some(true) {
            Outcome::Missing
        } else if self.blocked {
            Outcome::Denied
        } else {
            Outcome::Success
        }
    }
}
type Events = Arc<Mutex<Vec<(&'static str, ToolExecution)>>>;
struct Recorder {
    events: Events,
    active: AtomicUsize,
    peak: AtomicUsize,
}
impl Recorder {
    fn record(&self, stage: &'static str, execution: &ToolExecution) {
        self.events.lock().unwrap().push((stage, execution.clone()));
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
        run: &ToolRunContext,
    ) -> Result<Value> {
        self.record("body", run.execution());
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(active, Ordering::SeqCst);
        tokio::task::yield_now().await;
        self.active.fetch_sub(1, Ordering::SeqCst);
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
fn matches_outcome(result: &Result<ToolResult>, outcome: Outcome) -> bool {
    match (result, outcome) {
        (Ok(result), Outcome::Success) => !result.is_error && result.value == Some(json!(7)),
        (Err(error), outcome) => match (error.tool_cause(), outcome) {
            (Error::Cancelled, Outcome::Cancelled)
            | (Error::ToolDefinitionChanged, Outcome::Missing) => true,
            (Error::Invalid(reason), Outcome::Arguments) => reason == "arguments for probe",
            (Error::ToolDenied(reason), Outcome::Denied) => reason.reason() == "blocked",
            _ => false,
        },
        _ => false,
    }
}
type Observations = Arc<Mutex<Vec<(&'static str, ToolCall)>>>;
struct HistoryHook {
    call: ToolCall,
    expected: Outcome,
    observations: Observations,
}
#[async_trait]
impl ToolScheduleStart for HistoryHook {
    async fn before_prepare(&self) -> Result<()> {
        self.observations
            .lock()
            .unwrap()
            .push(("start", self.call.clone()));
        Ok(())
    }
}
impl ToolScheduleCommit for HistoryHook {
    fn after_settlement(
        &self,
        call: &ToolCall,
        result: &Result<ToolResult>,
    ) -> futures::future::BoxFuture<'static, Result<()>> {
        assert_eq!(call, &self.call);
        assert!(
            matches_outcome(result, self.expected),
            "unexpected observed settlement: {result:?}"
        );
        let (call, observations) = (call.clone(), self.observations.clone());
        Box::pin(async move {
            observations.lock().unwrap().push(("commit", call));
            Ok(())
        })
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]
    #[test]
    fn queue_histories_match_model(history in prop::collection::vec(command(), 1..61), parallel in 1usize..4) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), run(history, parallel)).await.unwrap();
        });
    }
}
async fn run(history: Vec<Command>, parallel: usize) {
    let runtime = ScopedRuntime::try_new(128, 128).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 128)
        .unwrap();
    let registry = runtime.try_tool_registry(128).unwrap();
    let events = Events::default();
    let observations = Observations::default();
    let mut expected_hooks = vec![];
    let recorder = Arc::new(Recorder {
        events: events.clone(),
        active: AtomicUsize::new(0),
        peak: AtomicUsize::new(0),
    });
    let blocked = Arc::new(AtomicBool::new(false));
    let observed = blocked.clone();
    owner
        .guard_tools(
            &registry,
            Arc::new(move |_: &ToolCall| {
                observed
                    .load(Ordering::SeqCst)
                    .then(|| ToolDenial::try_new("blocked").unwrap())
            }),
        )
        .unwrap();
    owner.before_tools(&registry, recorder.clone()).unwrap();
    owner.after_tools(&registry, recorder.clone()).unwrap();
    let register = |revision| {
        owner
            .register_value_tool_with_concurrency(
                &registry,
                NativeTool::try_new(spec(revision), recorder.clone(), recorder.clone()).unwrap(),
                Arc::new(move |call: &ToolCall| {
                    revision || call.arguments["n"].as_u64().unwrap().is_multiple_of(2)
                }),
            )
            .unwrap()
    };
    let mut receipt = register(false);
    let view = registry.view(&owner).unwrap();
    let (driver, mut queue) =
        ToolScheduleDriver::try_new(view.clone(), parallel, 8, CancellationToken::new()).unwrap();
    let mut driver = tokio::spawn(driver.run());
    let mut model = Model {
        revision: Some(false),
        blocked: false,
        cancelled: false,
    };
    let mut expected: Vec<(&'static str, ToolCall, Option<bool>)> = vec![];
    let mut final_tokens = vec![];
    for (step, command) in history.iter().enumerate() {
        match command {
            Command::Register(revision) => {
                receipt.dispose().unwrap();
                receipt = register(*revision);
                model.revision = Some(*revision);
            }
            Command::Dispose => {
                assert_eq!(receipt.dispose().unwrap(), model.revision.is_some());
                model.revision = None;
            }
            Command::Guard(value) => {
                model.blocked = *value;
                blocked.store(*value, Ordering::SeqCst);
            }
            Command::Cancel => {
                model.cancelled = true;
                queue.cancel();
            }
            Command::Restart => {
                queue.cancel();
                driver.await.unwrap().unwrap();
                let (next, handle) = ToolScheduleDriver::try_new(
                    view.clone(),
                    parallel,
                    8,
                    CancellationToken::new(),
                )
                .unwrap();
                queue = handle;
                driver = tokio::spawn(next.run());
                model.cancelled = false;
            }
            Command::Wave(inputs) => {
                let mut tickets = vec![];
                for (n, input) in inputs.iter().enumerate() {
                    let call = ToolCall::try_call(
                        if input.replay { "reused" } else { "call" },
                        "probe",
                        if input.valid {
                            json!({"n":n})
                        } else {
                            json!({})
                        },
                    )
                    .unwrap();
                    let outcome = model.outcome(input);
                    let admitted = if input.observe_hooks {
                        let hook = Arc::new(HistoryHook {
                            call: call.clone(),
                            expected: outcome,
                            observations: observations.clone(),
                        });
                        queue
                            .submit_checked_with_observers(
                                spec(false),
                                call.clone(),
                                hook.clone(),
                                hook,
                            )
                            .await
                    } else if input.checked {
                        queue.submit_checked(spec(false), call.clone()).await
                    } else {
                        queue.submit(call.clone()).await
                    };
                    if model.cancelled {
                        assert!(
                            matches!(admitted, Err(Error::Cancelled)),
                            "step {step}: {command:?}, model {model:?}"
                        );
                        continue;
                    }
                    if input.observe_hooks {
                        expected_hooks.push(call.clone());
                    }
                    tickets.push((admitted.unwrap(), outcome, input.observe_settlement));
                    if matches!(outcome, Outcome::Success | Outcome::Denied) {
                        expected.push(("pre", call.clone(), model.revision));
                        if outcome == Outcome::Success {
                            expected.push(("body", call.clone(), model.revision));
                        }
                        expected.push(("post", call.clone(), model.revision));
                    }
                    if model.revision.is_some() {
                        expected.push(("final", call, model.revision));
                    }
                }
                for (ticket, outcome, observe_settlement) in tickets {
                    let result = if observe_settlement {
                        ticket.settled_result().await
                    } else {
                        ticket.result().await
                    };
                    assert!(
                        matches_outcome(&result, outcome),
                        "step {step}: {command:?}: expected {outcome:?}, got {result:?}, model {model:?}"
                    );
                }
            }
        }
        for phase in ["start", "commit"] {
            let actual: Vec<_> = observations
                .lock()
                .unwrap()
                .iter()
                .filter(|(stage, _)| *stage == phase)
                .map(|(_, call)| call.clone())
                .collect();
            assert_eq!(
                actual, expected_hooks,
                "step {step}: {command:?}, observation {phase}, model {model:?}"
            );
        }
        {
            let observed = events.lock().unwrap();
            for stage in ["pre", "body", "post", "final"] {
                let actual: Vec<_> = observed
                    .iter()
                    .filter(|(s, _)| *s == stage)
                    .map(|(_, e)| {
                        (
                            e.call().clone(),
                            e.definition().map(|d| d.description.clone()),
                        )
                    })
                    .collect();
                let wanted: Vec<_> = expected
                    .iter()
                    .filter(|(s, _, _)| *s == stage)
                    .map(|(_, call, revision)| {
                        (
                            call.clone(),
                            revision.map(|r| if r { "replacement" } else { "original" }.to_owned()),
                        )
                    })
                    .collect();
                assert_eq!(
                    actual, wanted,
                    "step {step}: {command:?}, stage {stage}, model {model:?}"
                );
            }
            let finals: Vec<_> = observed
                .iter()
                .filter(|(s, _)| *s == "final")
                .map(|(_, e)| e.token().clone())
                .collect();
            assert!(finals.starts_with(&final_tokens));
            for (n, token) in finals.iter().enumerate() {
                assert!(
                    !finals[..n].contains(token),
                    "step {step}: duplicate execution token"
                );
            }
            final_tokens = finals;
            assert_eq!(recorder.active.load(Ordering::SeqCst), 0);
            assert!(recorder.peak.load(Ordering::SeqCst) <= parallel);
        }
        for n in 0..2 {
            let call = ToolCall::try_call("classification", "probe", json!({"n":n})).unwrap();
            let parallel = model.revision.is_some_and(|r| r || n == 0);
            assert_eq!(
                view.execution_mode(&call),
                if parallel {
                    ToolExecutionMode::Parallel
                } else {
                    ToolExecutionMode::Exclusive
                },
                "step {step}: {command:?}"
            );
        }
        assert_eq!(
            view.catalog().await.unwrap(),
            model.revision.map(spec).into_iter().collect::<Vec<_>>(),
            "step {step}: {command:?}"
        );
    }
    drop(queue);
    driver.await.unwrap().unwrap();
}
