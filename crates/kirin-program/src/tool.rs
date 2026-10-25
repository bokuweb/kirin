use super::*;
use async_trait::async_trait;
use kirin_core::{
    HarnessControl, ToolContext, ToolContextData, ToolPolicy, ToolResultData, ToolSpec, Toolbox,
    canonical_catalog, validate_arguments,
};
use kirin_runtime::{NativeTool, ToolOutput, ToolPresentation, ToolValueExecutor};
use serde_json::{Value, json};
use std::sync::Arc;

/// Host-only recording after the process and accepted child calls have drained.
/// Raw child results never enter model history through this hook. Implementations
/// own storage, redaction and cancellation cooperation. This settlement hook is
/// not a crash-durable, per-dispatch journal.
#[async_trait]
pub trait ProgramObserver: Send + Sync {
    async fn record(
        &self,
        call: &ToolCall,
        report: &ProgramReport,
        cancel: CancellationToken,
    ) -> Result<()>;
}
/// Model-facing Python `run_code` and its host-selected read-back tool.
/// Requires a mutation policy covering all process and nested effects. Approval
/// belongs to the engine/host; direct dispatch does not run engine approval.
/// ```compile_fail
/// use kirin_program::PythonToolbox;
/// let toolbox = PythonToolbox {};
/// ```
struct ProgramToolbox {
    view: ScopedToolbox,
    tool: NativeTool,
    interpreter: Interpreter,
}
impl ProgramToolbox {
    pub fn try_new(
        process: ProcessConfig,
        view: ScopedToolbox,
        policy: ToolPolicy,
        observer: Arc<dyn ProgramObserver>,
    ) -> Result<Self> {
        let interpreter = process.interpreter;
        if !matches!(policy, ToolPolicy::Mutation { .. }) {
            return Err(Error::Invalid(
                "program tool requires a mutation policy".into(),
            ));
        }
        let mut definition = ToolSpec::try_read(
            "run_code",
            json!({
                "type":"object", "additionalProperties":false,
                "required":["code","description"],
                "properties":{
                    "code":{"type":"string","minLength":1,"pattern":"\\S","maxLength":1_048_576},
                    "description":{"type":"string","minLength":1,"pattern":"\\S","maxLength":1024},
                    "cwd":{"type":"string","minLength":1,"maxLength":4096,"description":"Optional absolute existing working directory for this execution only. Omission uses the host-selected directory. This does not change filesystem authority or native tool contexts."},
                    "timeoutMs":{"type":"number","exclusiveMinimum":0,"description":format!(
                        "Positive elapsed-time budget in milliseconds, including nested tool and policy waits. Default: {} ms. Deployment maximum: {} ms. Larger requests are capped. Zero does not disable the deadline.",
                        process.limits.default_timeout().as_secs_f64() * 1000.0,
                        process.limits.maximum_timeout().as_secs_f64() * 1000.0
                    )}
                }
            }),
        )?
        .into_data();
        definition.description = format!(
            "Run {} with top-level await and the declared tools bindings. Print curated output{} and provide a short description of the work.",
            interpreter.label(),
            match interpreter {
                Interpreter::Python => "",
                Interpreter::TypeScript => " or return a JSON value",
            }
        );
        definition.policy = policy;
        definition.output_schema = Some(json!({
            "type":"object", "additionalProperties":false,
            "required":["status","stdout","stderr","error","output_truncated"],
            "properties":{
                "status":{"enum":["completed","failed","cancelled","timed_out"]},
                "stdout":{"type":"string"},"stderr":{"type":"string"},
                "value":{}, "error":{"type":["string","null"]},"output_truncated":{"type":"boolean"}
            }
        }));
        let tool = NativeTool::try_new(
            ToolSpec::try_new(definition)?,
            Arc::new(Body {
                process,
                view: view.clone(),
                observer,
            }),
            Arc::new(Output),
        )?;
        let tools = Self {
            view,
            tool,
            interpreter,
        };
        tools.current_catalog()?;
        tools.instructions()?;
        Ok(tools)
    }
    fn current_catalog(&self) -> Result<Vec<ToolSpec>> {
        let ToolPolicy::Mutation { verification, .. } = &self.tool.definition().policy else {
            return Err(Error::Integrity);
        };
        let sdk = self.view.try_python_sdk()?;
        let verifier = sdk
            .definitions()
            .iter()
            .find(|tool| tool.name == verification.tool && tool.policy.read_only() && !tool.local)
            .ok_or_else(|| {
                Error::Invalid(
                    "program verification must reference a visible hosted read tool".into(),
                )
            })?;
        canonical_catalog(vec![self.tool.definition().clone(), verifier.clone()])
    }
}
#[async_trait]
impl Toolbox for ProgramToolbox {
    fn check_call(&self, call: &ToolCall) -> Result<()> {
        if call.name == "run_code" {
            Ok(())
        } else {
            self.view.check_call(call)
        }
    }
    fn control_visible(&self, control: HarnessControl) -> bool {
        self.view.control_visible(control)
    }
    fn cache_epoch(&self) -> Result<u64> {
        self.view.cache_epoch()
    }
    fn instructions(&self) -> Result<String> {
        let text = match self.interpreter {
            Interpreter::Python => format!(
                "Python execution: run_code takes code and a short description. Use top-level await tools.name(args), or tools[\"name\"](args). Catch ToolCallError to recover from a failed binding. Print curated output; expressions and child values are not automatically displayed. Each call starts a fresh interpreter.\n{}",
                self.view.try_python_sdk()?.render(),
            ),
            Interpreter::TypeScript => format!(
                "TypeScript execution: run_code takes an erasable TypeScript async function body and a short description. Top-level await and return are supported; enum and namespace syntax are unsupported. Use await tools.name(args) or tools[\"name\"](args). Catch ToolCallError to recover from a failed binding. Use console.log for curated output or return a lossless JSON value; the optional value field distinguishes null from no return. Dynamic import is supported. Each call starts a fresh Node.js process.\n{}",
                self.view
                    .try_typescript_sdk(kirin_runtime::ProgramFormat::FunctionBody)?
                    .render(),
            ),
        };
        let text = format!(
            "{text}\nRelative paths use the host-selected working directory unless cwd supplies an absolute existing directory for this execution. The override does not persist into later calls or change native tool contexts or filesystem authority. The environment contains only host-selected variables; ambient host variables are not inherited. Output includes status, stdout, stderr and output_truncated. These static declarations are guidance, not code to execute."
        );
        if text.len() > 200_000 {
            return Err(Error::Invalid("program tool instructions too large".into()));
        }
        Ok(text)
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        self.current_catalog()
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        if self.current_catalog()?.iter().any(|tool| tool == expected) {
            Ok(())
        } else {
            Err(Error::ToolDefinitionChanged)
        }
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if expected.name != call.name {
            return Err(Error::ToolDefinitionChanged);
        }
        validate_arguments(expected, &call.arguments)?;
        self.check_definition(expected).await?;
        self.check_call(call)?;
        if call.name != "run_code" {
            return self.view.execute_checked(expected, call, cancel).await;
        }
        let result = self.tool.execute_checked(expected, call, cancel).await?;
        if result.is_error
            || result
                .value
                .as_ref()
                .is_none_or(|v| v["status"] == "completed")
        {
            return Ok(result);
        }
        // Failed programs retain their curated output and contexts, but cannot
        // carry a successful canonical value or conclude the agent turn.
        ToolResult::try_new(ToolResultData {
            is_error: true,
            value: None,
            concludes_turn: false,
            ..result.into_data()
        })
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        let definition = self
            .current_catalog()?
            .into_iter()
            .find(|t| t.name == call.name)
            .ok_or(Error::ToolDefinitionChanged)?;
        self.execute_checked(&definition, call, cancel).await
    }
}

struct Body {
    process: ProcessConfig,
    view: ScopedToolbox,
    observer: Arc<dyn ProgramObserver>,
}
#[async_trait]
impl ToolValueExecutor for Body {
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<Value> {
        Err(Error::Invalid(
            "program tool requires an execution context".into(),
        ))
    }
    async fn execute_in_context(
        &self,
        call: &ToolCall,
        cancel: CancellationToken,
        context: &ToolRunContext,
    ) -> Result<Value> {
        let program = PythonProgram::try_new(
            call.arguments["code"]
                .as_str()
                .ok_or_else(|| Error::Invalid("program source".into()))?
                .to_owned(),
        )?;
        let timeout = call
            .arguments
            .get("timeoutMs")
            .map(|value| {
                ProgramTimeout::try_from_millis(
                    value
                        .as_f64()
                        .ok_or_else(|| Error::Invalid("program timeout".into()))?,
                )
            })
            .transpose()?;
        let options = ProgramRunOptions::try_new(ProgramRunOptionsData {
            working_directory: call
                .arguments
                .get("cwd")
                .map(|value| {
                    value
                        .as_str()
                        .map(PathBuf::from)
                        .ok_or_else(|| Error::Invalid("program working directory".into()))
                })
                .transpose()?,
            timeout,
        })?;
        let report = process::run(
            &self.process,
            program.code(),
            &options,
            self.view.clone(),
            Some(context),
            cancel.clone(),
        )
        .await?;
        // Recording must survive failures while projecting aggregate contexts.
        // All accepted child calls have already settled at this point.
        let recorded = self.observer.record(call, &report, cancel).await.is_ok();
        for dispatch in report.dispatches() {
            let result = match dispatch.result() {
                Ok(result) => Some(result),
                Err(Error::ToolPresented(presentation)) => Some(presentation.result()),
                Err(_) => None,
            };
            if let Some(result) = result {
                if !result.is_error {
                    let images = result
                        .content
                        .iter()
                        .filter(|block| block["type"] == "image")
                        .cloned()
                        .collect::<Vec<_>>();
                    if !images.is_empty() {
                        context.defer_context(ToolContext::try_new(ToolContextData {
                            id: format!("{}:images", dispatch.call().id),
                            content: images,
                            source: json!({"kind":"ptc-mode"}),
                        })?)?;
                    }
                }
                for additional in &result.additional_contexts {
                    context.defer_context(additional.clone())?;
                }
            }
        }
        let mut value = summary(&report);
        if !recorded {
            value["status"] = json!("failed");
            value["error"] = json!("program report recording failed");
            value
                .as_object_mut()
                .expect("summary object")
                .remove("value");
        } else if *report.status() == ProgramStatus::Completed
            && report
                .dispatches()
                .iter()
                .any(|d| d.result().is_ok_and(|r| !r.is_error && r.concludes_turn))
        {
            context.conclude_turn()?;
        }
        Ok(value)
    }
}
fn prefix(text: &str, bytes: usize) -> &str {
    let mut end = text.len().min(bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}
fn summary(report: &ProgramReport) -> Value {
    // Model projection has a separate bound; the observer sees complete output.
    let stdout = prefix(report.stdout(), 64 * 1024);
    let stderr = prefix(report.stderr(), 64 * 1024 - stdout.len());
    let (status, error) = match report.status() {
        ProgramStatus::Completed => ("completed", None),
        ProgramStatus::Failed(error) => ("failed", Some(prefix(error, 4096))),
        ProgramStatus::Cancelled => ("cancelled", Some("program execution cancelled")),
        ProgramStatus::TimedOut => ("timed_out", Some("program execution timed out")),
    };
    let mut value = json!({"status":status,"stdout":stdout,"stderr":stderr,"error":error,
        "output_truncated":stdout.len() != report.stdout().len() || stderr.len() != report.stderr().len()});
    if let Some(returned) = report.returned_value() {
        let bytes = serde_json::to_vec(returned).expect("checked JSON").len();
        if bytes <= 64 * 1024 - stdout.len() - stderr.len() {
            value["value"] = returned.clone();
        } else {
            value["output_truncated"] = json!(true);
        }
    }
    value
}
struct Output;
impl ToolOutput for Output {
    fn render(&self, _: &Value, value: &Value) -> Result<ToolPresentation> {
        let text = serde_json::to_string(value)?;
        ToolPresentation::try_new(vec![json!({"type":"text","text":text})], None, Some(text))
    }
}

macro_rules! toolbox_adapter {
    ($name:ident, $process:ident) => {
        /// Model-facing run_code with shared checked dispatch, observation and effect policy.
        pub struct $name(ProgramToolbox);
        impl $name {
            pub fn try_new(
                process: $process,
                view: ScopedToolbox,
                policy: ToolPolicy,
                observer: Arc<dyn ProgramObserver>,
            ) -> Result<Self> {
                ProgramToolbox::try_new(process.config, view, policy, observer).map(Self)
            }
        }
        #[async_trait]
        impl Toolbox for $name {
            fn check_call(&self, call: &ToolCall) -> Result<()> {
                self.0.check_call(call)
            }
            fn control_visible(&self, control: HarnessControl) -> bool {
                self.0.control_visible(control)
            }
            fn cache_epoch(&self) -> Result<u64> {
                self.0.cache_epoch()
            }
            fn instructions(&self) -> Result<String> {
                self.0.instructions()
            }
            async fn catalog(&self) -> Result<Vec<ToolSpec>> {
                self.0.catalog().await
            }
            async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
                self.0.check_definition(expected).await
            }
            async fn execute_checked(
                &self,
                expected: &ToolSpec,
                call: &ToolCall,
                cancel: CancellationToken,
            ) -> Result<ToolResult> {
                self.0.execute_checked(expected, call, cancel).await
            }
            async fn execute(
                &self,
                call: &ToolCall,
                cancel: CancellationToken,
            ) -> Result<ToolResult> {
                self.0.execute(call, cancel).await
            }
        }
    };
}
toolbox_adapter!(PythonToolbox, PythonProcess);
toolbox_adapter!(TypeScriptToolbox, TypeScriptProcess);
