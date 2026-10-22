use crate::{HostData, InvocationData, Runtime};
use async_trait::async_trait;
use kirin_core::*;
use kirin_store::FileStore;
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio_util::sync::CancellationToken;
struct Script {
    responses: Mutex<VecDeque<ModelResponse>>,
}
#[async_trait]
impl Model for Script {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        self.responses
            .lock()
            .map_err(|_| Error::Integrity)?
            .pop_front()
            .ok_or_else(|| Error::Adapter("demo script exhausted".into()))
    }
}
struct Counter {
    value: AtomicU64,
}
#[async_trait]
impl Toolbox for Counter {
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut write=ToolSpec::try_read("set_value",json!({"type":"object","properties":{"value":{"type":"integer","minimum":0}},"required":["value"],"additionalProperties":false}))?.into_data();
        write.policy = ToolPolicy::Mutation {
            approval: true,
            verification: Verification::try_new(VerificationData {
                tool: "get_value".into(),
                arguments: json!({}),
                expected: BTreeMap::from([("/value".into(), json!({"$args":"/value"}))]),
            })?,
        };
        Ok(vec![
            ToolSpec::try_read(
                "get_value",
                json!({"type":"object","additionalProperties":false}),
            )?,
            ToolSpec::try_new(write)?,
        ])
    }
    async fn execute(&self, c: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        if c.name == "set_value" {
            self.value.store(
                c.arguments["value"]
                    .as_u64()
                    .ok_or_else(|| Error::Invalid("value".into()))?,
                Ordering::SeqCst,
            );
        }
        ToolResult::try_new(ToolResultData {
            structured_content: Some(json!({"value":self.value.load(Ordering::SeqCst)})),
            ..ToolResult::text("ok").into_data()
        })
    }
}
fn response(calls: Vec<ToolCall>) -> Result<ModelResponse> {
    ModelResponse::try_new(ModelResponseData {
        calls,
        ..Default::default()
    })
}
/// Offline smoke workflow. Approval is granted only for this built-in in-memory counter.
pub async fn demo(root: &Path) -> Result<RunResult> {
    let model = Script {
        responses: Mutex::new(VecDeque::from([
            response(vec![ToolCall::try_call(
                "plan",
                "update_task_state",
                json!({"goal":"Set and verify a generic value","steps":[{"description":"Set value and verify","status":"in_progress"}]}),
            )?])?,
            response(vec![ToolCall::try_call(
                "write",
                "set_value",
                json!({"value":42}),
            )?])?,
            response(vec![
                ToolCall::try_call(
                    "done",
                    "update_task_state",
                    json!({"goal":"Set and verify a generic value","steps":[{"description":"Set value and verify","status":"completed"}]}),
                )?,
                ToolCall::try_call("ui", "present_ui", json!({"surface":{"value":42}}))?,
            ])?,
            ModelResponse::try_new(ModelResponseData {
                text: "Verified value: 42".into(),
                ..Default::default()
            })?,
        ])),
    };
    let store = FileStore::try_new(root)?;
    let runtime = Runtime::try_new(
        HostData {
            principal: "demo".into(),
            tenant: "local".into(),
            system: "Run the counter example".into(),
            budget: Budget::default(),
        },
        Arc::new(model),
        Arc::new(Counter {
            value: AtomicU64::new(0),
        }),
        Arc::new(store),
        None,
    )?;
    let session = format!(
        "demo-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| Error::Integrity)?
            .as_nanos()
    );
    let pending = runtime
        .invoke(
            InvocationData {
                session: session.clone(),
                prompt: Some("Set value to 42, verify it and report".into()),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await?;
    let intent = match pending.pending.first().map(|p| &p.state) {
        Some(PendingState::Approval { intent }) => intent.clone(),
        _ => return Err(Error::Integrity),
    };
    runtime
        .invoke(
            InvocationData {
                session,
                approved: [intent].into(),
                ..Default::default()
            },
            CancellationToken::new(),
        )
        .await
}
