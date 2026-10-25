use async_trait::async_trait;
use kirin_core::*;
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Capture(Mutex<Vec<ToolRunContext>>);
#[async_trait]
impl ToolValueExecutor for Capture {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        panic!("context required")
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        self.0.lock().unwrap().push(context.clone());
        Ok(json!(7))
    }
}
impl ToolOutput for Capture {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )
    }
}
fn spec() -> ToolSpec {
    named_spec("probe")
}
fn named_spec(name: &str) -> ToolSpec {
    let mut data = ToolSpec::try_read(
        name,
        json!({"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}}),
    )
    .unwrap()
    .into_data();
    data.output_schema = Some(json!({"type":"integer"}));
    ToolSpec::try_new(data).unwrap()
}
fn call(id: &str) -> ToolCall {
    ToolCall::try_call(id, "probe", json!({"n":1})).unwrap()
}

#[tokio::test]
async fn nested_calls_keep_root_and_immediate_parent_even_with_replayed_ids() {
    let runtime = ScopedRuntime::try_new(16, 16).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
        .unwrap();
    let registry = runtime.try_tool_registry(16).unwrap();
    let captured = Arc::new(Capture::default());
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(spec(), captured.clone(), captured.clone()).unwrap(),
        )
        .unwrap();
    let view = registry.view(&owner).unwrap();
    view.execute(&call("root"), CancellationToken::new())
        .await
        .unwrap();
    let root = captured.0.lock().unwrap()[0].clone();
    assert_eq!(root.execution().root_call_id(), "root");
    assert_eq!(root.execution().parent(), None);
    view.execute_nested(&root, &call("reused")).await.unwrap();
    let child = captured.0.lock().unwrap()[1].clone();
    view.execute_nested_checked(&child, &spec(), &call("reused"))
        .await
        .unwrap();
    let grandchild = captured.0.lock().unwrap()[2].clone();
    for context in [&child, &grandchild] {
        assert_eq!(context.execution().root_call_id(), "root");
        assert_eq!(context.execution().call().id, "reused");
        assert_ne!(context.execution().token(), root.execution().token());
        assert!(matches!(context.conclude_turn(), Err(Error::Invalid(_))));
    }
    assert_eq!(child.execution().parent(), Some(root.execution().token()));
    assert_eq!(
        grandchild.execution().parent(),
        Some(child.execution().token())
    );
    assert_ne!(child.execution().token(), grandchild.execution().token());
}

type Seen = Arc<Mutex<Vec<(String, ToolExecution)>>>;
fn observe(seen: &Seen, stage: &str, execution: &ToolExecution) {
    seen.lock().unwrap().push((
        format!("{}:{stage}", execution.call().name),
        execution.clone(),
    ));
}
fn context(id: &str) -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: id.into(),
        content: vec![json!({"type":"text","text":id})],
        source: json!({"kind":"example","form":"notice","summary":id}),
    })
    .unwrap()
}
struct Composite {
    name: &'static str,
    mode: String,
    view: ScopedToolbox,
    root_cancel: CancellationToken,
    seen: Seen,
    retained: Arc<Mutex<Vec<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for Composite {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        panic!("context required")
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        run: &ToolRunContext,
    ) -> Result<Value> {
        observe(&self.seen, "body", run.execution());
        self.retained.lock().unwrap().push(run.clone());
        if self.name == "leaf" {
            run.defer_context(context("leaf"))?;
            if self.mode == "leaf_error" {
                return Err(Error::Adapter("PRIVATE".into()));
            }
            if self.mode == "child_cancel" {
                cancel.cancel();
            }
            if self.mode == "parent_cancel" {
                self.root_cancel.cancel();
            }
            if !matches!(
                self.mode.as_str(),
                "no_conclusion" | "child_cancel" | "parent_cancel"
            ) {
                run.conclude_turn()?;
            }
        } else {
            run.defer_context(context(&format!("{}-before", self.name)))?;
            let name = if self.name == "outer" {
                "middle"
            } else {
                "leaf"
            };
            let call = ToolCall::try_call("reused", name, json!({"n":1}))?;
            let result = self
                .view
                .execute_nested_checked(run, &named_spec(name), &call)
                .await?;
            for item in &result.additional_contexts {
                run.defer_context(item.clone())?;
            }
            run.defer_context(context(&format!("{}-after", self.name)))?;
            if result.concludes_turn {
                run.conclude_turn()?;
            }
            if self.name == "outer" && self.mode == "outer_error" {
                return Err(Error::Adapter("PRIVATE".into()));
            }
        }
        Ok(json!(7))
    }
}
struct Trace {
    seen: Seen,
    mode: String,
}
#[async_trait]
impl ToolPrePolicy for Trace {
    async fn decide(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        next: ToolPreNext<'_>,
    ) -> Result<ToolPreDecision> {
        observe(&self.seen, "pre", next.execution());
        next.run().await
    }
}
impl ToolGuard for Trace {
    fn denial(&self, _: &ToolCall) -> Option<ToolDenial> {
        panic!("context required")
    }
    fn denial_in_context(&self, execution: &ToolExecution) -> Option<ToolDenial> {
        observe(&self.seen, "guard", execution);
        None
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
        observe(&self.seen, "before", next.execution());
        let result = next.run().await;
        observe(&self.seen, "after", next.execution());
        result
    }
}
#[async_trait]
impl ToolPostPolicy for Trace {
    async fn decide(
        &self,
        call: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        observe(&self.seen, "post", next.execution());
        if (self.mode == "middle_block" && call.name == "middle")
            || (self.mode == "outer_block" && call.name == "outer")
        {
            ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})])
        } else {
            next.run().await
        }
    }
}
impl ToolOutput for Trace {
    fn render(&self, args: &Value, value: &Value) -> Result<ToolPresentation> {
        Capture::default().render(args, value)
    }
    fn project_execution(
        &self,
        execution: &ToolExecution,
        _: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        observe(&self.seen, "project", execution);
        Ok(None)
    }
    fn finalize_execution(
        &self,
        execution: &ToolExecution,
        _: &ToolResult,
    ) -> Result<Option<Vec<Value>>> {
        observe(&self.seen, "final", execution);
        Ok(None)
    }
}

#[tokio::test]
async fn pinned_nested_composites_forward_context_and_only_authoritative_conclusions() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/deepseek_nested_tools.json")).unwrap();
    let stages: Vec<String> =
        ["outer", "middle", "leaf"]
            .into_iter()
            .flat_map(|name| ["pre", "guard", "before", "body"].map(|s| format!("{name}:{s}")))
            .chain(["leaf", "middle", "outer"].into_iter().flat_map(|name| {
                ["after", "project", "post", "final"].map(|s| format!("{name}:{s}"))
            }))
            .collect();
    for test in fixture["cases"].as_array().unwrap() {
        let mode = test["mode"].as_str().unwrap();
        let runtime = ScopedRuntime::try_new(32, 32).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 32)
            .unwrap();
        let child = runtime
            .try_scope(SkillLayer::try_new(vec!["child".into()]).unwrap(), 32)
            .unwrap();
        let registry = runtime.try_tool_registry(32).unwrap();
        let view = registry.view(&child).unwrap();
        let seen: Seen = Default::default();
        let retained: Arc<Mutex<Vec<ToolRunContext>>> = Default::default();
        let root_cancel = CancellationToken::new();
        let trace = Arc::new(Trace {
            seen: seen.clone(),
            mode: mode.into(),
        });
        for name in ["outer", "middle", "leaf"] {
            let body = Arc::new(Composite {
                name,
                mode: mode.into(),
                view: view.clone(),
                root_cancel: root_cancel.clone(),
                seen: seen.clone(),
                retained: retained.clone(),
            });
            owner
                .register_value_tool(
                    &registry,
                    NativeTool::try_new(named_spec(name), body, trace.clone()).unwrap(),
                )
                .unwrap();
        }
        owner.before_tools(&registry, trace.clone()).unwrap();
        owner.guard_tools(&registry, trace.clone()).unwrap();
        owner.wrap_tools(&registry, trace.clone()).unwrap();
        owner.after_tools(&registry, trace).unwrap();
        let result = view
            .execute(
                &ToolCall::try_call("root", "outer", json!({"n":1})).unwrap(),
                root_cancel.clone(),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, test["error"].as_bool().unwrap(), "{mode}");
        assert_eq!(
            result.concludes_turn,
            test["concludes"].as_bool().unwrap(),
            "{mode}"
        );
        assert_eq!(
            serde_json::to_value(
                result
                    .additional_contexts
                    .iter()
                    .map(|c| &c.id)
                    .collect::<Vec<_>>()
            )
            .unwrap(),
            test.get("contexts").unwrap_or(&fixture["contexts"]).clone(),
            "{mode}"
        );
        assert_eq!(
            root_cancel.is_cancelled(),
            mode == "parent_cancel",
            "{mode}"
        );
        {
            let bodies = retained.lock().unwrap();
            let seen = seen.lock().unwrap();
            assert_eq!(
                seen.iter().map(|(stage, _)| stage).collect::<Vec<_>>(),
                stages.iter().collect::<Vec<_>>(),
                "{mode}"
            );
            for (_, execution) in seen.iter() {
                let index = match execution.call().name.as_str() {
                    "outer" => 0,
                    "middle" => 1,
                    "leaf" => 2,
                    _ => unreachable!(),
                };
                assert_eq!(execution.token(), bodies[index].execution().token());
                assert_eq!(
                    execution.parent(),
                    index.checked_sub(1).map(|i| bodies[i].execution().token())
                );
                assert_eq!(execution.root_call_id(), "root");
                assert_eq!(
                    execution.call().id,
                    if index == 0 { "root" } else { "reused" }
                );
                assert_eq!(
                    execution.scope().unwrap().components(),
                    &["child".to_string()]
                );
                assert_eq!(
                    execution.definition(),
                    Some(&named_spec(&execution.call().name))
                );
            }
            for body in bodies.iter() {
                assert!(body.defer_context(context("late")).is_err());
            }
        }
        // Break the host-held view/body ownership cycle through the public API.
        owner.dispose().await.unwrap();
    }
}

struct NestedCancellation {
    view: ScopedToolbox,
    entered: Arc<tokio::sync::Notify>,
    cancelled: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    retained: Arc<Mutex<Vec<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for NestedCancellation {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        run: &ToolRunContext,
    ) -> Result<Value> {
        self.retained.lock().unwrap().push(run.clone());
        if call.name == "outer" {
            let result = self
                .view
                .execute_nested(run, &ToolCall::try_call("child", "leaf", json!({"n":1}))?)
                .await?;
            assert!(result.is_error);
            for item in &result.additional_contexts {
                run.defer_context(item.clone())?;
            }
        } else {
            self.entered.notify_one();
            run.cancellation().cancelled().await;
            self.cancelled.notify_one();
            self.release.notified().await;
            run.defer_context(context("cleanup"))?;
        }
        Ok(json!(7))
    }
}
struct Deadline(CancellationToken);
#[async_trait]
impl ToolMiddleware for Deadline {
    async fn execute(
        &self,
        call: &ToolCall,
        _: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        if call.name == "outer" {
            next.run_with_cancellation(self.0.clone()).await
        } else {
            next.run().await
        }
    }
}

#[tokio::test]
async fn nested_bodies_inherit_fused_cancellation_and_drain_before_settlement() {
    for use_deadline in [false, true] {
        let runtime = ScopedRuntime::try_new(32, 32).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 32)
            .unwrap();
        let registry = runtime.try_tool_registry(32).unwrap();
        let view = registry.view(&owner).unwrap();
        let entered = Arc::new(tokio::sync::Notify::new());
        let cancelled = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let retained: Arc<Mutex<Vec<ToolRunContext>>> = Default::default();
        let body = Arc::new(NestedCancellation {
            view: view.clone(),
            entered: entered.clone(),
            cancelled: cancelled.clone(),
            release: release.clone(),
            retained: retained.clone(),
        });
        let output = Arc::new(Capture::default());
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(named_spec("outer"), body.clone(), output.clone()).unwrap(),
            )
            .unwrap();
        let leaf = owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(named_spec("leaf"), body, output).unwrap(),
            )
            .unwrap();
        let deadline = CancellationToken::new();
        owner
            .wrap_tools(&registry, Arc::new(Deadline(deadline.clone())))
            .unwrap();
        let caller = CancellationToken::new();
        let caller_token = caller.clone();
        let pending = tokio::spawn(async move {
            view.execute(
                &ToolCall::try_call("root", "outer", json!({"n":1})).unwrap(),
                caller_token,
            )
            .await
        });
        entered.notified().await;
        if use_deadline {
            deadline.cancel();
        } else {
            caller.cancel();
        }
        cancelled.notified().await;
        assert!(
            !pending.is_finished(),
            "cancellation must await child cleanup"
        );
        assert_eq!(caller.is_cancelled(), !use_deadline);
        assert!(leaf.dispose().unwrap());
        release.notify_one();
        let result = pending.await.unwrap().unwrap();
        assert!(result.is_error);
        assert!(!result.concludes_turn);
        assert_eq!(result.additional_contexts, vec![context("cleanup")]);
        {
            let retained = retained.lock().unwrap();
            assert_eq!(retained.len(), 2);
            assert_eq!(
                retained[1].execution().parent(),
                Some(retained[0].execution().token())
            );
            assert_eq!(retained[1].execution().root_call_id(), "root");
            for run in retained.iter() {
                assert!(run.cancellation().is_cancelled());
                assert!(run.defer_context(context("late")).is_err());
            }
        }
        owner.dispose().await.unwrap();
    }
}

#[tokio::test]
async fn a_parent_token_cannot_expose_tools_outside_the_selected_view() {
    let runtime = ScopedRuntime::try_new(32, 32).unwrap();
    let owner = runtime
        .try_scope(SkillLayer::try_new(vec![]).unwrap(), 32)
        .unwrap();
    let child = runtime
        .try_scope(SkillLayer::try_new(vec!["child".into()]).unwrap(), 32)
        .unwrap();
    let registry = runtime.try_tool_registry(32).unwrap();
    let capture = Arc::new(Capture::default());
    owner
        .register_value_tool(
            &registry,
            NativeTool::try_new(spec(), capture.clone(), capture.clone()).unwrap(),
        )
        .unwrap();
    child
        .register_value_tool(
            &registry,
            NativeTool::try_new(named_spec("private"), capture.clone(), capture.clone()).unwrap(),
        )
        .unwrap();
    let global = registry.view(&owner).unwrap();
    let scoped = registry.view(&child).unwrap();
    scoped
        .execute(&call("root"), CancellationToken::new())
        .await
        .unwrap();
    let parent = capture.0.lock().unwrap()[0].clone();
    let private = ToolCall::try_call("child", "private", json!({"n":1})).unwrap();
    let error = global.execute_nested(&parent, &private).await.unwrap_err();
    assert!(matches!(error.tool_cause(), Error::ToolDefinitionChanged));
    assert_eq!(capture.0.lock().unwrap().len(), 1);
    scoped.execute_nested(&parent, &private).await.unwrap();
    assert_eq!(capture.0.lock().unwrap().len(), 2);
}
