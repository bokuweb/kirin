//! Host interpreter adapters. These are not operating-system sandboxes.
//!
//! The host must explicitly select a trusted Python or Node.js executable. Each
//! run has fresh state; curated output, dispatch reports and optional TypeScript
//! JSON returns are available to the host.
//! Static SDK declarations are never executed. See the crate README for policy,
//! cleanup, resource limits and integration responsibilities.
use kirin_core::{Error, Result, ToolCall, ToolResult};
use kirin_runtime::{ScopedToolbox, ToolRunContext};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};
use tokio_util::sync::CancellationToken;
mod journal;
mod process;
mod process_journal;
mod tool;
pub use journal::*;
pub use tool::{ProgramObserver, PythonToolbox, TypeScriptToolbox};

/// Unvalidated host configuration. Use `ProgramLimits::try_new` before execution.
pub struct ProgramLimitsData {
    /// Default elapsed-time budget. `try_new` also uses it as the maximum;
    /// `try_new_with_max_timeout` accepts a separate checked host maximum.
    pub timeout: Duration,
    pub output_bytes: usize,
    pub calls: usize,
    pub parallel: usize,
    pub queue_capacity: usize,
}
/// Immutable execution limits, checked before creating any process or queue.
/// ```compile_fail
/// use kirin_program::{ProgramLimits, ProgramLimitsData};
/// let limits = ProgramLimits {
///     data: ProgramLimitsData {
///         timeout: std::time::Duration::ZERO, output_bytes: 0,
///         calls: 0, parallel: 0, queue_capacity: 0,
///     },
///     maximum_timeout: std::time::Duration::ZERO,
/// };
/// ```
pub struct ProgramLimits {
    data: ProgramLimitsData,
    maximum_timeout: Duration,
}
impl ProgramLimits {
    /// Use the same checked timeout as both default and deployment maximum.
    pub fn try_new(data: ProgramLimitsData) -> Result<Self> {
        let maximum = data.timeout;
        Self::try_new_with_max_timeout(data, maximum)
    }
    /// Check the default and maximum together before constructing any limits.
    /// Both are positive, the default cannot exceed the maximum, and the host
    /// maximum cannot exceed one hour. Per-call overrides never mutate either.
    pub fn try_new_with_max_timeout(data: ProgramLimitsData, maximum: Duration) -> Result<Self> {
        if data.timeout.is_zero()
            || data.timeout > maximum
            || maximum > Duration::from_secs(3600)
            || !(1..=16 * 1024 * 1024).contains(&data.output_bytes)
            || !(1..=4096).contains(&data.calls)
            || !(1..=32).contains(&data.parallel)
            || !(data.parallel..=4096).contains(&data.queue_capacity)
        {
            return Err(Error::Invalid("program limits".into()));
        }
        Ok(Self {
            data,
            maximum_timeout: maximum,
        })
    }
    pub fn default_timeout(&self) -> Duration {
        self.data.timeout
    }
    pub fn maximum_timeout(&self) -> Duration {
        self.maximum_timeout
    }
}
/// A positive finite per-invocation budget in milliseconds. The process caps it
/// at its checked host limit before converting it into an elapsed-time deadline.
/// Fractional milliseconds are supported; a sub-nanosecond budget may expire
/// immediately. Zero never disables a deadline.
/// ```compile_fail
/// use kirin_program::ProgramTimeout;
/// let timeout = ProgramTimeout(0.0);
/// ```
#[derive(Debug, Clone, Copy)]
pub struct ProgramTimeout(f64);
impl ProgramTimeout {
    pub fn try_from_millis(millis: f64) -> Result<Self> {
        if !millis.is_finite() || millis <= 0.0 {
            return Err(Error::Invalid(
                "positive finite program timeout required".into(),
            ));
        }
        Ok(Self(millis))
    }
    fn capped_at(&self, limit: Duration) -> Duration {
        // Cap before conversion: even f64::MAX is a valid request, and must
        // neither overflow Duration nor extend the deployment maximum.
        Duration::from_secs_f64((self.0 / 1000.0).min(limit.as_secs_f64())).min(limit)
    }
}
/// Unvalidated per-invocation choices. Omitted values use the host configuration.
pub struct ProgramRunOptionsData {
    pub working_directory: Option<PathBuf>,
    pub timeout: Option<ProgramTimeout>,
}
/// Checked immutable choices for one invocation. An explicit directory must be
/// absolute and exist; symlinks are resolved before constructing this value.
/// This selects the interpreter's cwd, without changing filesystem authority or
/// native tool contexts. Filesystem changes after validation may still fail launch.
/// ```compile_fail
/// use kirin_program::ProgramRunOptions;
/// let options = ProgramRunOptions { working_directory: None, timeout: None };
/// ```
pub struct ProgramRunOptions {
    working_directory: Option<PathBuf>,
    timeout: Option<ProgramTimeout>,
}
impl ProgramRunOptions {
    pub fn try_new(data: ProgramRunOptionsData) -> Result<Self> {
        Ok(Self {
            working_directory: data
                .working_directory
                .map(resolve_working_directory)
                .transpose()?,
            timeout: data.timeout,
        })
    }
    pub fn working_directory(&self) -> Option<&std::path::Path> {
        self.working_directory.as_deref()
    }
    pub fn timeout(&self) -> Option<&ProgramTimeout> {
        self.timeout.as_ref()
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
            return Err(Error::Invalid("program source".into()));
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
    returned_value: Option<serde_json::Value>,
}
impl ProgramReport {
    /// Lossless TypeScript return value. An absent return differs from JSON null.
    pub fn returned_value(&self) -> Option<&serde_json::Value> {
        self.returned_value.as_ref()
    }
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
#[derive(Clone, Copy)]
enum Interpreter {
    Python,
    TypeScript,
}
impl Interpreter {
    fn label(self) -> &'static str {
        match self {
            Self::Python => "Python",
            Self::TypeScript => "TypeScript",
        }
    }
}
struct ProcessConfig {
    interpreter: Interpreter,
    executable: PathBuf,
    working_directory: PathBuf,
    environment: BTreeMap<String, String>,
    limits: ProgramLimits,
    journal: Option<std::sync::Arc<dyn ProgramDispatchJournal>>,
}
impl ProcessConfig {
    fn try_new(
        executable: PathBuf,
        limits: ProgramLimits,
        interpreter: Interpreter,
    ) -> Result<Self> {
        if !executable.is_absolute() || !executable.is_file() {
            return Err(Error::Invalid(format!(
                "absolute {} executable file required",
                interpreter.label()
            )));
        }
        Ok(Self {
            interpreter,
            executable,
            working_directory: resolve_working_directory(std::env::current_dir()?)?,
            environment: BTreeMap::new(),
            limits,
            journal: None,
        })
    }
    /// Resolve an absolute existing directory before executing any program.
    /// This changes only the interpreter's cwd, not native tool execution or
    /// filesystem authority. Symlinks are resolved at configuration time.
    pub fn try_with_working_directory(mut self, directory: PathBuf) -> Result<Self> {
        self.working_directory = resolve_working_directory(directory)?;
        Ok(self)
    }
    /// Absolute directory captured at construction or explicit configuration.
    pub fn working_directory(&self) -> &std::path::Path {
        &self.working_directory
    }
    /// Replace the program-visible environment; host variables are never inherited.
    /// At most 128 entries and 64 KiB of UTF-8 name/value data, including '=' and
    /// NUL terminators. Empty/NUL/'=' names, NUL values and ASCII case aliases fail.
    /// Variables are installed after isolated interpreter startup, before user code.
    pub fn try_with_environment(mut self, environment: BTreeMap<String, String>) -> Result<Self> {
        validate_environment(&environment)?;
        self.environment = environment;
        Ok(self)
    }
    /// Explicit host-selected variables, never the ambient host environment.
    pub fn environment(&self) -> &BTreeMap<String, String> {
        &self.environment
    }
}

macro_rules! process_adapter {
    ($name:ident, $program:ident, $interpreter:ident) => {
        /// A fresh host interpreter using checked limits, directory and environment.
        /// Native effects require the host's execution policy; this is not a sandbox.
        pub struct $name {
            config: ProcessConfig,
        }
        impl $name {
            pub fn try_new(executable: PathBuf, limits: ProgramLimits) -> Result<Self> {
                Ok(Self {
                    config: ProcessConfig::try_new(executable, limits, Interpreter::$interpreter)?,
                })
            }
            pub fn try_with_working_directory(mut self, directory: PathBuf) -> Result<Self> {
                self.config = self.config.try_with_working_directory(directory)?;
                Ok(self)
            }
            pub fn working_directory(&self) -> &std::path::Path {
                self.config.working_directory()
            }
            /// Replace ambient variables with at most 128 checked entries and 64 KiB.
            pub fn try_with_environment(
                mut self,
                environment: BTreeMap<String, String>,
            ) -> Result<Self> {
                self.config = self.config.try_with_environment(environment)?;
                Ok(self)
            }
            pub fn environment(&self) -> &BTreeMap<String, String> {
                self.config.environment()
            }
            pub fn try_new_with_journal(
                executable: PathBuf,
                limits: ProgramLimits,
                journal: std::sync::Arc<dyn ProgramDispatchJournal>,
            ) -> Result<Self> {
                let mut process = Self::try_new(executable, limits)?;
                process.config.journal = Some(journal);
                Ok(process)
            }
            /// Evaluate then drain accepted native calls and journal writes.
            /// Callers must retain the parent context until this await completes.
            /// Dropping the future kills the interpreter but cannot await native cleanup.
            pub async fn run(
                &self,
                program: &$program,
                view: ScopedToolbox,
                parent: Option<&ToolRunContext>,
                cancel: CancellationToken,
            ) -> Result<ProgramReport> {
                self.run_with_options(
                    program,
                    &ProgramRunOptions::try_new(ProgramRunOptionsData {
                        working_directory: None,
                        timeout: None,
                    })?,
                    view,
                    parent,
                    cancel,
                )
                .await
            }
            /// Override this call's timeout, capped at the checked host maximum.
            /// Deadlines do not bound journal opening or accepted native cleanup.
            pub async fn run_with_timeout(
                &self,
                program: &$program,
                timeout: &ProgramTimeout,
                view: ScopedToolbox,
                parent: Option<&ToolRunContext>,
                cancel: CancellationToken,
            ) -> Result<ProgramReport> {
                self.run_with_options(
                    program,
                    &ProgramRunOptions::try_new(ProgramRunOptionsData {
                        working_directory: None,
                        timeout: Some(*timeout),
                    })?,
                    view,
                    parent,
                    cancel,
                )
                .await
            }
            /// Execute with checked per-call cwd and timeout overrides. Neither
            /// choice changes the configured defaults or another concurrent run.
            /// The timeout is capped at the checked host maximum.
            pub async fn run_with_options(
                &self,
                program: &$program,
                options: &ProgramRunOptions,
                view: ScopedToolbox,
                parent: Option<&ToolRunContext>,
                cancel: CancellationToken,
            ) -> Result<ProgramReport> {
                process::run(&self.config, program.code(), options, view, parent, cancel).await
            }
        }
    };
}
/// Checked erasable TypeScript async function body. Syntax is checked by Node.js.
/// Each evaluation has a fresh interpreter; top-level await and return are allowed.
/// ```compile_fail
/// use kirin_program::TypeScriptProgram;
/// let program = TypeScriptProgram(String::new());
/// ```
/// Process configuration also cannot bypass its checked constructor.
/// ```compile_fail
/// use kirin_program::TypeScriptProcess;
/// let process = TypeScriptProcess {};
/// ```
pub struct TypeScriptProgram(String);
impl TypeScriptProgram {
    pub fn try_new(code: String) -> Result<Self> {
        PythonProgram::try_new(code).map(|program| Self(program.0))
    }
    pub fn code(&self) -> &str {
        &self.0
    }
}
process_adapter!(PythonProcess, PythonProgram, Python);
process_adapter!(TypeScriptProcess, TypeScriptProgram, TypeScript);

fn resolve_working_directory(directory: PathBuf) -> Result<PathBuf> {
    if !directory.is_absolute() {
        return Err(Error::Invalid(
            "absolute program working directory required".into(),
        ));
    }
    let directory = directory.canonicalize()?;
    if !directory.is_dir() {
        return Err(Error::Invalid(
            "existing program working directory required".into(),
        ));
    }
    Ok(directory)
}

fn validate_environment(environment: &BTreeMap<String, String>) -> Result<()> {
    let mut names = BTreeSet::new();
    let mut bytes = 0usize;
    if environment.len() > 128 {
        return Err(Error::Invalid("program environment".into()));
    }
    for (name, value) in environment {
        bytes = bytes
            .saturating_add(name.len())
            .saturating_add(value.len())
            .saturating_add(2);
        if name.is_empty()
            || name.contains(['\0', '='])
            || value.contains('\0')
            || !names.insert(name.to_ascii_uppercase())
            || bytes > 65_536
        {
            // Do not include configured values in validation errors.
            return Err(Error::Invalid("program environment".into()));
        }
    }
    Ok(())
}
