use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
struct Echo;
#[async_trait]
impl Model for Echo {
    async fn complete(&self, r: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: r
                .messages
                .iter()
                .find_map(|m| {
                    if let MessageData::User { text } = m.as_ref() {
                        Some(text.clone())
                    } else {
                        None
                    }
                })
                .unwrap_or_default(),
            ..Default::default()
        })
    }
}
fn runtime() -> Runtime {
    Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        Arc::new(Echo),
        Arc::new(McpTools::default()),
        Arc::new(MemoryStore::default()),
        None,
    )
    .unwrap()
}
#[tokio::test]
async fn runtime_binds_identity_and_rejects_invalid_input_before_persistence() {
    let runtime = runtime();
    assert!(
        runtime
            .invoke(
                InvocationData {
                    session: "".into(),
                    prompt: Some("hello".into()),
                    ..Default::default()
                },
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    let response = runtime
        .invoke(
            InvocationData {
                session: "a".into(),
                prompt: Some("hello".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(response.output, "hello");
    assert!(
        serde_json::from_value::<InvocationData>(
            json!({"session":"a","principal":"mallory","prompt":"x"})
        )
        .is_err()
    );
}
#[tokio::test]
async fn http_authentication_and_invocation_contract() {
    let app = runtime().router("test-secret".into()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::new();
    let url = format!("http://{address}/invocations");
    assert_eq!(
        client
            .post(&url)
            .json(&json!({"session":"a","prompt":"hello"}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let response = client
        .post(&url)
        .bearer_auth("test-secret")
        .json(&json!({"session":"a","prompt":"hello"}))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    let r: RunResult = response.json().await.unwrap();
    assert_eq!(r.output, "hello");
    assert_eq!(
        client
            .post(&url)
            .bearer_auth("test-secret")
            .json(&json!({"session":"a","prompt":"x","tenant":"other"}))
            .send()
            .await
            .unwrap()
            .status(),
        422
    );
    task.abort();
}
#[test]
fn invalid_host_never_becomes_runtime() {
    assert!(
        Runtime::try_new(
            HostData {
                principal: "".into(),
                tenant: "team".into(),
                system: "Help".into(),
                budget: Budget::default()
            },
            Arc::new(Echo),
            Arc::new(McpTools::default()),
            Arc::new(MemoryStore::default()),
            None
        )
        .is_err()
    );
}

#[tokio::test]
async fn dropping_an_invocation_waiter_preserves_mutation_and_durable_readback() {
    use std::{
        collections::{BTreeMap, VecDeque},
        sync::Mutex,
    };
    struct Script(Mutex<VecDeque<ModelResponse>>);
    #[async_trait]
    impl Model for Script {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("script exhausted"))
        }
    }
    #[derive(Default)]
    struct Tools {
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
        calls: Mutex<Vec<String>>,
    }
    #[async_trait]
    impl Toolbox for Tools {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            let read = ToolSpec::try_read("read", json!({"type":"object"}))?;
            let mut write = ToolSpec::try_read("write", json!({"type":"object"}))?.into_data();
            write.policy = ToolPolicy::Mutation {
                approval: false,
                verification: Verification::try_new(VerificationData {
                    tool: "read".into(),
                    arguments: json!({}),
                    expected: BTreeMap::from([("/value".into(), json!(7))]),
                })?,
            };
            Ok(vec![read, ToolSpec::try_new(write)?])
        }
        async fn execute(&self, call: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            self.calls.lock().unwrap().push(call.name.clone());
            if call.name == "write" {
                self.started.notify_one();
                self.release.notified().await;
            }
            ToolResult::try_new(ToolResultData {
                structured_content: Some(json!({"value":7})),
                ..ToolResult::text("ok").into_data()
            })
        }
    }
    for mode in [0, 1, 2, 3] {
        let tools = Arc::new(Tools::default());
        let store = Arc::new(MemoryStore::default());
        let runtime = Runtime::try_new(
            HostData {
                principal: "alice".into(),
                tenant: "team".into(),
                system: "Help".into(),
                budget: Budget::default(),
            },
            Arc::new(Script(Mutex::new(VecDeque::from([
                ModelResponse::try_new(ModelResponseData {
                    calls: vec![ToolCall::try_call("write-1", "write", json!({})).unwrap()],
                    ..Default::default()
                })
                .unwrap(),
                ModelResponse::try_new(ModelResponseData {
                    text: "done".into(),
                    ..Default::default()
                })
                .unwrap(),
            ])))),
            tools.clone(),
            store.clone(),
            None,
        )
        .unwrap();
        let (http_url, server) = if mode == 2 {
            let app = runtime.clone().router("test-secret".into()).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "http://{}/invocations/stream",
                listener.local_addr().unwrap()
            );
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (Some(url), Some(server))
        } else {
            (None, None)
        };
        let caller = runtime.clone();
        let waiter = tokio::spawn(async move {
            let data = InvocationData {
                session: "disconnected".into(),
                prompt: Some("change".into()),
                ..Default::default()
            };
            if let Some(url) = http_url {
                let mut response = reqwest::Client::new()
                    .post(url)
                    .bearer_auth("test-secret")
                    .json(&data)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
                while response.chunk().await.unwrap().is_some() {}
            } else if mode == 1 {
                let mut stream = caller.try_stream(data, CancellationToken::new()).unwrap();
                while stream.recv().await.is_some() {}
            } else {
                caller.invoke(data, CancellationToken::new()).await.unwrap();
            }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), tools.started.notified())
            .await
            .unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        if mode == 3 {
            let mut closing = Box::pin(runtime.shutdown());
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(20), &mut closing)
                    .await
                    .is_err()
            );
            assert!(matches!(
                runtime.try_stream(
                    InvocationData {
                        session: "late".into(),
                        prompt: Some("late".into()),
                        ..Default::default()
                    },
                    CancellationToken::new()
                ),
                Err(Error::Cancelled)
            ));
            // Dropping this waiter must not interrupt mutation/read-back ownership.
            drop(closing);
        }
        tools.release.notify_one();
        if mode == 3 {
            tokio::time::timeout(std::time::Duration::from_secs(5), runtime.shutdown())
                .await
                .unwrap()
                .unwrap();
        }
        let scope = Scope::try_new(ScopeData {
            principal: "alice".into(),
            tenant: "team".into(),
            session: "disconnected".into(),
        })
        .unwrap();
        if mode != 3 {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let checkpoint = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
                    if matches!((checkpoint.messages.last()).map(Message::as_ref), Some(MessageData::Assistant { text, calls, .. }) if text == "done" && calls.is_empty()) {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            }).await.unwrap();
        }
        let checkpoint = store.load(&scope.key().unwrap()).await.unwrap().unwrap();
        assert!(checkpoint.pending.is_empty());
        assert!(checkpoint.verifications.is_empty());
        assert_eq!(*tools.calls.lock().unwrap(), ["write", "read"]);
        if let Some(server) = server {
            server.abort();
        }
    }
}

#[tokio::test]
async fn completion_policy_is_host_only_and_corrections_are_per_invocation() {
    struct ReviseOnce;
    impl CompletionCheck for ReviseOnce {
        fn check(&self, answer: &str, corrections: u8) -> CompletionDecision {
            assert_eq!(answer, "hello");
            match corrections {
                0 => CompletionDecision::Retry("Review this response.".into()),
                1 => CompletionDecision::Accept,
                _ => panic!("unexpected extra correction"),
            }
        }
    }
    let runtime = runtime()
        .try_with_loop_reminders()
        .unwrap()
        .try_with_completion_gate(CompletionGate::new(1, |input| {
            assert_eq!(input.scope.principal, "alice");
            ReviseOnce
        }))
        .unwrap();
    assert!(
        serde_json::from_value::<InvocationData>(json!({
            "session": "s", "prompt": "hello", "completion_gate": null
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<InvocationData>(json!({
            "session": "s", "prompt": "hello", "loop_reminders": true
        }))
        .is_err()
    );
    assert!(runtime.clone().try_with_loop_reminders().is_err());
    for _ in 0..2 {
        let result = runtime
            .invoke(
                InvocationData {
                    session: "s".into(),
                    prompt: Some("hello".into()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.progress.model_turns, 2);
    }
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn only_the_host_can_enable_task_reminders_before_sharing_the_runtime() {
    struct FollowPlan;
    #[async_trait]
    impl Model for FollowPlan {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            let updates = request
                .messages
                .iter()
                .filter(|m| {
                    matches!(m.as_ref(),
                MessageData::Assistant { calls, .. } if !calls.is_empty())
                })
                .count();
            let advised = request.messages.iter().any(|m| {
                matches!(m.as_ref(),
                MessageData::User { text } if text.starts_with("Task reminder:"))
            });
            assert_eq!(advised, updates == 2);
            if updates == 3 {
                return ModelResponse::try_new(ModelResponseData {
                    text: "Done".into(),
                    ..Default::default()
                });
            }
            let status = if advised { "completed" } else { "pending" };
            ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call(
                    &format!("p{updates}"),
                    "update_task_state",
                    json!({"goal":"Report","steps":[{"description":"Check","status":status}]}),
                )?],
                ..Default::default()
            })
        }
    }
    let interval = std::num::NonZeroU32::MIN;
    let runtime = Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        Arc::new(FollowPlan),
        Arc::new(McpTools::default()),
        Arc::new(MemoryStore::default()),
        None,
    )
    .unwrap()
    .try_with_task_reminders(interval)
    .unwrap();
    assert!(runtime.clone().try_with_task_reminders(interval).is_err());
    assert!(
        serde_json::from_value::<InvocationData>(json!({
            "session":"s","prompt":"hello","task_reminder_interval":1
        }))
        .is_err()
    );
    let result = runtime
        .invoke(
            InvocationData {
                session: "report".into(),
                prompt: Some("Prepare a report".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.termination, Termination::FinalResponse);
    assert_eq!(result.progress.model_turns, 4);
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_repeated_denial_can_steer_the_model_without_dispatching_or_granting_access() {
    struct Denied;
    #[async_trait]
    impl Toolbox for Denied {
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![ToolSpec::try_read(
                "lookup",
                json!({"type":"object"}),
            )?])
        }
        fn check_call(&self, _: &ToolCall) -> Result<()> {
            Err(Error::ToolDenied(ToolDenial::try_new(
                "Access is restricted",
            )?))
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            panic!("a denied read reached dispatch")
        }
    }

    struct RepeatUntilAdvised;
    #[async_trait]
    impl Model for RepeatUntilAdvised {
        async fn complete(
            &self,
            request: ModelRequest,
            _: CancellationToken,
        ) -> Result<ModelResponse> {
            let advised = request.messages.iter().any(|m| {
                matches!(m.as_ref(), MessageData::User { text }
                    if text.starts_with("Repeated reads failed")
                        && text.contains("Do not repeat denied requests"))
            });
            if advised {
                return ModelResponse::try_new(ModelResponseData {
                    text: "Access is restricted.".into(),
                    ..Default::default()
                });
            }
            let id = request.messages.len().to_string();
            ModelResponse::try_new(ModelResponseData {
                calls: vec![ToolCall::try_call(&id, "lookup", json!({}))?],
                ..Default::default()
            })
        }
    }
    let runtime = Runtime::try_new(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        Arc::new(RepeatUntilAdvised),
        Arc::new(Denied),
        Arc::new(MemoryStore::default()),
        None,
    )
    .unwrap()
    .try_with_loop_reminders()
    .unwrap();
    for _ in 0..2 {
        let result = runtime
            .invoke(
                InvocationData {
                    session: "denials".into(),
                    prompt: Some("Look up".into()),
                    ..Default::default()
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.termination, Termination::FinalResponse);
        assert_eq!(result.output, "Access is restricted.");
        // Two identical refusals, then the model acts on the failure advisory.
        assert_eq!(result.progress.model_turns, 3);
        assert_eq!(result.progress.tool_calls, 0);
    }
    runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn repetition_detection_is_a_host_option_for_generated_output() {
    let repeated = "same answer ".repeat(200);
    let invocation = || InvocationData {
        session: "s".into(),
        prompt: Some(repeated.clone()),
        ..Default::default()
    };
    assert!(
        serde_json::from_value::<InvocationData>(json!({
            "session":"s","prompt":"hello","repetition_guard":true
        }))
        .is_err()
    );

    let default = runtime();
    let echo = default
        .invoke(invocation(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(echo.termination, Termination::FinalResponse);
    assert_eq!(echo.output, repeated);
    default.shutdown().await.unwrap();

    let guarded = runtime().try_with_repetition_guard().unwrap();
    assert!(guarded.clone().try_with_repetition_guard().is_err());
    let stopped = guarded
        .invoke(invocation(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stopped.termination, Termination::NoProgress);
    assert_eq!(stopped.progress.model_turns, 2);
    assert!(!stopped.output.contains("same answer"));
    guarded.shutdown().await.unwrap();
}

#[tokio::test]
async fn output_recovery_is_host_only_and_resets_per_invocation() {
    struct Incomplete {
        reasoning_only: bool,
    }
    #[async_trait]
    impl Model for Incomplete {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            if self.reasoning_only {
                return ModelResponse::try_new(ModelResponseData {
                    reasoning: Some(ModelReasoning::try_new(ModelReasoningData {
                        text: "private".into(),
                    })?),
                    ..Default::default()
                });
            }
            ModelResponse::try_new(ModelResponseData {
                text: "partial".into(),
                finish: ModelFinish::MaxTokens,
                ..Default::default()
            })
        }
    }
    for (option, reasoning_only) in [
        ("output_limit_recovery", false),
        ("empty_answer_recovery", true),
    ] {
        assert!(
            serde_json::from_value::<InvocationData>(json!({
                "session": "s", "prompt": "hello", (option): true
            }))
            .is_err()
        );
        let host = Runtime::try_new(
            HostData {
                principal: "alice".into(),
                tenant: "team".into(),
                system: "Help".into(),
                budget: Budget::default(),
            },
            Arc::new(Incomplete { reasoning_only }),
            Arc::new(McpTools::default()),
            Arc::new(MemoryStore::default()),
            None,
        )
        .unwrap();
        let host = if reasoning_only {
            host.try_with_empty_answer_recovery()
        } else {
            host.try_with_output_limit_recovery()
        }
        .unwrap();
        assert!(host.clone().try_with_empty_answer_recovery().is_err());
        assert!(host.clone().try_with_output_limit_recovery().is_err());
        for _ in 0..2 {
            let result = host
                .invoke(
                    InvocationData {
                        session: "s".into(),
                        prompt: Some("hello".into()),
                        ..Default::default()
                    },
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert_eq!(result.progress.model_turns, 2);
            if reasoning_only {
                assert_eq!(result.termination, Termination::NoProgress);
                assert!(!result.output.contains("private"));
            } else {
                assert_eq!(result.output, "partial");
                assert_eq!(result.termination, Termination::ModelOutputLimit);
            }
        }
        host.shutdown().await.unwrap();
    }
}
