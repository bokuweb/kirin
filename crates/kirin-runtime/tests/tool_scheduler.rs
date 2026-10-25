use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

type Events = Arc<Mutex<Vec<String>>>;
struct Probe {
    events: Events,
    runs: Mutex<Vec<ToolRunContext>>,
    body: Vec<Arc<Notify>>,
    post: Vec<Arc<Notify>>,
    entered: mpsc::UnboundedSender<String>,
}
impl Probe {
    fn record(&self, stage: &str, call: &ToolCall) {
        let event = format!("{stage}:{}", call.id);
        self.events.lock().unwrap().push(event.clone());
        self.entered.send(event).unwrap();
    }
    fn index(call: &ToolCall) -> usize {
        call.arguments["n"].as_u64().unwrap() as usize
    }
}
#[async_trait]
impl ToolValueExecutor for Probe {
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        run: &ToolRunContext,
    ) -> Result<Value> {
        self.runs.lock().unwrap().push(run.clone());
        if call.arguments["context"] == true {
            run.defer_context(ToolContext::try_new(ToolContextData {
                id: format!("context-{}", call.id),
                content: vec![json!({"type":"text","text":"accepted work"})],
                source: json!({"kind":"test"}),
            })?)?;
        }
        self.execute(call, cancel).await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<Value> {
        self.record("body", call);
        tokio::select! {
            _ = self.body[Self::index(call)].notified() => (),
            _ = cancel.cancelled() => self.record("cleanup", call),
        }
        self.record("done", call);
        Ok(json!(7))
    }
}
#[async_trait]
impl ToolPrePolicy for Probe {
    async fn decide(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        self.record("pre", call);
        next.run().await
    }
}
#[async_trait]
impl ToolPostPolicy for Probe {
    async fn decide(
        &self,
        call: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        self.record("post", call);
        self.post[Self::index(call)].notified().await;
        self.record("committed", call);
        next.run().await
    }
}
impl ToolOutput for Probe {
    fn render(&self, _: &Value, _: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(vec![json!({"type":"text","text":"7"})], None, None)
    }
}
fn spec() -> ToolSpec {
    let mut data = ToolSpec::try_read(
        "probe",
        json!({"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}}),
    )
    .unwrap()
    .into_data();
    data.output_schema = Some(json!({"type":"integer"}));
    ToolSpec::try_new(data).unwrap()
}
fn call(n: usize) -> ToolCall {
    ToolCall::try_call(&n.to_string(), "probe", json!({"n":n})).unwrap()
}
fn reference_events(mode: &str) -> Vec<String> {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_scheduler.json")).unwrap();
    fixture["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["mode"] == mode)
        .unwrap()["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event.as_str().unwrap().to_owned())
        .collect()
}
struct Setup {
    _runtime: ScopedRuntime,
    owner: RuntimeScope,
    registry: ScopedToolRegistry,
    view: ScopedToolbox,
    probe: Arc<Probe>,
    received: mpsc::UnboundedReceiver<String>,
}
impl Setup {
    fn new() -> Self {
        let runtime = ScopedRuntime::try_new(16, 16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let (entered, received) = mpsc::unbounded_channel();
        let probe = Arc::new(Probe {
            events: Events::default(),
            runs: Mutex::default(),
            entered,
            body: (0..8).map(|_| Arc::new(Notify::new())).collect(),
            post: (0..8).map(|_| Arc::new(Notify::new())).collect(),
        });
        owner.before_tools(&registry, probe.clone()).unwrap();
        owner.after_tools(&registry, probe.clone()).unwrap();
        let view = registry.view(&owner).unwrap();
        Self {
            _runtime: runtime,
            owner,
            registry,
            view,
            probe,
            received,
        }
    }
    fn register(&self, classifier: Arc<dyn ToolConcurrency>) -> ScopeRegistration {
        self.owner
            .register_value_tool_with_concurrency(
                &self.registry,
                NativeTool::try_new(spec(), self.probe.clone(), self.probe.clone()).unwrap(),
                classifier,
            )
            .unwrap()
    }
    async fn until(&mut self, expected: &str) {
        loop {
            if self.received.recv().await.as_deref() == Some(expected) {
                break;
            }
        }
    }
    fn events(&self) -> Vec<String> {
        self.probe.events.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn settled_body_releases_pool_slot_before_ordered_commit_and_dropped_ticket_still_drains() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 2, 8, CancellationToken::new()).unwrap();
        let first = queue.submit(call(0)).await.unwrap();
        let second = queue.submit(call(1)).await.unwrap();
        let third = queue.submit(call(2)).await.unwrap();
        let driver = tokio::spawn(driver.run());
        s.until("body:1").await;
        assert!(!s.events().contains(&"pre:2".into()));
        s.probe.body[1].notify_one();
        s.until("body:2").await;
        assert!(!s.events().iter().any(|event| event.starts_with("post:")));
        drop(third);
        s.probe.body[2].notify_one();
        s.until("done:2").await;
        s.probe.body[0].notify_one();
        for n in 0..3 {
            s.until(&format!("post:{n}")).await;
            s.probe.post[n].notify_one();
        }
        first.result().await.unwrap();
        second.result().await.unwrap();
        drop(queue);
        driver.await.unwrap().unwrap();
        assert!(s.events().contains(&"committed:2".into()));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nested_queue_preserves_identity_and_cancellation_direction_and_drains_children() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for cancel_parent in [false, true] {
            let mut s = Setup::new();
            s.register(Arc::new(|_: &ToolCall| true));
            s.probe.body[7].notify_one();
            s.probe.post[7].notify_one();
            s.view
                .execute(&call(7), CancellationToken::new())
                .await
                .unwrap();
            let parent = s.probe.runs.lock().unwrap()[0].clone();
            let (driver, queue) =
                ToolScheduleDriver::try_nested(s.view.clone(), &parent, 1, 2).unwrap();
            let first = queue.submit_checked(spec(), call(0)).await.unwrap();
            let pending = queue.submit(call(1)).await.unwrap();
            let driver = tokio::spawn(driver.run());
            s.until("body:0").await;
            let child = s.probe.runs.lock().unwrap()[1].clone();
            assert_eq!(child.execution().root_call_id(), "7");
            assert_eq!(child.execution().parent(), Some(parent.execution().token()));
            assert_ne!(child.execution().token(), parent.execution().token());
            if cancel_parent {
                parent.cancellation().cancel();
            } else {
                queue.cancel();
            }
            s.until("post:0").await;
            assert_eq!(parent.cancellation().is_cancelled(), cancel_parent);
            assert!(child.cancellation().is_cancelled());
            assert!(!driver.is_finished());
            assert!(matches!(pending.result().await, Err(Error::Cancelled)));
            s.probe.post[0].notify_one();
            assert!(matches!(first.result().await, Err(Error::Cancelled)));
            driver.await.unwrap().unwrap();
            assert_eq!(s.probe.runs.lock().unwrap().len(), 2);
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn parallel_bodies_settle_out_of_order_but_commit_in_submission_order() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 2, 8, CancellationToken::new()).unwrap();
        let driver = tokio::spawn(driver.run());
        let first = queue.submit(call(0)).await.unwrap();
        s.until("body:0").await;
        let second = queue.submit(call(1)).await.unwrap();
        s.until("body:1").await;
        s.probe.body[1].notify_one();
        s.until("done:1").await;
        assert!(!s.events().iter().any(|e| e.starts_with("post:")));
        s.probe.body[0].notify_one();
        s.until("post:0").await;
        assert!(!s.events().contains(&"post:1".into()));
        s.probe.post[0].notify_one();
        assert_eq!(first.result().await.unwrap().value, Some(json!(7)));
        s.until("post:1").await;
        s.probe.post[1].notify_one();
        assert_eq!(second.result().await.unwrap().value, Some(json!(7)));
        drop(queue);
        driver.await.unwrap().unwrap();
        assert_eq!(s.events(), reference_events("parallel"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn exclusive_barrier_includes_post_policy_and_reclassifies_queued_calls() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        let original = s.register(Arc::new(|call: &ToolCall| call.arguments["n"] != 0));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 2, 8, CancellationToken::new()).unwrap();
        let first = queue.submit(call(0)).await.unwrap();
        let second = queue.submit(call(1)).await.unwrap();
        let third = queue.submit(call(2)).await.unwrap();
        let driver = tokio::spawn(driver.run());
        s.until("body:0").await;
        original.dispose().unwrap();
        s.register(Arc::new(|call: &ToolCall| call.arguments["n"] != 1));
        s.probe.body[0].notify_one();
        s.until("post:0").await;
        s.probe.post[0].notify_one();
        first.result().await.unwrap();
        s.until("body:1").await;
        s.probe.body[1].notify_one();
        s.until("post:1").await;
        assert!(!s.events().contains(&"pre:2".into()));
        s.probe.post[1].notify_one();
        second.result().await.unwrap();
        s.until("body:2").await;
        s.probe.body[2].notify_one();
        s.probe.post[2].notify_one();
        third.result().await.unwrap();
        drop(queue);
        driver.await.unwrap().unwrap();
        assert_eq!(s.events(), reference_events("exclusive"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancellation_abandons_pending_calls_and_waits_for_body_and_commit_cleanup() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let cancel = CancellationToken::new();
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 1, 2, cancel.clone()).unwrap();
        let first = queue.submit(call(0)).await.unwrap();
        let second = queue.submit(call(1)).await.unwrap();
        let driver = tokio::spawn(driver.run());
        s.until("body:0").await;
        cancel.cancel();
        s.until("post:0").await;
        assert!(!driver.is_finished());
        assert!(matches!(second.result().await, Err(Error::Cancelled)));
        assert!(!s.events().contains(&"pre:1".into()));
        s.probe.post[0].notify_one();
        assert!(matches!(first.result().await, Err(Error::Cancelled)));
        driver.await.unwrap().unwrap();
        assert_eq!(s.events(), reference_events("cancel"));
        assert!(matches!(queue.submit(call(2)).await, Err(Error::Cancelled)));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bounded_admission_applies_backpressure_until_commit_and_wakes_on_cancel() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 1, 1, CancellationToken::new()).unwrap();
        let first = queue.submit(call(0)).await.unwrap();
        let driver = tokio::spawn(driver.run());
        s.until("body:0").await;
        let second_queue = queue.clone();
        let second = tokio::spawn(async move { second_queue.submit(call(1)).await });
        s.probe.body[0].notify_one();
        s.until("post:0").await;
        assert!(!second.is_finished());
        s.probe.post[0].notify_one();
        first.result().await.unwrap();
        let second = second.await.unwrap().unwrap();
        s.until("body:1").await;
        let third_queue = queue.clone();
        let mut third = Box::pin(third_queue.submit(call(2)));
        assert!(futures::poll!(&mut third).is_pending());
        queue.cancel();
        assert!(matches!(third.await, Err(Error::Cancelled)));
        s.until("post:1").await;
        s.probe.post[1].notify_one();
        assert!(matches!(second.result().await, Err(Error::Cancelled)));
        driver.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[test]
fn scheduling_requires_valid_limits_and_explicit_trusted_concurrency() {
    let s = Setup::new();
    for (parallel, capacity) in [(0, 1), (33, 64), (1, 0), (2, 1), (1, 4097)] {
        assert!(
            ToolScheduleDriver::try_new(
                s.view.clone(),
                parallel,
                capacity,
                CancellationToken::new()
            )
            .is_err()
        );
    }
    assert_eq!(
        s.view.execution_mode(&call(0)),
        ToolExecutionMode::Exclusive
    );
    let receipt = s.register(Arc::new(|_: &ToolCall| true));
    assert_eq!(s.view.execution_mode(&call(0)), ToolExecutionMode::Parallel);
    receipt.dispose().unwrap();
    let receipt = s.register(Arc::new(|_: &ToolCall| -> bool { panic!("PRIVATE") }));
    assert_eq!(
        s.view.execution_mode(&call(0)),
        ToolExecutionMode::Exclusive
    );
    receipt.dispose().unwrap();
    s.owner
        .register_value_tool(
            &s.registry,
            NativeTool::try_new(spec(), s.probe.clone(), s.probe.clone()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        s.view.execution_mode(&call(0)),
        ToolExecutionMode::Exclusive
    );
}

#[tokio::test]
async fn classification_and_admission_use_the_same_registration_snapshot() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        let (classified, wait) = std::sync::mpsc::channel();
        let replaced = Arc::new(std::sync::Barrier::new(2));
        let observed = replaced.clone();
        let receipt = s.register(Arc::new(move |call: &ToolCall| {
            if call.arguments["n"] == 1 {
                classified.send(()).unwrap();
                observed.wait();
            }
            true
        }));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 2, 8, CancellationToken::new()).unwrap();
        let first = queue.submit(call(0)).await.unwrap();
        let driver = tokio::spawn(driver.run());
        s.until("body:0").await;
        let owner = s.owner.clone();
        let registry = s.registry.clone();
        let probe = s.probe.clone();
        let replacing = std::thread::spawn(move || {
            wait.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            receipt.dispose().unwrap();
            let mut data = spec().into_data();
            data.description = "replacement-exclusive".into();
            owner
                .register_value_tool(
                    &registry,
                    NativeTool::try_new(ToolSpec::try_new(data).unwrap(), probe.clone(), probe)
                        .unwrap(),
                )
                .unwrap();
            replaced.wait();
        });
        let second = queue.submit(call(1)).await.unwrap();
        s.until("body:1").await;
        replacing.join().unwrap();
        assert_ne!(
            s.probe.runs.lock().unwrap()[1]
                .execution()
                .definition()
                .unwrap()
                .description,
            "replacement-exclusive"
        );
        for n in 0..2 {
            s.probe.body[n].notify_one();
            s.probe.post[n].notify_one();
        }
        first.result().await.unwrap();
        second.result().await.unwrap();
        drop(queue);
        driver.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn host_settlement_survives_late_cancel_while_ordinary_results_remain_cancelled() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for observe in [false, true] {
            let mut s = Setup::new();
            s.register(Arc::new(|_: &ToolCall| true));
            let (driver, queue) =
                ToolScheduleDriver::try_new(s.view.clone(), 1, 1, CancellationToken::new())
                    .unwrap();
            let ticket = queue.submit(call(0)).await.unwrap();
            let driver = tokio::spawn(driver.run());
            s.until("body:0").await;
            s.probe.body[0].notify_one();
            s.until("post:0").await;
            s.probe.post[0].notify_one();
            // A new admission proves the first result committed and released capacity.
            let next = queue.submit(call(1)).await.unwrap();
            s.probe.post[1].notify_one();
            queue.cancel();
            drop(queue);
            if observe {
                let result = ticket.settled_result().await.unwrap();
                assert_eq!(result.value, Some(json!(7)));
            } else {
                assert!(matches!(ticket.result().await, Err(Error::Cancelled)));
            }
            drop(next);
            driver.await.unwrap().unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn host_settlement_preserves_cancelled_context_after_ordered_cleanup() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 1, 2, CancellationToken::new()).unwrap();
        let request = ToolCall::try_call("0", "probe", json!({"n":0,"context":true})).unwrap();
        let ticket = queue.submit(request).await.unwrap();
        let pending = queue.submit(call(1)).await.unwrap();
        let driver = tokio::spawn(driver.run());
        s.until("body:0").await;
        queue.cancel();
        s.until("post:0").await;
        assert!(!driver.is_finished());
        assert!(matches!(
            pending.settled_result().await,
            Err(Error::Cancelled)
        ));
        s.probe.post[0].notify_one();
        let result = ticket.settled_result().await.unwrap();
        assert!(result.is_error && result.value.is_none() && !result.concludes_turn);
        assert_eq!(result.additional_contexts.len(), 1);
        assert_eq!(result.additional_contexts[0].id, "context-0");
        driver.await.unwrap().unwrap();
        assert_eq!(s.events(), reference_events("cancel"));
    })
    .await
    .unwrap();
}

struct StartHook {
    probe: Arc<Probe>,
    index: usize,
    gate: Arc<Notify>,
    failure: u8,
}
#[async_trait]
impl ToolScheduleStart for StartHook {
    async fn before_prepare(&self) -> Result<()> {
        self.probe.record("start", &call(self.index));
        self.gate.notified().await;
        match self.failure {
            1 => Err(Error::Adapter("PRIVATE START ERROR".into())),
            2 => panic!("PRIVATE START PANIC"),
            _ => Ok(()),
        }
    }
}
#[tokio::test]
async fn start_hooks_run_in_order_before_pre_policy_without_overlapping() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 2, 8, CancellationToken::new()).unwrap();
        let gates: Vec<_> = (0..2).map(|_| Arc::new(Notify::new())).collect();
        let mut tickets = vec![];
        for (n, gate) in gates.iter().enumerate() {
            tickets.push(
                queue
                    .submit_checked_with_start(
                        spec(),
                        call(n),
                        Arc::new(StartHook {
                            probe: s.probe.clone(),
                            index: n,
                            gate: gate.clone(),
                            failure: 0,
                        }),
                    )
                    .await
                    .unwrap(),
            );
        }
        drop(queue);
        let driver = tokio::spawn(driver.run());
        s.until("start:0").await;
        assert_eq!(s.events(), vec!["start:0"]);
        gates[0].notify_one();
        s.until("start:1").await;
        assert_eq!(s.events(), vec!["start:0", "pre:0", "body:0", "start:1"]);
        gates[1].notify_one();
        s.until("body:1").await;
        for n in 0..2 {
            s.probe.body[n].notify_one();
            s.probe.post[n].notify_one();
        }
        for ticket in tickets {
            ticket.settled_result().await.unwrap();
        }
        driver.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn start_hooks_drain_on_cancel_and_never_record_abandoned_queue_entries() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 2, 8, CancellationToken::new()).unwrap();
        let gate = Arc::new(Notify::new());
        let mut tickets = vec![];
        for n in 0..2 {
            tickets.push(
                queue
                    .submit_checked_with_start(
                        spec(),
                        call(n),
                        Arc::new(StartHook {
                            probe: s.probe.clone(),
                            index: n,
                            gate: gate.clone(),
                            failure: 0,
                        }),
                    )
                    .await
                    .unwrap(),
            );
        }
        let driver = tokio::spawn(driver.run());
        s.until("start:0").await;
        queue.cancel();
        tokio::task::yield_now().await;
        assert!(!driver.is_finished());
        gate.notify_one();
        for ticket in tickets {
            assert!(matches!(
                ticket.settled_result().await,
                Err(Error::Cancelled)
            ));
        }
        driver.await.unwrap().unwrap();
        assert_eq!(s.events(), vec!["start:0"]);
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn start_hooks_fail_closed_and_contain_private_errors_and_panics() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for failure in [1,2] {
            let mut s=Setup::new();
            s.register(Arc::new(|_: &ToolCall| true));
            let (driver,queue)=ToolScheduleDriver::try_new(s.view.clone(),2,8,CancellationToken::new()).unwrap();
            let gate=Arc::new(Notify::new());
            let first=queue.submit_checked_with_start(spec(),call(0),Arc::new(StartHook {probe:s.probe.clone(),index:0,gate:gate.clone(),failure})).await.unwrap();
            let second=queue.submit_checked_with_start(spec(),call(1),Arc::new(StartHook {probe:s.probe.clone(),index:1,gate:gate.clone(),failure:0})).await.unwrap();
            let driver=tokio::spawn(driver.run());
            s.until("start:0").await;
            gate.notify_one();
            assert!(matches!(first.settled_result().await,Err(Error::Adapter(ref text)) if text=="tool start observation failed"));
            assert!(matches!(second.settled_result().await,Err(Error::Cancelled)));
            driver.await.unwrap().unwrap();
            assert_eq!(s.events(),vec!["start:0"]);
        }
    }).await.unwrap();
}

struct CommitHook {
    probe: Arc<Probe>,
    gate: Arc<Notify>,
    failure: u8,
}
#[async_trait]
impl ToolScheduleStart for CommitHook {
    async fn before_prepare(&self) -> Result<()> {
        Ok(())
    }
}
impl ToolScheduleCommit for CommitHook {
    fn after_settlement(
        &self,
        call: &ToolCall,
        result: &Result<ToolResult>,
    ) -> futures::future::BoxFuture<'static, Result<()>> {
        assert!(result.is_ok());
        if self.failure == 3 {
            panic!("PRIVATE SNAPSHOT PANIC");
        }
        let (probe, gate, call, failure) = (
            self.probe.clone(),
            self.gate.clone(),
            call.clone(),
            self.failure,
        );
        Box::pin(async move {
            probe.record("observe", &call);
            gate.notified().await;
            match failure {
                1 => Err(Error::Adapter("PRIVATE COMMIT ERROR".into())),
                2 => panic!("PRIVATE COMMIT PANIC"),
                _ => Ok(()),
            }
        })
    }
}
#[tokio::test]
async fn commit_observers_publish_before_wait_and_block_queued_admission_on_cancel() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for drop_ticket in [false, true] {
            let mut s = Setup::new();
            s.register(Arc::new(|_: &ToolCall| false));
            let (driver, queue) =
                ToolScheduleDriver::try_new(s.view.clone(), 1, 2, CancellationToken::new())
                    .unwrap();
            let hook = Arc::new(CommitHook {
                probe: s.probe.clone(),
                gate: Arc::new(Notify::new()),
                failure: 0,
            });
            let first = queue
                .submit_checked_with_observers(spec(), call(0), hook.clone(), hook.clone())
                .await
                .unwrap();
            let second = queue.submit(call(1)).await.unwrap();
            let driver = tokio::spawn(driver.run());
            s.until("body:0").await;
            s.probe.body[0].notify_one();
            s.probe.post[0].notify_one();
            s.until("observe:0").await;
            if drop_ticket {
                drop(first);
            } else {
                first.settled_result().await.unwrap();
            }
            assert!(!s.events().contains(&"pre:1".into()));
            queue.cancel();
            tokio::task::yield_now().await;
            assert!(!driver.is_finished());
            hook.gate.notify_one();
            assert!(matches!(
                second.settled_result().await,
                Err(Error::Cancelled)
            ));
            driver.await.unwrap().unwrap();
            assert!(!s.events().contains(&"pre:1".into()));
        }
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn commit_observer_failures_preserve_published_results_and_drain_with_generic_errors() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        for failure in [1, 2, 3] {
            let mut s = Setup::new();
            s.register(Arc::new(|_: &ToolCall| false));
            let (driver, queue) = ToolScheduleDriver::try_new(s.view.clone(), 1, 2, CancellationToken::new()).unwrap();
            let hook = Arc::new(CommitHook { probe: s.probe.clone(), gate: Arc::new(Notify::new()), failure });
            let first = queue.submit_checked_with_observers(spec(), call(0), hook.clone(), hook.clone()).await.unwrap();
            let second = queue.submit(call(1)).await.unwrap();
            let driver = tokio::spawn(driver.run());
            s.until("body:0").await;
            s.probe.body[0].notify_one();
            s.probe.post[0].notify_one();
            first.settled_result().await.unwrap();
            hook.gate.notify_one();
            assert!(matches!(second.settled_result().await, Err(Error::Cancelled)));
            assert!(matches!(driver.await.unwrap(), Err(Error::Adapter(ref text)) if text == "tool commit observation failed"));
            assert!(!s.events().contains(&"pre:1".into()));
        }
    }).await.unwrap();
}

#[tokio::test]
async fn slow_commit_observation_blocks_later_commits_while_admitted_bodies_can_settle() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut s = Setup::new();
        s.register(Arc::new(|_: &ToolCall| true));
        let (driver, queue) =
            ToolScheduleDriver::try_new(s.view.clone(), 2, 3, CancellationToken::new()).unwrap();
        let hook = Arc::new(CommitHook {
            probe: s.probe.clone(),
            gate: Arc::new(Notify::new()),
            failure: 0,
        });
        let first = queue
            .submit_checked_with_observers(spec(), call(0), hook.clone(), hook.clone())
            .await
            .unwrap();
        let second = queue.submit(call(1)).await.unwrap();
        let third = queue.submit(call(2)).await.unwrap();
        let driver = tokio::spawn(driver.run());
        s.until("body:1").await;
        s.probe.body[0].notify_one();
        s.probe.post[0].notify_one();
        s.until("observe:0").await;
        first.settled_result().await.unwrap();
        s.probe.body[1].notify_one();
        s.until("done:1").await;
        assert!(!s.events().contains(&"pre:2".into()));
        assert!(!s.events().contains(&"post:1".into()));
        queue.cancel();
        hook.gate.notify_one();
        s.until("post:1").await;
        s.probe.post[1].notify_one();
        assert!(matches!(
            second.settled_result().await,
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            third.settled_result().await,
            Err(Error::Cancelled)
        ));
        driver.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}
