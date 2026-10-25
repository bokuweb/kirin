//! Pure, checked projections from tool definitions to program SDK declarations.
mod python;
mod typescript;
use kirin_core::{Error, Result, ToolSpec, canonical_tool_definition};
pub use python::schema_to_python;
use std::collections::BTreeSet;
pub use typescript::schema_to_typescript;

/// Syntax supported by the evaluator mounted by the host. This selection does
/// not install an evaluator or grant any tool execution authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramFormat {
    FunctionBody,
    Repl,
}

/// An immutable SDK snapshot. Construction validates each visible definition,
/// rejects duplicate names and canonicalizes definitions before projection.
/// `run_code` itself is excluded. Missing output contracts render as `unknown`;
/// wider JSON Schema constructs also degrade to `unknown`, never a guessed type.
pub struct TypeScriptSdk {
    definitions: Vec<ToolSpec>,
    text: String,
}
impl TypeScriptSdk {
    pub fn try_new(definitions: Vec<ToolSpec>, format: ProgramFormat) -> Result<Self> {
        let definitions = checked_definitions(definitions)?;
        let text = typescript::render(&definitions, format);
        Ok(Self { definitions, text })
    }
    pub fn render(&self) -> &str {
        &self.text
    }
    /// Captured contracts for checked dispatch, not a current authorization.
    pub fn definitions(&self) -> &[ToolSpec] {
        &self.definitions
    }
}

/// Immutable Python SDK declarations. Types are advisory static stubs: hosts
/// must provide compatible bindings and checked live dispatch independently.
pub struct PythonSdk {
    definitions: Vec<ToolSpec>,
    text: String,
}
impl PythonSdk {
    pub fn try_new(definitions: Vec<ToolSpec>) -> Result<Self> {
        let definitions = checked_definitions(definitions)?;
        let text = python::render(&definitions);
        Ok(Self { definitions, text })
    }
    pub fn render(&self) -> &str {
        &self.text
    }
    /// Captured contracts for checked dispatch, not a current authorization.
    pub fn definitions(&self) -> &[ToolSpec] {
        &self.definitions
    }
}

fn checked_definitions(definitions: Vec<ToolSpec>) -> Result<Vec<ToolSpec>> {
    let mut names = BTreeSet::new();
    let mut definitions = definitions
        .into_iter()
        .map(|tool| {
            if !names.insert(tool.name.clone()) {
                return Err(Error::Invalid("tool catalog".into()));
            }
            canonical_tool_definition(tool)
        })
        .collect::<Result<Vec<_>>>()?;
    definitions.retain(|tool| tool.name != "run_code");
    definitions.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(definitions)
}
