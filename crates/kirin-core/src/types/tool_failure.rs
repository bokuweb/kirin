use super::{Error, Result, ToolResult};

/// A checked failure presentation cannot turn an error into success or erase
/// the original cause used for retries and mutation verification.
#[derive(Debug)]
pub struct ToolFailurePresentation {
    cause: Box<Error>,
    result: ToolResult,
}
impl ToolFailurePresentation {
    pub fn try_new(cause: Error, result: ToolResult) -> Result<Self> {
        result.validate()?;
        if !result.is_error {
            return Err(Error::Invalid(
                "tool failure presentation requires an error result".into(),
            ));
        }
        let (cause, _) = cause.into_tool_parts();
        Ok(Self {
            cause: Box::new(cause),
            result,
        })
    }
    pub fn cause(&self) -> &Error {
        &self.cause
    }
    pub fn result(&self) -> &ToolResult {
        &self.result
    }
    pub fn into_parts(self) -> (Error, ToolResult) {
        (*self.cause, self.result)
    }
}
impl std::fmt::Display for ToolFailurePresentation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cause.fmt(f)
    }
}
impl Error {
    pub fn tool_cause(&self) -> &Error {
        match self {
            Self::ToolPresented(presentation) => presentation.cause(),
            error => error,
        }
    }
    pub fn into_tool_parts(self) -> (Error, Option<ToolResult>) {
        match self {
            Self::ToolPresented(presentation) => {
                let (cause, result) = presentation.into_parts();
                (cause, Some(result))
            }
            error => (error, None),
        }
    }
    /// Adapter guarantee, preserved through checked presentation changes.
    pub fn guarantees_no_tool_dispatch(&self) -> bool {
        matches!(
            self.tool_cause(),
            Self::ToolDenied(_) | Self::ToolDefinitionChanged | Self::ToolCancelledBeforeDispatch
        )
    }
}
