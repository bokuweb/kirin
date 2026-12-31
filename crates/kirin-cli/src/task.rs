//! One-shot task admission. The host supplies a resolved cwd; the core checks
//! its persisted binding under the same lease that owns the entire run.
use crate::{InvocationData, Runtime};
use kirin_core::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// Untrusted task DTO. Omitting session_id creates a fresh session; supplying it
/// requires an existing, matching bound session. No identity is trimmed.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskData {
    pub task: String,
    pub session_id: Option<String>,
    pub cwd: String,
}

impl Runtime {
    fn prepare_task(&self, data: TaskData) -> Result<(InvocationData, SessionAdmission)> {
        let mode = if data.session_id.is_some() {
            SessionMode::Adopt
        } else {
            SessionMode::Create
        };
        let session = data
            .session_id
            .unwrap_or_else(|| format!("session-{}", uuid::Uuid::new_v4()));
        RunInput::try_prompt(self.scope(session.clone())?, data.task.clone())?;
        let admission = SessionAdmission::try_new(SessionAdmissionData {
            mode,
            binding: SessionBinding::try_new(SessionBindingData {
                cwd: data.cwd,
                // Versioned identity of this host's composed system instructions.
                // Model routes, credentials and live tool/skill catalogs can change.
                profile: digest(serde_json::to_vec(&(
                    "kirin-task-v1",
                    &self.inner.host.system,
                ))?),
            })?,
        })?;
        Ok((
            InvocationData {
                session,
                prompt: Some(data.task),
                ..Default::default()
            },
            admission,
        ))
    }

    pub async fn invoke_task(
        &self,
        data: TaskData,
        cancel: CancellationToken,
    ) -> Result<(String, RunResult)> {
        let (data, admission) = self.prepare_task(data)?;
        let session = data.session.clone();
        let result = self
            .start_admitted(data, cancel, Arc::new(NoEvents), Some(admission), None)?
            .await
            .map_err(|_| Error::Adapter("run task failed".into()))??;
        Ok((session, result))
    }

    /// Same committed projection and delivery ownership as invoke_headless_json.
    /// A session record is emitted only after successful durable admission.
    pub async fn invoke_task_json(
        &self,
        data: TaskData,
        cancel: CancellationToken,
        mut writer: impl AsyncWrite + Unpin,
    ) -> Result<Termination> {
        let (data, admission) = match self.prepare_task(data) {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = crate::write_headless_error(&error, &mut writer).await;
                return Err(error);
            }
        };
        self.invoke_headless_admitted(data, cancel, writer, Some(admission))
            .await
    }

    /// Print a one-shot final answer. Identity for later adoption is available
    /// through invoke_task or the opening record of invoke_task_json.
    pub async fn write_task(
        &self,
        data: TaskData,
        cancel: CancellationToken,
        mut writer: impl AsyncWrite + Unpin,
    ) -> Result<Termination> {
        let (_, result) = self.invoke_task(data, cancel).await?;
        writer.write_all(result.output.as_bytes()).await?;
        writer.write_all(b"\n").await?;
        writer.flush().await?;
        Ok(result.termination)
    }
}
