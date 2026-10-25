use async_trait::async_trait;
use kirin_core::{
    Error, Result, ToolCall, ToolContext, ToolContextData, ToolResult, ToolResultData, ToolSpec,
    Toolbox,
};
use kirin_runtime::{
    NativeTool, ScopedRuntime, ToolMiddleware, ToolNext, ToolOutput, ToolPostDecision,
    ToolPostNext, ToolPostPolicy, ToolPresentation, ToolRunContext, ToolValueExecutor,
};
use kirin_skills::SkillLayer;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

fn context(id: &str) -> ToolContext {
    ToolContext::try_new(ToolContextData {
        id: id.into(),
        content: vec![json!({"type":"text","text":id})],
        source: json!({"kind":"example","form":"notice","summary":id}),
    })
    .unwrap()
}
fn spec() -> ToolSpec {
    let mut data = ToolSpec::try_read("read", json!({"type":"object"}))
        .unwrap()
        .into_data();
    data.output_schema = Some(json!({"type":"integer"}));
    ToolSpec::try_new(data).unwrap()
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        ToolPresentation::try_new(
            vec![json!({"type":"text","text":value.to_string()})],
            None,
            None,
        )
    }
}
struct Body {
    mode: String,
    retained: Arc<Mutex<Vec<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        execution: &ToolRunContext,
    ) -> Result<Value> {
        self.retained.lock().unwrap().push(execution.clone());
        if self.mode == "cancel_before_defer" {
            cancel.cancel();
        }
        execution.defer_context(context("first"))?;
        execution.clone().defer_context(context("second"))?;
        match self.mode.as_str() {
            "cancel" => cancel.cancel(),
            "error" => return Err(Error::Adapter("PRIVATE".into())),
            "panic" => panic!("PRIVATE"),
            "invalid" => return Ok(json!("invalid")),
            "pending" => return std::future::pending().await,
            _ => {}
        }
        Ok(json!(3))
    }
}
struct Wrapper(String);
#[async_trait]
impl ToolMiddleware for Wrapper {
    async fn execute(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        next: ToolNext<'_>,
    ) -> Result<ToolResult> {
        let result = if self.0 == "short" {
            ToolResult::text("")
        } else {
            next.run().await?
        };
        match self.0.as_str() {
            "throw" => return Err(Error::Adapter("PRIVATE".into())),
            "repeat" => {
                next.run().await?;
            }
            "cancel" => cancel.cancel(),
            _ => {}
        }
        let result = if matches!(self.0.as_str(), "short" | "replace" | "revive") {
            ToolResult::try_new(ToolResultData {
                value: Some(json!(7)),
                ..ToolResult::text("").into_data()
            })?
        } else {
            ToolResult::try_new(result.into_data())?
        };
        result.try_with_contexts(vec![context("wrapper")])
    }
}
struct Post(String);
#[async_trait]
impl ToolPostPolicy for Post {
    async fn decide(
        &self,
        _: &ToolCall,
        _: &ToolResult,
        _: CancellationToken,
        _: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        let decision = match self.0.as_str() {
            "throw" => return Err(Error::Adapter("PRIVATE".into())),
            "block" => ToolPostDecision::try_block(vec![json!({"type":"text","text":"blocked"})])?,
            "content" => ToolPostDecision::try_accept(
                Some(vec![json!({"type":"text","text":"reviewed"})]),
                None,
            )?,
            "value" => ToolPostDecision::try_accept(None, Some(json!(9)))?,
            _ => return ToolPostDecision::try_accept(None, None),
        };
        decision.try_with_contexts(vec![context("policy")])
    }
}
#[tokio::test]
async fn deferred_contexts_match_actual_runtime_composition() {
    let fixture: Value = serde_json::from_str(include_str!(
        "fixtures/deepseek_tool_deferred_contexts.json"
    ))
    .unwrap();
    for case in fixture["cases"].as_array().unwrap() {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let registry = runtime.try_tool_registry(16).unwrap();
        let owner = runtime
            .try_scope(SkillLayer::try_new(vec![]).unwrap(), 16)
            .unwrap();
        let retained = Arc::new(Mutex::new(vec![]));
        owner
            .register_value_tool(
                &registry,
                NativeTool::try_new(
                    spec(),
                    Arc::new(Body {
                        mode: case["body"].as_str().unwrap().into(),
                        retained: retained.clone(),
                    }),
                    Arc::new(Output),
                )
                .unwrap(),
            )
            .unwrap();
        if case["wrapper"] != "none" {
            owner
                .wrap_tools(
                    &registry,
                    Arc::new(Wrapper(case["wrapper"].as_str().unwrap().into())),
                )
                .unwrap();
        }
        owner
            .after_tools(
                &registry,
                Arc::new(Post(case["post"].as_str().unwrap().into())),
            )
            .unwrap();
        let result = registry
            .view(&owner)
            .unwrap()
            .execute_checked(
                &spec(),
                &ToolCall::try_call("c", "read", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await;
        if case["wrapper"] == "throw" {
            assert!(result.is_err());
        } else {
            let result = result.unwrap_or_else(|e| panic!("{case}: {e:?}"));
            assert_eq!(result.is_error, case["error"].as_bool().unwrap(), "{case}");
            let expected: Vec<_> = case["expected"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| context(v.as_str().unwrap()))
                .collect();
            assert_eq!(result.additional_contexts, expected, "{case}");
            assert!(!result.text_content().contains("PRIVATE"));
            assert!(
                !result
                    .model_content()
                    .unwrap()
                    .contains("additionalContexts")
            );
        }
        for handle in retained.lock().unwrap().iter() {
            assert!(handle.defer_context(context("late")).is_err(), "{case}");
        }
    }
}

#[tokio::test]
async fn direct_native_settlement_and_dropped_future_close_all_cloned_handles() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    for mode in ["ok", "error", "pending", "cancel_before_defer"] {
        let retained = Arc::new(Mutex::new(vec![]));
        let tool = NativeTool::try_new(
            spec(),
            Arc::new(Body {
                mode: mode.into(),
                retained: retained.clone(),
            }),
            Arc::new(Output),
        )
        .unwrap();
        let call = ToolCall::try_call("c", "read", json!({})).unwrap();
        let mut future = Box::pin(tool.execute(&call, CancellationToken::new()));
        if mode == "pending" {
            assert!(matches!(
                future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop())),
                Poll::Pending
            ));
            retained.lock().unwrap()[0]
                .defer_context(context("live"))
                .unwrap();
            drop(future);
        } else {
            let result = future.await.unwrap();
            assert_eq!(result.is_error, mode != "ok");
            assert_eq!(
                result.additional_contexts,
                vec![context("first"), context("second")]
            );
        }
        for handle in retained.lock().unwrap().iter() {
            assert!(handle.defer_context(context("late")).is_err());
        }
    }
}

struct Bounded;
#[async_trait]
impl ToolValueExecutor for Bounded {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        execution: &ToolRunContext,
    ) -> Result<Value> {
        // Individually valid messages can overflow the aggregate byte budget.
        execution.defer_context(context("first"))?;
        let large = |id: &str| {
            ToolContext::try_new(ToolContextData {
                id: id.into(),
                content: vec![json!({"type":"text","text":"x".repeat(1_100_000)})],
                source: json!({"kind":"example"}),
            })
            .unwrap()
        };
        execution.defer_context(large("large"))?;
        assert!(execution.defer_context(large("rejected")).is_err());
        for i in 0..254 {
            execution.defer_context(context(&format!("small-{i}")))?;
        }
        assert!(execution.defer_context(context("overflow")).is_err());
        Ok(json!(3))
    }
}
#[tokio::test]
async fn rejected_deferrals_preserve_the_last_valid_queue() {
    let tool = NativeTool::try_new(spec(), Arc::new(Bounded), Arc::new(Output)).unwrap();
    let result = tool
        .execute(
            &ToolCall::try_call("c", "read", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.additional_contexts.len(), 256);
    assert_eq!(result.additional_contexts[0].id, "first");
    assert_eq!(result.additional_contexts[1].id, "large");
    assert_eq!(result.additional_contexts[255].id, "small-253");
}

struct ContextOutput;
impl ToolOutput for ContextOutput {
    fn render(&self, args: &Value, value: &Value) -> Result<ToolPresentation> {
        Output
            .render(args, value)?
            .try_with_contexts(vec![context("rendered")])
    }
}
struct FullQueue;
#[async_trait]
impl ToolValueExecutor for FullQueue {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        execution: &ToolRunContext,
    ) -> Result<Value> {
        for i in 0..256 {
            execution.defer_context(context(&format!("c-{i}")))?;
        }
        execution.conclude_turn()?;
        Ok(json!(3))
    }
}
#[tokio::test]
async fn combined_queue_and_rendered_context_overflow_is_a_checked_failure() {
    let tool = NativeTool::try_new(spec(), Arc::new(FullQueue), Arc::new(ContextOutput)).unwrap();
    let result = tool
        .execute(
            &ToolCall::try_call("c", "read", json!({})).unwrap(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(!result.concludes_turn);
    assert!(result.additional_contexts.is_empty());
    assert_eq!(
        result.text_content(),
        "tool deferred contexts exceeded limits"
    );
    ToolResult::try_new(result.into_data()).unwrap();
}

type ContextWriter = std::thread::JoinHandle<Vec<ToolContext>>;
struct RacingBody {
    writer: Arc<Mutex<Option<ContextWriter>>>,
    retained: Arc<Mutex<Option<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for RacingBody {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        _: CancellationToken,
        execution: &ToolRunContext,
    ) -> Result<Value> {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let writer_barrier = barrier.clone();
        let handle = execution.clone();
        *self.retained.lock().unwrap() = Some(handle.clone());
        *self.writer.lock().unwrap() = Some(std::thread::spawn(move || {
            writer_barrier.wait();
            let mut accepted = vec![];
            for i in 0..32 {
                let item = context(&format!("racing-{i}"));
                if handle.defer_context(item.clone()).is_ok() {
                    accepted.push(item);
                } else {
                    break;
                }
            }
            accepted
        }));
        barrier.wait();
        Ok(json!(3))
    }
}
#[tokio::test]
async fn closing_dispatch_never_loses_an_accepted_concurrent_deferral() {
    for _ in 0..32 {
        let writer = Arc::new(Mutex::new(None));
        let retained = Arc::new(Mutex::new(None));
        let tool = NativeTool::try_new(
            spec(),
            Arc::new(RacingBody {
                writer: writer.clone(),
                retained: retained.clone(),
            }),
            Arc::new(Output),
        )
        .unwrap();
        let result = tool
            .execute(
                &ToolCall::try_call("c", "read", json!({})).unwrap(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let accepted = writer.lock().unwrap().take().unwrap().join().unwrap();
        assert!(!result.is_error);
        assert_eq!(result.additional_contexts, accepted);
        assert!(
            retained
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .defer_context(context("late"))
                .is_err()
        );
    }
}

use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Command {
    Defer,
    CloneAndDefer,
    Conclude,
    Cancel,
}
struct HistoryBody {
    commands: Vec<Command>,
    fail: bool,
    retained: Arc<Mutex<Vec<ToolRunContext>>>,
}
#[async_trait]
impl ToolValueExecutor for HistoryBody {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        unreachable!()
    }
    async fn execute_in_context(
        &self,
        _: &ToolCall,
        cancel: CancellationToken,
        execution: &ToolRunContext,
    ) -> Result<Value> {
        // Earlier executions never regain authority during a later dispatch.
        for previous in self.retained.lock().unwrap().iter() {
            assert!(previous.defer_context(context("stale")).is_err());
            assert!(previous.conclude_turn().is_err());
        }
        self.retained.lock().unwrap().push(execution.clone());
        execution.defer_context(context("initial"))?;
        let mut cancelled = false;
        for (i, command) in self.commands.iter().enumerate() {
            match command {
                Command::Defer => execution.defer_context(context(&format!("c-{i}")))?,
                Command::CloneAndDefer => execution
                    .clone()
                    .defer_context(context(&format!("c-{i}")))?,
                Command::Conclude => assert_eq!(execution.conclude_turn().is_err(), cancelled),
                Command::Cancel => {
                    cancelled = true;
                    cancel.cancel();
                }
            }
        }
        if self.fail {
            Err(Error::Adapter("PRIVATE".into()))
        } else {
            Ok(json!(3))
        }
    }
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]
    #[test]
    fn context_histories_match_independent_fifo_and_lifetime_model(
        commands in prop::collection::vec(prop_oneof![Just(Command::Defer), Just(Command::CloneAndDefer), Just(Command::Conclude), Just(Command::Cancel)], 0..30),
        fail in any::<bool>(),
        wrapped in any::<bool>(),
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let runtime = ScopedRuntime::try_new(1, 0).unwrap();
            let registry = runtime.try_tool_registry(8).unwrap();
            let owner = runtime.try_scope(SkillLayer::try_new(vec![]).unwrap(), 8).unwrap();
            let retained = Arc::new(Mutex::new(vec![]));
            let tool = NativeTool::try_new(spec(), Arc::new(HistoryBody {commands: commands.clone(), fail, retained: retained.clone()}), Arc::new(Output)).unwrap();
            owner.register_value_tool(&registry, tool).unwrap();
            if wrapped { owner.wrap_tools(&registry, Arc::new(Wrapper("copy".into()))).unwrap(); }
            // The oracle derives expected results from commands without consulting
            // a runtime queue, cancellation token, or returned control marker.
            let mut expected = vec![context("initial")];
            let mut cancelled = false;
            let mut concluded = false;
            for (i, command) in commands.iter().enumerate() {
                match command {
                    Command::Defer | Command::CloneAndDefer => expected.push(context(&format!("c-{i}"))),
                    Command::Conclude if !cancelled => concluded = true,
                    Command::Cancel => cancelled = true,
                    _ => {}
                }
            }
            if wrapped { expected.push(context("wrapper")); }
            for i in 0..2 {
                let result = registry.view(&owner).unwrap().execute(
                    &ToolCall::try_call(&format!("c-{i}"), "read", json!({})).unwrap(), CancellationToken::new()
                ).await.unwrap();
                assert_eq!(result.is_error, fail || cancelled);
                assert_eq!(result.concludes_turn, concluded && !fail && !cancelled);
                assert_eq!(result.additional_contexts, expected);
                for old in retained.lock().unwrap().iter() {
                    assert!(old.defer_context(context("late")).is_err());
                }
                assert_eq!(result.additional_contexts, expected);
            }
        });
    }
}
