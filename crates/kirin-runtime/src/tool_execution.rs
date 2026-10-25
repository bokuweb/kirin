//! Immutable dispatch identity; correlation metadata never grants dispatch authority.
use kirin_core::{Error, Result, ScopePath, ToolCall, ToolSpec, canonical_tool_definition};
use std::{fmt, sync::Arc};

/// Opaque, process-local identity. Equal call IDs still mint distinct tokens.
/// Tokens cannot be constructed, serialized or used to dispatch a tool.
#[derive(Clone)]
pub struct ToolExecutionToken(Arc<()>);
impl PartialEq for ToolExecutionToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for ToolExecutionToken {}
impl fmt::Debug for ToolExecutionToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ToolExecutionToken(..)")
    }
}

/// Checked execution snapshot, minted once before validation against the tool's
/// argument schema and before policies. Read-only clones remain usable after
/// settlement. The composition scope identifies the caller's routing view, not
/// the registering owner or a persisted session authorization capability.
#[derive(Clone, Debug)]
pub struct ToolExecution(Arc<Identity>);
#[derive(Debug)]
struct Identity {
    token: ToolExecutionToken,
    call: ToolCall,
    definition: Option<ToolSpec>,
    scope: Option<ScopePath>,
}
impl ToolExecution {
    pub(crate) fn try_new(
        call: &ToolCall,
        definition: Option<&ToolSpec>,
        scope: Option<&ScopePath>,
    ) -> Result<Self> {
        call.validate()?;
        let definition = definition
            .cloned()
            .map(canonical_tool_definition)
            .transpose()?;
        if definition.as_ref().is_some_and(|d| d.name != call.name) {
            return Err(Error::Invalid("tool execution definition mismatch".into()));
        }
        Ok(Self(Arc::new(Identity {
            token: ToolExecutionToken(Arc::new(())),
            call: call.clone(),
            definition,
            scope: scope.cloned(),
        })))
    }
    pub fn token(&self) -> &ToolExecutionToken {
        &self.0.token
    }
    pub fn call(&self) -> &ToolCall {
        &self.0.call
    }
    /// Captured route definition, absent when no visible route was admitted.
    pub fn definition(&self) -> Option<&ToolSpec> {
        self.0.definition.as_ref()
    }
    /// None for standalone native execution; Some(empty) for a global view.
    pub fn scope(&self) -> Option<&ScopePath> {
        self.0.scope.as_ref()
    }
}
