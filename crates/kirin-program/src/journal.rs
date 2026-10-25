//! Host-only, incremental dispatch recording. Records are checked snapshots,
//! separate from interpreter responses and the final program observer.
use crate::{ProgramDispatch, ProgramStatus};
use async_trait::async_trait;
use kirin_core::{Error, Result, ToolCall, ToolResult};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramJournalContextData {
    pub root_call_id: Option<String>,
    pub parent: Option<ToolCall>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    try_from = "ProgramJournalContextData",
    into = "ProgramJournalContextData"
)]
pub struct ProgramJournalContext(ProgramJournalContextData);
impl ProgramJournalContext {
    pub fn try_new(data: ProgramJournalContextData) -> Result<Self> {
        match (&data.root_call_id, &data.parent) {
            (None, None) => (),
            (Some(root), Some(parent)) => {
                ToolCall::try_call(root, "run_code", serde_json::json!({}))?;
                parent.validate()?;
            }
            _ => return Err(Error::Invalid("program journal correlation".into())),
        }
        if serde_json::to_vec(&data)?.len() > 16 * 1024 * 1024 {
            return Err(Error::Invalid("program journal context size".into()));
        }
        Ok(Self(data))
    }
    pub fn data(&self) -> &ProgramJournalContextData {
        &self.0
    }
}
impl TryFrom<ProgramJournalContextData> for ProgramJournalContext {
    type Error = Error;
    fn try_from(data: ProgramJournalContextData) -> Result<Self> {
        Self::try_new(data)
    }
}
impl From<ProgramJournalContext> for ProgramJournalContextData {
    fn from(value: ProgramJournalContext) -> Self {
        value.0
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ProgramDispatchOutcomeData {
    Result(ToolResult),
    Failure {
        cause: String,
        presentation: Option<ToolResult>,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramDispatchRecordData {
    pub sequence: usize,
    pub call: ToolCall,
    pub outcome: ProgramDispatchOutcomeData,
}
/// At most 4096 dispatches per run and 16 MiB per serialized record. Private
/// causes (at most 1 MiB) belong to host storage, never automatic model history.
/// ```compile_fail
/// use kirin_program::ProgramDispatchRecord;
/// let record = ProgramDispatchRecord { };
/// ```
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    try_from = "ProgramDispatchRecordData",
    into = "ProgramDispatchRecordData"
)]
pub struct ProgramDispatchRecord(ProgramDispatchRecordData);
impl ProgramDispatchRecord {
    pub fn try_new(data: ProgramDispatchRecordData) -> Result<Self> {
        if !(1..=4096).contains(&data.sequence) {
            return Err(Error::Invalid("program dispatch sequence".into()));
        }
        data.call.validate()?;
        match &data.outcome {
            ProgramDispatchOutcomeData::Result(result) => result.validate()?,
            ProgramDispatchOutcomeData::Failure {
                cause,
                presentation,
            } => {
                if cause.trim().is_empty() || cause.len() > 1024 * 1024 {
                    return Err(Error::Invalid("program dispatch cause".into()));
                }
                if let Some(result) = presentation {
                    result.validate()?;
                    if !result.is_error {
                        return Err(Error::Invalid("program dispatch error presentation".into()));
                    }
                }
            }
        }
        if serde_json::to_vec(&data)?.len() > 16 * 1024 * 1024 {
            return Err(Error::Invalid("program dispatch record size".into()));
        }
        Ok(Self(data))
    }
    pub fn data(&self) -> &ProgramDispatchRecordData {
        &self.0
    }
    pub(crate) fn capture(sequence: usize, dispatch: &ProgramDispatch) -> Result<Self> {
        let outcome = match dispatch.result() {
            Ok(result) => ProgramDispatchOutcomeData::Result(result.clone()),
            Err(error) => ProgramDispatchOutcomeData::Failure {
                cause: error.to_string(),
                presentation: match error {
                    Error::ToolPresented(presentation) => Some(presentation.result().clone()),
                    _ => None,
                },
            },
        };
        Self::try_new(ProgramDispatchRecordData {
            sequence,
            call: dispatch.call().clone(),
            outcome,
        })
    }
}
impl TryFrom<ProgramDispatchRecordData> for ProgramDispatchRecord {
    type Error = Error;
    fn try_from(data: ProgramDispatchRecordData) -> Result<Self> {
        Self::try_new(data)
    }
}
impl From<ProgramDispatchRecord> for ProgramDispatchRecordData {
    fn from(value: ProgramDispatchRecord) -> Self {
        value.0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgramJournalStatus {
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}
impl From<&ProgramStatus> for ProgramJournalStatus {
    fn from(status: &ProgramStatus) -> Self {
        match status {
            ProgramStatus::Completed => Self::Completed,
            ProgramStatus::Failed(_) => Self::Failed,
            ProgramStatus::Cancelled => Self::Cancelled,
            ProgramStatus::TimedOut => Self::TimedOut,
        }
    }
}
/// Allocate a distinct storage identity per execution, including across process
/// restarts. Opening failure prevents interpreter and child-tool execution.
#[async_trait]
pub trait ProgramDispatchJournal: Send + Sync {
    async fn open(&self, context: &ProgramJournalContext) -> Result<Arc<dyn ProgramRunJournal>>;
}
/// Appends may overlap and settle out of order. Implementations must accept
/// exact replays idempotently and reject conflicting sequence/call identities.
/// `finish` must verify a dense 1..=dispatches history before closing a run.
/// The owner awaits accepted writes during normal cancellation and settlement;
/// aborting/dropping the owner cannot guarantee asynchronous drain.
#[async_trait]
pub trait ProgramRunJournal: Send + Sync {
    async fn append(&self, record: &ProgramDispatchRecord) -> Result<()>;
    async fn finish(&self, status: ProgramJournalStatus, dispatches: usize) -> Result<()>;
}
