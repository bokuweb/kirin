use super::{Record, SkillLayer};
use kirin_core::{Error, Result, valid_skill_name};

/// A provider failure category without adapter messages, paths or credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillProviderFailure {
    Invalid,
    Conflict,
    Integrity,
    Io,
    Json,
    Adapter,
    Transient,
    Cancelled,
    ToolDefinitionChanged,
}
impl SkillProviderFailure {
    pub(super) fn from_error(error: &Error) -> Self {
        match error {
            Error::Invalid(_) => Self::Invalid,
            Error::Conflict => Self::Conflict,
            Error::Integrity => Self::Integrity,
            Error::Io(_) => Self::Io,
            Error::Json(_) => Self::Json,
            Error::Adapter(_) => Self::Adapter,
            Error::Transient => Self::Transient,
            Error::Cancelled => Self::Cancelled,
            Error::ToolDefinitionChanged => Self::ToolDefinitionChanged,
        }
    }
}

/// Partial discovery can still contribute candidates; failed discovery cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillProviderDiagnosticKind {
    Incomplete,
    Failed(SkillProviderFailure),
}

/// One exact provider registration's problem in the returned observation.
/// Instances are minted from validated registrations, never adapter error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillProviderDiagnostic {
    provider: String,
    layer: SkillLayer,
    registration_id: u64,
    kind: SkillProviderDiagnosticKind,
}
impl SkillProviderDiagnostic {
    pub(super) fn try_new(record: &Record, kind: SkillProviderDiagnosticKind) -> Result<Self> {
        if !valid_skill_name(&record.name) || record.id == 0 {
            return Err(Error::Invalid("skill diagnostic registration".into()));
        }
        Ok(Self {
            provider: record.name.clone(),
            layer: record.layer.clone(),
            registration_id: record.id,
            kind,
        })
    }
    pub fn provider(&self) -> &str {
        &self.provider
    }
    pub fn layer(&self) -> &SkillLayer {
        &self.layer
    }
    /// Unique within this registry, including after same-name replacement.
    pub fn registration_id(&self) -> u64 {
        self.registration_id
    }
    pub fn kind(&self) -> SkillProviderDiagnosticKind {
        self.kind
    }
}
