use async_trait::async_trait;
use kirin_core::*;
use kirin_program::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

fn python() -> PathBuf {
    std::env::var_os("KIRIN_TEST_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            ["/usr/bin/python3", "/usr/local/bin/python3"]
                .into_iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
                .expect("Python 3 required")
        })
}
fn runner(timeout: Duration, output_bytes: usize) -> PythonProcess {
    PythonProcess::try_new(
        python(),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout,
            output_bytes,
            calls: 128,
            parallel: 3,
            queue_capacity: 3,
        })
        .unwrap(),
    )
    .unwrap()
}

struct Journal {
    log: Arc<JournalLog>,
    fail_open: bool,
}
struct JournalLog {
    start_gate: tokio::sync::Semaphore,
    start_entered: Notify,
    starts: Mutex<Vec<usize>>,
    fail_start: std::sync::atomic::AtomicBool,
    gate: tokio::sync::Semaphore,
    entered: mpsc::UnboundedSender<usize>,
    records: Mutex<Vec<usize>>,
    finishes: Mutex<Vec<(ProgramJournalStatus, usize)>>,
    fail_append: bool,
    panic_append: std::sync::atomic::AtomicBool,
    fail_finish: std::sync::atomic::AtomicBool,
}
#[async_trait]
impl ProgramDispatchJournal for Journal {
    async fn open(&self, context: &ProgramJournalContext) -> Result<Arc<dyn ProgramRunJournal>> {
        assert!(context.data().parent.is_none());
        if self.fail_open {
            return Err(Error::Adapter("PRIVATE OPEN FAILURE".into()));
        }
        Ok(self.log.clone())
    }
}
#[async_trait]
impl ProgramRunJournal for JournalLog {
    async fn start(&self, start: &ProgramDispatchStart) -> Result<()> {
        self.start_entered.notify_one();
        self.start_gate.acquire().await.unwrap().forget();
        if self.fail_start.load(Ordering::SeqCst) {
            return Err(Error::Adapter("PRIVATE START FAILURE".into()));
        }
        self.starts.lock().unwrap().push(start.data().sequence);
        Ok(())
    }
    async fn append(&self, record: &ProgramDispatchRecord) -> Result<()> {
        self.entered.send(record.data().sequence).unwrap();
        self.gate.acquire().await.unwrap().forget();
        assert!(
            !self.panic_append.load(Ordering::SeqCst),
            "PRIVATE APPEND PANIC"
        );
        if self.fail_append {
            return Err(Error::Adapter("PRIVATE APPEND FAILURE".into()));
        }
        self.records.lock().unwrap().push(record.data().sequence);
        Ok(())
    }
    async fn finish(&self, status: ProgramJournalStatus, count: usize) -> Result<()> {
        if self.fail_finish.load(Ordering::SeqCst) {
            return Err(Error::Adapter("PRIVATE FINISH FAILURE".into()));
        }
        self.finishes.lock().unwrap().push((status, count));
        Ok(())
    }
}
fn journal_runner(journal: Arc<Journal>, parallel: usize) -> PythonProcess {
    journal_runner_with_capacity(journal, parallel, 8)
}
fn journal_runner_with_capacity(
    journal: Arc<Journal>,
    parallel: usize,
    queue_capacity: usize,
) -> PythonProcess {
    PythonProcess::try_new_with_journal(
        python(),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(5),
            output_bytes: 8192,
            calls: 8,
            parallel,
            queue_capacity,
        })
        .unwrap(),
        journal,
    )
    .unwrap()
}
fn journal(fail_open: bool, fail_append: bool) -> (Arc<Journal>, mpsc::UnboundedReceiver<usize>) {
    let (entered, receiver) = mpsc::unbounded_channel();
    (
        Arc::new(Journal {
            fail_open,
            log: Arc::new(JournalLog {
                start_gate: tokio::sync::Semaphore::new(8),
                start_entered: Notify::new(),
                starts: Mutex::new(vec![]),
                fail_start: std::sync::atomic::AtomicBool::new(false),
                gate: tokio::sync::Semaphore::new(0),
                entered,
                records: Mutex::new(vec![]),
                finishes: Mutex::new(vec![]),
                fail_append,
                panic_append: std::sync::atomic::AtomicBool::new(false),
                fail_finish: std::sync::atomic::AtomicBool::new(false),
            }),
        }),
        receiver,
    )
}
#[tokio::test]
async fn journal_start_failure_prevents_effects_and_never_closes_the_run() {
    let setup = Setup::new();
    let (journal, _entered) = journal(false, false);
    journal.log.fail_start.store(true, Ordering::SeqCst);
    journal.log.gate.add_permits(8);
    let report = journal_runner(journal.clone(), 1)
        .run(
            &PythonProgram::try_new("await tools.counter({'delta':1})".into()).unwrap(),
            setup.view.clone(),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        report.status(),
        &ProgramStatus::Failed("program dispatch journal failed".into())
    );
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 0);
    assert!(journal.log.finishes.lock().unwrap().is_empty());
    assert!(journal.log.starts.lock().unwrap().is_empty());
    assert_eq!(report.dispatches().len(), 1);
}
#[tokio::test]
async fn journal_start_waits_before_effects_and_drains_on_cancel() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let setup = Setup::new();
        let (journal, _entered) = journal(false, false);
        let held = journal.log.start_gate.acquire_many(8).await.unwrap();
        journal.log.gate.add_permits(8);
        let process = journal_runner(journal.clone(), 1);
        let view = setup.view.clone();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let task = tokio::spawn(async move {
            process
                .run(
                    &PythonProgram::try_new("await tools.counter({'delta':1})".into()).unwrap(),
                    view,
                    None,
                    token,
                )
                .await
                .unwrap()
        });
        journal.log.start_entered.notified().await;
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 0);
        cancel.cancel();
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        drop(held);
        let report = task.await.unwrap();
        assert_eq!(report.status(), &ProgramStatus::Cancelled);
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 0);
        assert_eq!(*journal.log.starts.lock().unwrap(), vec![1]);
        assert_eq!(
            *journal.log.finishes.lock().unwrap(),
            vec![(ProgramJournalStatus::Cancelled, 1)]
        );
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn journal_open_failure_prevents_effects_and_redacts_its_private_cause() {
    let setup = Setup::new();
    let (journal, _entered) = journal(true, false);
    let result = journal_runner(journal, 1)
        .run(
            &PythonProgram::try_new("await tools.counter({'delta':1})".into()).unwrap(),
            setup.view.clone(),
            None,
            CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(result, Err(Error::Adapter(ref text)) if text == "program dispatch journal unavailable")
    );
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn journal_backpressure_releases_bindings_but_bounds_writes_and_drains_on_cancel() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let setup = Setup::new();
        let (journal, mut entered) = journal(false, false);
        let process = journal_runner(journal.clone(), 2);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let view = setup.view.clone();
        let task = tokio::spawn(async move {
            process
                .run(
                    &PythonProgram::try_new(
                        "for _ in range(4):\n    await tools.counter({'delta':1})".into(),
                    )
                    .unwrap(),
                    view,
                    None,
                    token,
                )
                .await
                .unwrap()
        });
        // Bindings are published before storage. The reference permits one
        // write beyond parallelism, then blocks the ordered commit lane.
        for sequence in 1..=3 {
            assert_eq!(entered.recv().await, Some(sequence));
        }
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 3);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), entered.recv())
                .await
                .is_err()
        );
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 3);
        cancel.cancel();
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        assert!(journal.log.finishes.lock().unwrap().is_empty());
        journal.log.gate.add_permits(8);
        let report = task.await.unwrap();
        assert_eq!(report.status(), &ProgramStatus::Cancelled);
        assert!((3..=4).contains(&report.dispatches().len()));
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 3);
        assert_eq!(*journal.log.starts.lock().unwrap(), vec![1, 2, 3]);
        let mut records = journal.log.records.lock().unwrap().clone();
        records.sort();
        assert_eq!(records, (1..=report.dispatches().len()).collect::<Vec<_>>());
        assert_eq!(
            *journal.log.finishes.lock().unwrap(),
            vec![(ProgramJournalStatus::Cancelled, report.dispatches().len())]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn journal_progress_does_not_depend_on_process_queue_capacity() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let setup = Setup::new();
        let (journal, mut entered) = journal(false, false);
        let process = journal_runner_with_capacity(journal.clone(), 1, 1);
        let view = setup.view.clone();
        let task = tokio::spawn(async move {
            process.run(&PythonProgram::try_new(
                "import asyncio\nvalues = await asyncio.gather(*(tools.counter({'delta':1}) for _ in range(6)))\nprint(values)".into()
            ).unwrap(), view, None, CancellationToken::new()).await.unwrap()
        });
        assert_eq!(entered.recv().await, Some(1));
        assert_eq!(entered.recv().await, Some(2));
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 2);
        for sequence in 3..=6 {
            journal.log.gate.add_permits(1);
            assert_eq!(entered.recv().await, Some(sequence));
            assert_eq!(setup.counter.0.load(Ordering::SeqCst), sequence as i64);
        }
        assert!(!task.is_finished());
        journal.log.gate.add_permits(2);
        let report = task.await.unwrap();
        assert_eq!(report.status(), &ProgramStatus::Completed);
        assert_eq!(report.stdout(), "[1, 2, 3, 4, 5, 6]\n");
        assert_eq!(report.dispatches().len(), 6);
        let mut records = journal.log.records.lock().unwrap().clone();
        records.sort();
        assert_eq!(records, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(*journal.log.starts.lock().unwrap(), records);
        assert_eq!(*journal.log.finishes.lock().unwrap(), vec![(ProgramJournalStatus::Completed, 6)]);
    }).await.unwrap();
}
#[tokio::test]
async fn journal_append_failure_stops_new_calls_and_leaves_the_log_open() {
    for panic in [false, true] {
        let setup = Setup::new();
        let (journal, _entered) = journal(false, !panic);
        journal.log.panic_append.store(panic, Ordering::SeqCst);
        journal.log.gate.add_permits(8);
        let report = journal_runner(journal.clone(), 1)
            .run(
                &PythonProgram::try_new(
                    "await tools.counter({'delta':1})\nawait tools.counter({'delta':1})".into(),
                )
                .unwrap(),
                setup.view.clone(),
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            report.status(),
            &ProgramStatus::Failed("program dispatch journal failed".into())
        );
        assert_eq!(report.dispatches().len(), 1);
        assert_eq!(
            report.dispatches()[0].result().unwrap().value,
            Some(json!(1))
        );
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 1);
        assert!(journal.log.finishes.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn journal_finish_failure_keeps_settled_effects_and_redacts_the_private_cause() {
    let setup = Setup::new();
    let (journal, _entered) = journal(false, false);
    journal.log.gate.add_permits(8);
    journal.log.fail_finish.store(true, Ordering::SeqCst);
    let report = journal_runner(journal.clone(), 1)
        .run(
            &PythonProgram::try_new("print(await tools.counter({'delta':1}))".into()).unwrap(),
            setup.view.clone(),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        report.status(),
        &ProgramStatus::Failed("program dispatch journal failed".into())
    );
    assert_eq!(report.stdout(), "1\n");
    assert_eq!(report.dispatches().len(), 1);
    assert!(report.dispatches()[0].result().is_ok());
    assert_eq!(*journal.log.records.lock().unwrap(), vec![1]);
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 1);
}
struct Counter(AtomicI64);
#[async_trait]
impl ToolValueExecutor for Counter {
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<Value> {
        Ok(json!(
            self.0
                .fetch_add(call.arguments["delta"].as_i64().unwrap(), Ordering::SeqCst)
                + call.arguments["delta"].as_i64().unwrap()
        ))
    }
}
struct JsonOutput;
impl ToolOutput for JsonOutput {
    fn render(&self, value: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )
    }
}
fn spec(name: &str) -> ToolSpec {
    let mut data = ToolSpec::try_read(
        name,
        json!({
            "type":"object", "additionalProperties":false, "required":["delta"],
            "properties":{"delta":{"type":"integer", "minimum":-9,"maximum":9}}
        }),
    )
    .unwrap()
    .into_data();
    data.output_schema = Some(json!({"type":"integer"}));
    ToolSpec::try_new(data).unwrap()
}
struct Setup {
    _runtime: ScopedRuntime,
    owner: RuntimeScope,
    registry: ScopedToolRegistry,
    view: ScopedToolbox,
    counter: Arc<Counter>,
    _registration: ScopeRegistration,
}
impl Setup {
    fn new() -> Self {
        let runtime = ScopedRuntime::try_new(16, 16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let counter = Arc::new(Counter(AtomicI64::new(0)));
        let registration = owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(spec("counter"), counter.clone(), Arc::new(JsonOutput))
                    .unwrap(),
            )
            .unwrap();
        let view = registry.view(&owner).unwrap();
        Self {
            _runtime: runtime,
            owner,
            registry,
            view,
            counter,
            _registration: registration,
        }
    }
}
#[test]
fn constructors_reject_invalid_inputs() {
    for code in ["", "  \n", "print('\0')"] {
        assert!(PythonProgram::try_new(code.into()).is_err());
    }
    for (ms, output, calls, parallel, capacity) in [
        (0, 1, 1, 1, 1),
        (3_600_001, 1, 1, 1, 1),
        (1, 0, 1, 1, 1),
        (1, 16 * 1024 * 1024 + 1, 1, 1, 1),
        (1, 1, 0, 1, 1),
        (1, 1, 4097, 1, 1),
        (1, 1, 1, 0, 1),
        (1, 1, 1, 33, 33),
        (1, 1, 1, 2, 1),
        (1, 1, 1, 1, 4097),
    ] {
        assert!(
            ProgramLimits::try_new(ProgramLimitsData {
                timeout: Duration::from_millis(ms),
                output_bytes: output,
                calls,
                parallel,
                queue_capacity: capacity,
            })
            .is_err()
        );
    }
    assert!(PythonProgram::try_new("x".repeat(1024 * 1024 + 1)).is_err());
    let valid = || {
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(1),
            output_bytes: 1,
            calls: 1,
            parallel: 1,
            queue_capacity: 1,
        })
        .unwrap()
    };
    assert!(PythonProcess::try_new(PathBuf::from("python3"), valid()).is_err());
    assert!(PythonProcess::try_new(std::env::temp_dir(), valid()).is_err());
}
#[tokio::test]
async fn real_program_calls_canonical_values_and_catches_validation_failures() {
    let setup = Setup::new();
    let extra = setup
        .owner
        .register_value_tool(
            &setup.registry,
            NativeTool::try_new(spec("my-tool"), setup.counter.clone(), Arc::new(JsonOutput))
                .unwrap(),
        )
        .unwrap();
    let code = r#"
print(await tools.counter({"delta": 3}))
print(await tools["my-tool"]({"delta": -1}))
try:
    await tools.counter({"delta": 100})
except ToolCallError as error:
    print(error.toolName)
print(await tools.counter({"delta": 0}))
"#;
    let result = runner(Duration::from_secs(5), 4096)
        .run(
            &PythonProgram::try_new(code.into()).unwrap(),
            setup.view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), &ProgramStatus::Completed);
    assert_eq!(result.stdout(), "3\n2\ncounter\n2\n");
    assert_eq!(result.dispatches().len(), 4);
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 2);
    assert!(result.dispatches()[2].result().is_err());
    drop(extra);
}
#[tokio::test]
async fn rejects_lossy_python_arguments_before_any_dispatch() {
    let setup = Setup::new();
    let code = r#"
for args in ({1: "bad"}, {"delta": float("nan")}, {"delta": (1, 2)}, {"delta": 2**100}, None, 1, True, []):
    try:
        await tools.counter(args)
    except ToolCallError as error:
        print(error.toolName)
print(await tools.counter({"delta": 1}))
"#;
    let result = runner(Duration::from_secs(5), 4096)
        .run(
            &PythonProgram::try_new(code.into()).unwrap(),
            setup.view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), &ProgramStatus::Completed);
    assert_eq!(result.stdout(), format!("{}1\n", "counter\n".repeat(8)));
    assert_eq!(result.dispatches().len(), 1);
}
struct Legacy(Vec<ToolSpec>);
#[async_trait]
impl Toolbox for Legacy {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(self.0.clone())
    }
    async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        match call.name.as_str() {
            "legacy_error" => Ok(ToolResult::error("canonical failure")),
            "legacy_none" => Ok(ToolResult::text("presentation is not a JSON value")),
            _ => {
                let mut result = ToolResult::text("presentation").into_data();
                result.value = Some(Value::Null);
                ToolResult::try_new(result)
            }
        }
    }
}
#[tokio::test]
async fn canonical_null_absence_and_error_results_remain_distinct() {
    let setup = Setup::new();
    let definitions: Vec<_> = ["legacy_error", "legacy_none", "legacy_null"]
        .into_iter()
        .map(|name| {
            let mut data = spec(name).into_data();
            data.output_schema = None;
            ToolSpec::try_new(data).unwrap()
        })
        .collect();
    let backend = Arc::new(Legacy(definitions.clone()));
    for definition in definitions {
        setup
            .owner
            .register_tool(&setup.registry, definition, backend.clone())
            .unwrap();
    }
    let code = "for name in ('legacy_error', 'legacy_none', 'legacy_null'):\n    try:\n        print(await tools[name]({'delta':0}))\n    except ToolCallError as error:\n        print(error.toolName, str(error))";
    let report = runner(Duration::from_secs(5), 4096)
        .run(
            &PythonProgram::try_new(code.into()).unwrap(),
            setup.view,
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(
        report.stdout(),
        "legacy_error canonical failure\nlegacy_none tool has no canonical JSON value\nNone\n"
    );
    assert!(report.dispatches()[0].result().unwrap().is_error);
    assert_eq!(report.dispatches()[1].result().unwrap().value, None);
    assert_eq!(
        report.dispatches()[2].result().unwrap().value,
        Some(Value::Null)
    );
}
#[tokio::test]
async fn call_limit_and_pre_cancel_do_not_dispatch_extra_work() {
    let setup = Setup::new();
    let process = PythonProcess::try_new(
        python(),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(5),
            output_bytes: 4096,
            calls: 2,
            parallel: 1,
            queue_capacity: 1,
        })
        .unwrap(),
    )
    .unwrap();
    let program = PythonProgram::try_new(
        "for n in range(3):\n    print(await tools.counter({'delta':1}))".into(),
    )
    .unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let report = process
        .run(&program, setup.view.clone(), None, cancelled)
        .await
        .unwrap();
    assert_eq!(report.status(), &ProgramStatus::Cancelled);
    assert!(report.dispatches().is_empty());
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 0);
    let report = process
        .run(&program, setup.view, None, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        matches!(report.status(), ProgramStatus::Failed(error) if error.contains("tool call limit"))
    );
    assert_eq!(report.stdout(), "1\n2\n");
    assert_eq!(report.dispatches().len(), 2);
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 2);
}
#[tokio::test]
async fn a_larger_override_does_not_replace_the_checked_default() {
    let setup = Setup::new();
    let process = PythonProcess::try_new(
        python(),
        ProgramLimits::try_new_with_max_timeout(
            ProgramLimitsData {
                timeout: Duration::from_nanos(1),
                output_bytes: 4096,
                calls: 4,
                parallel: 1,
                queue_capacity: 4,
            },
            Duration::from_secs(5),
        )
        .unwrap(),
    )
    .unwrap();
    let program = PythonProgram::try_new("print(await tools.counter({'delta':1}))".into()).unwrap();
    for requested in [None, Some(f64::MAX), None, Some(5000.5), None] {
        let report = match requested {
            Some(ms) => {
                process
                    .run_with_timeout(
                        &program,
                        &ProgramTimeout::try_from_millis(ms).unwrap(),
                        setup.view.clone(),
                        None,
                        CancellationToken::new(),
                    )
                    .await
            }
            None => {
                process
                    .run(&program, setup.view.clone(), None, CancellationToken::new())
                    .await
            }
        }
        .unwrap();
        assert_eq!(
            report.status(),
            &if requested.is_some() {
                ProgramStatus::Completed
            } else {
                ProgramStatus::TimedOut
            }
        );
        assert_eq!(report.dispatches().len(), usize::from(requested.is_some()));
    }
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn per_run_timeouts_are_checked_and_capped_by_the_host() {
    for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(ProgramTimeout::try_from_millis(invalid).is_err());
    }
    for (requested, host) in [(25.5, 5_000), (f64::MAX, 100), (f64::MIN_POSITIVE, 5_000)] {
        let setup = Setup::new();
        let report = tokio::time::timeout(
            Duration::from_secs(2),
            runner(Duration::from_millis(host), 4096).run_with_timeout(
                &PythonProgram::try_new("while True: pass".into()).unwrap(),
                &ProgramTimeout::try_from_millis(requested).unwrap(),
                setup.view,
                None,
                CancellationToken::new(),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(report.status(), &ProgramStatus::TimedOut, "{requested}");
        assert!(report.dispatches().is_empty());
    }
}

#[tokio::test]
async fn per_run_timeout_preserves_effects_and_drains_accepted_journal_writes() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let setup = Setup::new();
        let (journal, mut entered) = journal(false, false);
        let process = journal_runner(journal.clone(), 1);
        let view = setup.view.clone();
        let mut task = tokio::spawn(async move {
            process
                .run_with_timeout(
                    &PythonProgram::try_new(
                        "await tools.counter({'delta':1})\nwhile True: pass".into(),
                    )
                    .unwrap(),
                    &ProgramTimeout::try_from_millis(2_000.0).unwrap(),
                    view,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        });
        assert_eq!(entered.recv().await, Some(1));
        assert_eq!(setup.counter.0.load(Ordering::SeqCst), 1);
        // Let the interpreter deadline pass with a write still held. Expiration
        // must not drop storage or report a terminal journal status early.
        assert!(
            tokio::time::timeout(Duration::from_millis(2_250), &mut task)
                .await
                .is_err()
        );
        assert!(journal.log.finishes.lock().unwrap().is_empty());
        journal.log.gate.add_permits(1);
        let report = task.await.unwrap();
        assert_eq!(report.status(), &ProgramStatus::TimedOut);
        assert_eq!(report.dispatches().len(), 1);
        assert_eq!(
            report.dispatches()[0].result().unwrap().value,
            Some(json!(1))
        );
        assert_eq!(*journal.log.starts.lock().unwrap(), vec![1]);
        assert_eq!(*journal.log.records.lock().unwrap(), vec![1]);
        assert_eq!(
            *journal.log.finishes.lock().unwrap(),
            vec![(ProgramJournalStatus::TimedOut, 1)]
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn syntax_failure_process_exit_output_limit_and_busy_loop_timeout() {
    for (code, timeout, output, expected) in [
        ("await (", Duration::from_secs(5), 4096, "failed"),
        (
            "import os; os._exit(0)",
            Duration::from_secs(5),
            4096,
            "failed",
        ),
        ("print('x' * 5000)", Duration::from_secs(5), 100, "failed"),
        (
            "import sys; sys.stderr.write('x' * 5000)",
            Duration::from_secs(5),
            100,
            "failed",
        ),
        (
            "while True: pass",
            Duration::from_millis(250),
            4096,
            "timeout",
        ),
    ] {
        let setup = Setup::new();
        let result = runner(timeout, output)
            .run(
                &PythonProgram::try_new(code.into()).unwrap(),
                setup.view,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                (expected, result.status()),
                ("failed", ProgramStatus::Failed(_)) | ("timeout", ProgramStatus::TimedOut)
            ),
            "{result:?}"
        );
        assert!(result.stdout().len() <= output);
    }
}

#[tokio::test]
async fn stderr_and_unicode_output_are_retained_and_bounded() {
    let setup = Setup::new();
    let program =
        PythonProgram::try_new("import sys; print('日本語'); sys.stderr.write('診断')".into())
            .unwrap();
    let result = runner(Duration::from_secs(5), 100)
        .run(&program, setup.view, None, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.status(), &ProgramStatus::Completed);
    assert_eq!(result.stdout(), "日本語\n");
    assert_eq!(result.stderr(), "診断");
}

struct Gate {
    events: mpsc::UnboundedSender<String>,
    body: Vec<Notify>,
    post: Vec<Notify>,
    cleanup: Notify,
    contexts: Mutex<Vec<ToolRunContext>>,
}
impl Gate {
    fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<String>) {
        let (events, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                events,
                body: (0..3).map(|_| Notify::new()).collect(),
                post: (0..3).map(|_| Notify::new()).collect(),
                cleanup: Notify::new(),
                contexts: Mutex::new(vec![]),
            }),
            rx,
        )
    }
    fn emit(&self, stage: &str, index: usize) {
        self.events.send(format!("{stage}:{index}")).unwrap();
    }
}
#[async_trait]
impl ToolValueExecutor for Gate {
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        run: &ToolRunContext,
    ) -> Result<Value> {
        self.contexts.lock().unwrap().push(run.clone());
        self.execute(call, cancel).await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<Value> {
        let index = call.arguments["delta"].as_u64().unwrap() as usize;
        self.emit("body", index);
        tokio::select! {
            _ = self.body[index].notified() => (),
            _ = cancel.cancelled() => {
                self.emit("cleanup", index);
                self.cleanup.notified().await;
            }
        }
        self.emit("done", index);
        Ok(json!(index))
    }
}
impl ToolConcurrency for Gate {
    fn is_concurrency_safe(&self, _: &ToolCall) -> bool {
        true
    }
}
#[async_trait]
impl ToolPostPolicy for Gate {
    async fn decide(
        &self,
        call: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        if call.name == "slow" {
            let index = call.arguments["delta"].as_u64().unwrap() as usize;
            self.emit("post", index);
            self.post[index].notified().await;
        }
        next.run().await
    }
}
async fn event(rx: &mut mpsc::UnboundedReceiver<String>, expected: &str) {
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .as_deref(),
        Some(expected)
    );
}
fn register_gate(setup: &Setup, gate: Arc<Gate>) -> (ScopeRegistration, ScopeRegistration) {
    let body = setup
        .owner
        .register_value_tool_with_concurrency(
            &setup.registry,
            NativeTool::try_new(spec("slow"), gate.clone(), Arc::new(JsonOutput)).unwrap(),
            gate.clone(),
        )
        .unwrap();
    let post = setup.owner.after_tools(&setup.registry, gate).unwrap();
    (body, post)
}
#[tokio::test]
async fn actual_gather_overlaps_bodies_and_commits_post_policies_in_order() {
    let setup = Setup::new();
    let (gate, mut rx) = Gate::new();
    let _registrations = register_gate(&setup, gate.clone());
    let task = tokio::spawn(async move {
        runner(Duration::from_secs(10), 4096).run(&PythonProgram::try_new(
            "import asyncio\nprint(await asyncio.gather(*(tools.slow({'delta': n}) for n in range(3))))".into()).unwrap(),
            setup.view, None, CancellationToken::new()).await.unwrap()
    });
    for n in 0..3 {
        event(&mut rx, &format!("body:{n}")).await;
    }
    for n in (0..3).rev() {
        gate.body[n].notify_one();
        event(&mut rx, &format!("done:{n}")).await;
    }
    for n in 0..3 {
        event(&mut rx, &format!("post:{n}")).await;
        assert!(!task.is_finished());
        gate.post[n].notify_one();
    }
    let report = task.await.unwrap();
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.stdout(), "[0, 1, 2]\n");
    assert_eq!(report.dispatches().len(), 3);
}
#[tokio::test]
async fn captured_bindings_reject_a_changed_live_definition() {
    let setup = Setup::new();
    let (gate, mut rx) = Gate::new();
    let _registrations = register_gate(&setup, gate.clone());
    let view = setup.view.clone();
    let task = tokio::spawn(async move {
        runner(Duration::from_secs(10), 4096).run(&PythonProgram::try_new(
            "await tools.slow({'delta': 0})\ntry:\n    await tools.counter({'delta': 1})\nexcept ToolCallError as error:\n    print(error.toolName, str(error))".into()).unwrap(),
            view, None, CancellationToken::new()).await.unwrap()
    });
    event(&mut rx, "body:0").await;
    let mut changed = spec("counter").into_data();
    changed.description = "replacement".into();
    setup._registration.dispose().unwrap();
    let _replacement = setup
        .owner
        .register_value_tool(
            &setup.registry,
            NativeTool::try_new(
                ToolSpec::try_new(changed).unwrap(),
                setup.counter.clone(),
                Arc::new(JsonOutput),
            )
            .unwrap(),
        )
        .unwrap();
    gate.body[0].notify_one();
    event(&mut rx, "done:0").await;
    event(&mut rx, "post:0").await;
    gate.post[0].notify_one();
    let report = task.await.unwrap();
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert!(
        report
            .stdout()
            .contains("counter tool definition changed before dispatch")
    );
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 0);
    assert!(matches!(
        report.dispatches()[1].result(),
        Err(Error::ToolDefinitionChanged)
    ));
}

struct NestedProgram {
    view: ScopedToolbox,
    parent: Mutex<Option<ToolRunContext>>,
    report: Mutex<Option<ProgramReport>>,
}
#[async_trait]
impl ToolValueExecutor for NestedProgram {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        Err(Error::Adapter("execution context required".into()))
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        run: &ToolRunContext,
    ) -> Result<Value> {
        *self.parent.lock().unwrap() = Some(run.clone());
        let report = runner(Duration::from_secs(10), 4096)
            .run(
                &PythonProgram::try_new("print(await tools.slow({'delta': 0}))".into()).unwrap(),
                self.view.clone(),
                Some(run),
                cancel,
            )
            .await?;
        *self.report.lock().unwrap() = Some(report);
        Ok(json!(null))
    }
}
#[tokio::test]
async fn parent_cancellation_waits_for_child_cleanup_and_post_policy() {
    let setup = Setup::new();
    let (gate, mut rx) = Gate::new();
    let _registrations = register_gate(&setup, gate.clone());
    let nested = Arc::new(NestedProgram {
        view: setup.view.clone(),
        parent: Mutex::new(None),
        report: Mutex::new(None),
    });
    let _outer = setup
        .owner
        .register_value_tool(
            &setup.registry,
            NativeTool::try_new(spec("outer"), nested.clone(), Arc::new(JsonOutput)).unwrap(),
        )
        .unwrap();
    let cancel = CancellationToken::new();
    let call_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        setup
            .view
            .execute(
                &ToolCall::try_call(&"o".repeat(256), "outer", json!({"delta": 0})).unwrap(),
                call_cancel,
            )
            .await
    });
    event(&mut rx, "body:0").await;
    {
        let contexts = gate.contexts.lock().unwrap();
        let parent = nested.parent.lock().unwrap();
        assert_eq!(contexts[0].execution().root_call_id(), "o".repeat(256));
        assert_eq!(
            contexts[0].execution().parent(),
            Some(parent.as_ref().unwrap().execution().token())
        );
    }
    cancel.cancel();
    event(&mut rx, "cleanup:0").await;
    assert!(!task.is_finished());
    gate.cleanup.notify_one();
    event(&mut rx, "done:0").await;
    event(&mut rx, "post:0").await;
    assert!(!task.is_finished());
    gate.post[0].notify_one();
    let _ = tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    let report = nested.report.lock().unwrap();
    assert_eq!(report.as_ref().unwrap().status(), &ProgramStatus::Cancelled);
    assert_eq!(report.as_ref().unwrap().dispatches().len(), 1);
}

#[derive(Debug, Clone)]
enum Operation {
    Add(i64),
    Invalid,
    Lossy,
    NonObject,
    Undeclared,
}
fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![4 => (-9..=9i64).prop_map(Operation::Add),
        1 => Just(Operation::Invalid), 1 => Just(Operation::Lossy),
        1 => Just(Operation::NonObject), 1 => Just(Operation::Undeclared)]
}
proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]
    #[test]
    fn real_python_operation_histories(operations in prop::collection::vec(operation(), 1..=24)) {
        let mut state = 0i64;
        let mut expected = String::new();
        let mut code = String::new();
        let mut dispatches = 0;
        let mut outcomes = Vec::new();
        for op in &operations {
            let (expression, success, admitted) = match op {
                Operation::Add(delta) => {
                    state += delta;
                    (format!("tools.counter({{\"delta\": {delta}}})"), true, true)
                }
                Operation::Invalid => ("tools.counter({\"delta\": 100})".into(), false, true),
                Operation::Lossy => ("tools.counter({\"delta\": (1, 2)})".into(), false, false),
                Operation::NonObject => ("tools.counter(None)".into(), false, false),
                Operation::Undeclared => ("tools.missing({})".into(), false, false),
            };
            code.push_str(&format!("try:\n    await {expression}\n    print('ok')\nexcept ToolCallError:\n    print('error')\nprint(await tools.counter({{\"delta\": 0}}))\n"));
            expected.push_str(if success { "ok\n" } else { "error\n" });
            expected.push_str(&format!("{state}\n"));
            dispatches += usize::from(admitted) + 1;
            if admitted { outcomes.push(if success { Some(state) } else { None }); }
            outcomes.push(Some(state));
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let setup = Setup::new();
        let report = runtime.block_on(runner(Duration::from_secs(5), 16384).run(
            &PythonProgram::try_new(code).unwrap(), setup.view, None, CancellationToken::new())).unwrap();
        prop_assert_eq!(report.status(), &ProgramStatus::Completed, "{:?}", operations);
        // The program observes and prints state after EVERY operation, including
        // rejection. The independent model only tracks an integer and outcomes.
        prop_assert_eq!(report.stdout(), expected, "{:?}", operations);
        prop_assert_eq!(report.dispatches().len(), dispatches);
        for (index, (dispatch, outcome)) in report.dispatches().iter().zip(outcomes).enumerate() {
            match outcome {
                Some(value) => prop_assert_eq!(dispatch.result().unwrap().value.as_ref(), Some(&json!(value)), "dispatch {}", index),
                None => prop_assert!(matches!(dispatch.result(), Err(Error::Invalid(_))), "dispatch {}: {:?}", index, dispatch.result()),
            }
        }
        prop_assert_eq!(setup.counter.0.load(Ordering::SeqCst), state);
    }
}

fn typescript_runner(journal: Arc<Journal>) -> TypeScriptProcess {
    TypeScriptProcess::try_new_with_journal(
        std::env::var_os("KIRIN_TEST_NODE")
            .expect("KIRIN_TEST_NODE required")
            .into(),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(20),
            output_bytes: 8192,
            calls: 8,
            parallel: 2,
            queue_capacity: 4,
        })
        .unwrap(),
        journal,
    )
    .unwrap()
}
#[tokio::test]
async fn typescript_promise_all_overlaps_bodies_and_commits_in_order() {
    let setup = Setup::new();
    let (gate, mut events) = Gate::new();
    let _registered = register_gate(&setup, gate.clone());
    let process = TypeScriptProcess::try_new(
        std::env::var_os("KIRIN_TEST_NODE")
            .expect("KIRIN_TEST_NODE required")
            .into(),
        ProgramLimits::try_new(ProgramLimitsData {
            timeout: Duration::from_secs(20),
            output_bytes: 8192,
            calls: 8,
            parallel: 3,
            queue_capacity: 3,
        })
        .unwrap(),
    )
    .unwrap();
    let view = setup.view.clone();
    let task = tokio::spawn(async move {
        process
            .run(
                &TypeScriptProgram::try_new(
                    "return await Promise.all([0,1,2].map(delta => tools.slow({delta})));".into(),
                )
                .unwrap(),
                view,
                None,
                CancellationToken::new(),
            )
            .await
            .unwrap()
    });
    // All bodies must start before any is released; a serial binding deadlocks here.
    for n in 0..3 {
        event(&mut events, &format!("body:{n}")).await;
    }
    for n in (0..3).rev() {
        gate.body[n].notify_one();
        event(&mut events, &format!("done:{n}")).await;
    }
    for n in 0..3 {
        event(&mut events, &format!("post:{n}")).await;
        assert!(!task.is_finished());
        gate.post[n].notify_one();
    }
    let report = task.await.unwrap();
    assert_eq!(report.status(), &ProgramStatus::Completed);
    assert_eq!(report.returned_value(), Some(&json!([0, 1, 2])));
    for (index, dispatch) in report.dispatches().iter().enumerate() {
        assert_eq!(dispatch.call().arguments["delta"], json!(index));
        assert_eq!(dispatch.result().unwrap().value, Some(json!(index)));
    }
    assert_eq!(report.dispatches().len(), 3);
    setup.owner.dispose().await.unwrap();
}
#[tokio::test]
async fn typescript_cancellation_waits_for_native_cleanup_post_policy_and_journal() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let setup = Setup::new();
        let (gate, mut events) = Gate::new();
        let _registered = register_gate(&setup, gate.clone());
        let (journal, mut entered) = journal(false, false);
        let process = typescript_runner(journal.clone());
        let view = setup.view.clone();
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let task = tokio::spawn(async move {
            process
                .run(
                    &TypeScriptProgram::try_new("return await tools.slow({delta:0});".into())
                        .unwrap(),
                    view,
                    None,
                    token,
                )
                .await
                .unwrap()
        });
        event(&mut events, "body:0").await;
        cancel.cancel();
        event(&mut events, "cleanup:0").await;
        assert!(!task.is_finished());
        gate.cleanup.notify_one();
        event(&mut events, "done:0").await;
        // Cancellation still waits for the post-policy lane and durable observation.
        event(&mut events, "post:0").await;
        assert!(!task.is_finished());
        gate.post[0].notify_one();
        assert_eq!(entered.recv().await, Some(1));
        assert!(!task.is_finished());
        journal.log.gate.add_permits(8);
        let report = task.await.unwrap();
        assert_eq!(report.status(), &ProgramStatus::Cancelled);
        assert!(report.returned_value().is_none());
        assert_eq!(*journal.log.starts.lock().unwrap(), vec![1]);
        assert_eq!(*journal.log.records.lock().unwrap(), vec![1]);
        assert_eq!(
            *journal.log.finishes.lock().unwrap(),
            vec![(ProgramJournalStatus::Cancelled, 1)]
        );
        setup.owner.dispose().await.unwrap();
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn typescript_journal_finish_failure_withholds_returned_value() {
    let setup = Setup::new();
    let (journal, _entered) = journal(false, false);
    journal.log.gate.add_permits(8);
    journal.log.fail_finish.store(true, Ordering::SeqCst);
    let report = typescript_runner(journal)
        .run(
            &TypeScriptProgram::try_new("return await tools.counter({delta:2});".into()).unwrap(),
            setup.view.clone(),
            None,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        report.status(),
        &ProgramStatus::Failed("program dispatch journal failed".into())
    );
    assert!(report.returned_value().is_none());
    assert_eq!(setup.counter.0.load(Ordering::SeqCst), 2);
    assert_eq!(report.dispatches().len(), 1);
    setup.owner.dispose().await.unwrap();
}
