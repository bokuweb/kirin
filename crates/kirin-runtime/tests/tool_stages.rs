use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

type Seen = Arc<Mutex<Vec<(String, ToolExecution)>>>;
struct Trace(Seen, String);
impl Trace {
    fn record(&self, stage: &str, execution: &ToolExecution) {
        self.0
            .lock()
            .unwrap()
            .push((stage.into(), execution.clone()));
    }
}
#[async_trait]
impl ToolPrePolicy for Trace {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        self.record("pre", next.execution());
        match self.1.as_str() {
            "pre_denied" => Ok(ToolPreDecision::Deny(ToolDenial::try_new("blocked")?)),
            "pre_failure" => Err(Error::Adapter("PRIVATE".into())),
            _ => next.run().await,
        }
    }
}
#[async_trait]
impl ToolMiddleware for Trace {
    async fn execute(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        self.record("before", next.execution());
        if self.1 == "middleware_failure" {
            return Err(Error::Adapter("PRIVATE".into()));
        }
        let result = next.run().await;
        self.record("after", next.execution());
        result
    }
}
#[async_trait]
impl ToolPostPolicy for Trace {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        self.record("post", next.execution());
        if self.1 == "post_failure" {
            return Err(Error::Adapter("PRIVATE".into()));
        }
        next.run().await
    }
}
#[async_trait]
impl ToolValueExecutor for Trace {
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
        if self.1 == "body_error" {
            return Err(Error::Adapter("PRIVATE".into()));
        }
        Ok(json!(7))
    }
}
impl ToolOutput for Trace {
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
fn spec() -> ToolSpec {
    {
        let mut data = ToolSpec::try_read("probe", json!({"type":"object"}))
            .unwrap()
            .into_data();
        data.output_schema = Some(json!({"type":"integer"}));
        ToolSpec::try_new(data).unwrap()
    }
}
fn call(id: &str) -> ToolCall {
    ToolCall::try_call(id, "probe", json!({})).unwrap()
}
fn stages(seen: &Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .map(|(s, _)| s.clone())
        .collect()
}

#[tokio::test]
async fn captured_stages_are_owned_and_single_use_across_registry_changes() {
    let runtime = ScopedRuntime::try_new(16, 16).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let registry = runtime.try_tool_registry(16).unwrap();
    let seen = Seen::default();
    let trace = Arc::new(Trace(seen.clone(), "success".into()));
    let tool = owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(spec(), trace.clone(), trace.clone()).unwrap(),
        )
        .unwrap();
    owner.before_tools(&registry, trace.clone()).unwrap();
    owner.wrap_tools(&registry, trace.clone()).unwrap();
    owner.after_tools(&registry, trace).unwrap();
    let view = registry.view(&owner).unwrap();
    let prepared = view
        .try_prepare_checked(&spec(), &call("reused"), CancellationToken::new())
        .await
        .unwrap();
    let execution = prepared.execution().clone();
    assert!(prepared.requires_dispatch());
    assert_eq!(stages(&seen), ["pre"]);
    tool.dispose().unwrap();
    owner.dispose().await.unwrap();
    // The admitted call owns its captured definition, policy and output callbacks.
    let dispatched = tokio::spawn(prepared.dispatch()).await.unwrap();
    assert_eq!(dispatched.execution().token(), execution.token());
    assert_eq!(stages(&seen), ["pre", "before", "body", "after"]);
    assert_eq!(dispatched.finish().await.unwrap().value, Some(json!(7)));
    assert_eq!(
        stages(&seen),
        ["pre", "before", "body", "after", "project", "post", "final"]
    );
    for (_, observed) in seen.lock().unwrap().iter() {
        assert_eq!(observed.token(), execution.token());
        assert_eq!(
            observed.definition(),
            Some(&canonical_tool_definition(spec()).unwrap())
        );
    }
}

#[tokio::test]
async fn rejected_preparation_finalizes_without_body_or_post_policy() {
    let runtime = ScopedRuntime::try_new(16, 16).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let registry = runtime.try_tool_registry(16).unwrap();
    let seen = Seen::default();
    let trace = Arc::new(Trace(seen.clone(), "success".into()));
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(spec(), trace.clone(), trace.clone()).unwrap(),
        )
        .unwrap();
    owner.before_tools(&registry, trace.clone()).unwrap();
    owner.after_tools(&registry, trace).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let prepared = registry
        .view(&owner)
        .unwrap()
        .try_prepare_checked(&spec(), &call("cancelled"), cancel)
        .await
        .unwrap();
    assert!(!prepared.requires_dispatch());
    assert!(stages(&seen).is_empty());
    let dispatched = prepared.dispatch().await;
    assert!(stages(&seen).is_empty());
    assert!(matches!(dispatched.finish().await, Err(Error::Cancelled)));
    assert_eq!(stages(&seen), ["final"]);
}

impl ToolGuard for Trace {
    fn denial(&self, _: &ToolCall) -> Option<ToolDenial> {
        unreachable!()
    }
    fn denial_in_context(&self, execution: &ToolExecution) -> Option<ToolDenial> {
        self.record("guard", execution);
        (self.1 == "guard_denied").then(|| ToolDenial::try_new("blocked").unwrap())
    }
}

#[tokio::test]
async fn staged_policy_boundaries_match_the_pinned_runtime_fixture() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_tool_stages.json")).unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(16, 16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let seen = Seen::default();
        let trace = Arc::new(Trace(seen.clone(), case["mode"].as_str().unwrap().into()));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(spec(), trace.clone(), trace.clone()).unwrap(),
            )
            .unwrap();
        owner.before_tools(&registry, trace.clone()).unwrap();
        owner.guard_tools(&registry, trace.clone()).unwrap();
        owner.wrap_tools(&registry, trace.clone()).unwrap();
        owner.after_tools(&registry, trace).unwrap();
        let prepared = registry
            .view(&owner)
            .unwrap()
            .try_prepare(&call("reused"), CancellationToken::new())
            .await
            .unwrap();
        let execution = prepared.execution().clone();
        assert_eq!(
            json!(stages(&seen)),
            case["prepare"],
            "{}:prepare",
            case["mode"]
        );
        let dispatched = prepared.dispatch().await;
        let mut expected = case["prepare"].as_array().unwrap().clone();
        expected.extend(case["dispatch"].as_array().unwrap().clone());
        assert_eq!(
            json!(stages(&seen)),
            json!(expected),
            "{}:dispatch",
            case["mode"]
        );
        assert_eq!(dispatched.execution().token(), execution.token());
        let outcome = dispatched.finish().await;
        assert_eq!(
            outcome.as_ref().is_err() || outcome.as_ref().is_ok_and(|result| result.is_error),
            case["error"].as_bool().unwrap(),
            "{}:outcome",
            case["mode"]
        );
        expected.extend(case["finish"].as_array().unwrap().clone());
        assert_eq!(
            json!(stages(&seen)),
            json!(expected),
            "{}:finish",
            case["mode"]
        );
        for (_, observed) in seen.lock().unwrap().iter() {
            assert_eq!(observed.token(), execution.token());
        }
    }
}

struct ControlledBody {
    trace: Arc<Trace>,
    entered: tokio::sync::mpsc::UnboundedSender<String>,
    release: [Arc<tokio::sync::Notify>; 2],
    retained: Arc<Mutex<Vec<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for ControlledBody {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        self.trace.record("body", context.execution());
        self.retained.lock().unwrap().push(context.clone());
        self.entered.send(call.id.clone()).unwrap();
        let index = usize::from(call.id == "second");
        self.release[index].notified().await;
        context.defer_context(ToolContext::try_new(ToolContextData {
            id: call.id.clone(),
            content: vec![json!({"type":"text","text":call.id})],
            source: json!({"kind":"example","form":"notice","summary":"completed"}),
        })?)?;
        if index == 1 {
            context.conclude_turn()?;
        }
        self.trace.record("body_done", context.execution());
        Ok(json!(7))
    }
}
#[tokio::test]
async fn only_bodies_overlap_and_out_of_order_completion_can_commit_in_order() {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let runtime = ScopedRuntime::try_new(16, 16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let seen = Seen::default();
        let trace = Arc::new(Trace(seen.clone(), "success".into()));
        let (entered, mut received) = tokio::sync::mpsc::unbounded_channel();
        let release = [
            Arc::new(tokio::sync::Notify::new()),
            Arc::new(tokio::sync::Notify::new()),
        ];
        let retained = Arc::new(Mutex::new(vec![]));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    spec(),
                    Arc::new(ControlledBody {
                        trace: trace.clone(),
                        entered,
                        release: release.clone(),
                        retained: retained.clone(),
                    }),
                    trace.clone(),
                )
                .unwrap(),
            )
            .unwrap();
        owner.before_tools(&registry, trace.clone()).unwrap();
        owner.wrap_tools(&registry, trace.clone()).unwrap();
        owner.after_tools(&registry, trace).unwrap();
        let view = registry.view(&owner).unwrap();
        let first = view
            .try_prepare(&call("first"), CancellationToken::new())
            .await
            .unwrap();
        let second = view
            .try_prepare(&call("second"), CancellationToken::new())
            .await
            .unwrap();
        let first = tokio::spawn(first.dispatch());
        assert_eq!(received.recv().await.as_deref(), Some("first"));
        let second = tokio::spawn(second.dispatch());
        assert_eq!(received.recv().await.as_deref(), Some("second"));
        // Both bodies are live; settle the second one first, without committing.
        assert!(!first.is_finished());
        assert!(!second.is_finished());
        release[1].notify_one();
        let second = second.await.unwrap();
        assert!(!first.is_finished());
        let second_context = retained.lock().unwrap()[1].clone();
        assert!(matches!(
            second_context.conclude_turn(),
            Err(Error::Invalid(_))
        ));
        assert!(
            !stages(&seen)
                .iter()
                .any(|s| matches!(s.as_str(), "post" | "project" | "final"))
        );
        release[0].notify_one();
        let first = first.await.unwrap().finish().await.unwrap();
        let second = second.finish().await.unwrap();
        assert_eq!(
            first
                .additional_contexts
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["first"]
        );
        assert_eq!(
            second
                .additional_contexts
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["second"]
        );
        assert!(!first.concludes_turn);
        assert!(second.concludes_turn);
        let observed: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(s, e)| format!("{}:{s}", e.call().id))
            .collect();
        assert_eq!(
            observed,
            [
                "first:pre",
                "second:pre",
                "first:before",
                "first:body",
                "second:before",
                "second:body",
                "second:body_done",
                "second:after",
                "first:body_done",
                "first:after",
                "first:project",
                "first:post",
                "first:final",
                "second:project",
                "second:post",
                "second:final"
            ]
        );
    })
    .await
    .expect("controlled stage interleaving must complete");
}

#[derive(Default)]
struct ParentCapture(Mutex<Option<ToolRunContext>>);
#[async_trait]
impl ToolValueExecutor for ParentCapture {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        *self.0.lock().unwrap() = Some(context.clone());
        Ok(json!(7))
    }
}
#[tokio::test]
async fn staged_children_capture_parent_identity_and_cancel_before_dispatch() {
    let runtime = ScopedRuntime::try_new(16, 16).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let registry = runtime.try_tool_registry(16).unwrap();
    let body = Arc::new(ParentCapture::default());
    let seen = Seen::default();
    let trace = Arc::new(Trace(seen.clone(), "success".into()));
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(spec(), body.clone(), trace.clone()).unwrap(),
        )
        .unwrap();
    owner.after_tools(&registry, trace).unwrap();
    let view = registry.view(&owner).unwrap();
    view.execute(&call("root"), CancellationToken::new())
        .await
        .unwrap();
    let parent = body.0.lock().unwrap().clone().unwrap();
    seen.lock().unwrap().clear();
    let first = view
        .try_prepare_nested(&parent, &call("reused"))
        .await
        .unwrap();
    let second = view
        .try_prepare_nested_checked(&parent, &spec(), &call("reused"))
        .await
        .unwrap();
    for prepared in [&first, &second] {
        assert_eq!(
            prepared.execution().parent(),
            Some(parent.execution().token())
        );
        assert_eq!(prepared.execution().root_call_id(), "root");
    }
    assert_ne!(first.execution().token(), second.execution().token());
    parent.cancellation().cancel();
    for prepared in [first, second] {
        let result = prepared.dispatch().await.finish().await;
        assert!(matches!(
            result.unwrap_err().tool_cause(),
            Error::ToolCancelledBeforeDispatch
        ));
    }
    assert_eq!(
        stages(&seen),
        ["project", "post", "final", "project", "post", "final"]
    );
    assert_eq!(
        body.0.lock().unwrap().as_ref().unwrap().execution().token(),
        parent.execution().token()
    );
}
