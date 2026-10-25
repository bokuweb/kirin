//! Host Python process adapter. This is not an operating-system sandbox.
//!
//! The host must explicitly select a trusted Python executable. Each run has
//! fresh interpreter state; only printed output and dispatch reports are returned.
//! Static SDK declarations are never executed. See the crate README for policy,
//! cleanup, resource limits and integration responsibilities.
use kirin_core::{Error, Result, ToolCall, ToolResult};
use kirin_runtime::{ScopedToolbox, ToolRunContext};
use std::{path::PathBuf, time::Duration};
use tokio_util::sync::CancellationToken;
mod journal;
mod process;
mod process_journal;
mod tool;
pub use journal::*;
pub use tool::{ProgramObserver, PythonToolbox};

/// Unvalidated host configuration. Use `ProgramLimits::try_new` before execution.
pub struct ProgramLimitsData {
    pub timeout: Duration,
    pub output_bytes: usize,
    pub calls: usize,
    pub parallel: usize,
    pub queue_capacity: usize,
}
/// Immutable execution limits, checked before creating any process or queue.
/// ```compile_fail
/// use kirin_program::{ProgramLimits, ProgramLimitsData};
/// let limits = ProgramLimits(ProgramLimitsData {
///     timeout: std::time::Duration::ZERO, output_bytes: 0,
///     calls: 0, parallel: 0, queue_capacity: 0,
/// });
/// ```
pub struct ProgramLimits(ProgramLimitsData);
impl ProgramLimits {
    pub fn try_new(data: ProgramLimitsData) -> Result<Self> {
        if data.timeout.is_zero()
            || data.timeout > Duration::from_secs(3600)
            || !(1..=16 * 1024 * 1024).contains(&data.output_bytes)
            || !(1..=4096).contains(&data.calls)
            || !(1..=32).contains(&data.parallel)
            || !(data.parallel..=4096).contains(&data.queue_capacity)
        {
            return Err(Error::Invalid("program limits".into()));
        }
        Ok(Self(data))
    }
}
/// A bounded source request. Syntax is checked by the selected interpreter at
/// execution; a syntax error produces a failed report without tool dispatch.
/// ```compile_fail
/// use kirin_program::PythonProgram;
/// let program = PythonProgram(String::new());
/// ```
pub struct PythonProgram(String);
impl PythonProgram {
    pub fn try_new(code: String) -> Result<Self> {
        if code.trim().is_empty() || code.len() > 1024 * 1024 || code.contains('\0') {
            return Err(Error::Invalid("Python program".into()));
        }
        Ok(Self(code))
    }
    pub fn code(&self) -> &str {
        &self.0
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum ProgramStatus {
    Completed,
    Failed(String),
    Cancelled,
    TimedOut,
}
#[derive(Debug)]
pub struct ProgramDispatch {
    call: ToolCall,
    result: Result<ToolResult>,
}
impl ProgramDispatch {
    pub fn call(&self) -> &ToolCall {
        &self.call
    }
    pub fn result(&self) -> std::result::Result<&ToolResult, &Error> {
        self.result.as_ref()
    }
}
#[derive(Debug)]
pub struct ProgramReport {
    status: ProgramStatus,
    stdout: String,
    stderr: String,
    dispatches: Vec<ProgramDispatch>,
}
impl ProgramReport {
    pub fn status(&self) -> &ProgramStatus {
        &self.status
    }
    pub fn stdout(&self) -> &str {
        &self.stdout
    }
    pub fn stderr(&self) -> &str {
        &self.stderr
    }
    pub fn dispatches(&self) -> &[ProgramDispatch] {
        &self.dispatches
    }
}
/// Explicit host-process evaluator with private, validated configuration.
/// `-I` isolates Python module search configuration, not filesystem or network
/// access. Mount only within the host's chosen execution/sandbox policy.
pub struct PythonProcess {
    executable: PathBuf,
    limits: ProgramLimits,
    journal: Option<std::sync::Arc<dyn ProgramDispatchJournal>>,
}
impl PythonProcess {
    pub fn try_new(executable: PathBuf, limits: ProgramLimits) -> Result<Self> {
        if !executable.is_absolute() || !executable.is_file() {
            return Err(Error::Invalid(
                "absolute Python executable file required".into(),
            ));
        }
        Ok(Self {
            executable,
            limits,
            journal: None,
        })
    }
    /// Opt into bounded incremental host recording. Logging failures fail the
    /// program without discarding accepted native cleanup or final observations.
    pub fn try_new_with_journal(
        executable: PathBuf,
        limits: ProgramLimits,
        journal: std::sync::Arc<dyn ProgramDispatchJournal>,
    ) -> Result<Self> {
        let mut process = Self::try_new(executable, limits)?;
        process.journal = Some(journal);
        Ok(process)
    }
    /// Capture one visible SDK, evaluate and drain accepted nested calls.
    /// Cancellation and deadlines kill/reap the interpreter, cancel queued work
    /// and await started Rust bodies and finalizers. Native callbacks must
    /// cooperate. Dropping this future kills the interpreter and drops the
    /// driver, but cannot asynchronously drain native cleanup.
    ///
    /// A parent supplies correlation and downward cancellation. The caller must
    /// keep it alive through this await, forward contexts/conclusion from child
    /// results and cover nested effects in its policy and verification.
    pub async fn run(
        &self,
        program: &PythonProgram,
        view: ScopedToolbox,
        parent: Option<&ToolRunContext>,
        cancel: CancellationToken,
    ) -> Result<ProgramReport> {
        process::run(self, program, view, parent, cancel).await
    }
}
