use super::{Record, SkillLayer};
use kirin_core::{Error, Result, valid_skill_name};

/// Host-owned reporting for partial and failed provider discovery attempts.
/// Called synchronously, in registration order within each attempt, without
/// registry/view/topology locks. Concurrent observations may call concurrently.
/// Implementations must return promptly and must not panic. Reentrant mutations
/// are allowed, but observing recursively can recurse without bound.
///
/// Reports describe attempts, including retries and attempts later cancelled or
/// superseded. Successful provider polls and cache hits emit nothing. This trusted host
/// hook receives registration metadata for the observing view; it is not a
/// subscriber API for untrusted tenants. Adapter error strings are never passed.
pub trait SkillDiagnosticSink: Send + Sync {
    fn report(&self, diagnostic: &SkillProviderDiagnostic);
}

pub(super) struct NoSkillDiagnostics;
impl SkillDiagnosticSink for NoSkillDiagnostics {
    fn report(&self, _: &SkillProviderDiagnostic) {}
}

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
    ToolDenied,
}
impl SkillProviderFailure {
    pub(super) fn from_error(error: &Error) -> Self {
        match error {
            Error::Invalid(_) => Self::Invalid,
            Error::Conflict => Self::Conflict,
            Error::Integrity => Self::Integrity,
            Error::Io(_) => Self::Io,
            Error::Json(_) => Self::Json,
            Error::Adapter(_) | Error::ContextLengthExceeded => Self::Adapter,
            Error::Transient => Self::Transient,
            Error::Cancelled | Error::ToolCancelledBeforeDispatch => Self::Cancelled,
            Error::ToolDefinitionChanged => Self::ToolDefinitionChanged,
            Error::ToolDenied(_) => Self::ToolDenied,
            Error::ToolPresented(presentation) => Self::from_error(presentation.cause()),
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
