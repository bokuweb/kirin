use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

/// Raw `*Data` values are untrusted DTOs. Domain instances can only be built
/// through `try_new`/`TryFrom` or validated deserialization, and expose no mutation.
macro_rules! validated_type {
    ($(#[$meta:meta])* $name:ident, $raw:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Serialize)]
        #[serde(transparent)]
        pub struct $name {
            data: $raw,
        }
        impl $name {
            pub fn try_new(data: $raw) -> Result<Self> {
                Validate::check(&data)?;
                Ok(Self { data })
            }
            pub fn validate(&self) -> Result<()> {
                Validate::check(&self.data)
            }
            pub fn into_data(self) -> $raw {
                self.data
            }
            pub fn to_data(&self) -> $raw {
                self.data.clone()
            }
        }
        impl std::ops::Deref for $name {
            type Target = $raw;
            fn deref(&self) -> &$raw {
                &self.data
            }
        }
        impl TryFrom<$raw> for $name {
            type Error = Error;
            fn try_from(data: $raw) -> Result<Self> {
                Self::try_new(data)
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                Self::try_new($raw::deserialize(deserializer)?).map_err(serde::de::Error::custom)
            }
        }
        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                serde_json::to_value(self).expect("serializable")
                    == serde_json::to_value(other).expect("serializable")
            }
        }
    };
}
mod tool_failure;
pub use tool_failure::*;
mod json_depth;
pub(crate) use json_depth::{MAX_JSON_DEPTH, bounded_json_depth, bounded_json_depth_at};
mod json_budget;
use json_budget::bounded_json_encoded;
pub(crate) use json_budget::remaining_json_bytes;
mod tool_result;
pub use tool_result::*;
mod pending_verification;
mod tool_context;
pub use tool_context::*;
mod session_projection;
pub use session_projection::*;
mod session_corpus;
pub use session_corpus::*;
mod session_observation;
pub use session_observation::*;
mod session_history;
pub use session_history::*;
mod message_search;
pub use message_search::*;
mod session_search;
pub use session_search::*;

trait Validate {
    fn check(&self) -> Result<()>;
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("checkpoint conflict")]
    Conflict,
    #[error("checkpoint integrity failure")]
    Integrity,
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("adapter: {0}")]
    Adapter(String),
    #[error("transient adapter failure")]
    Transient,
    /// The model rejected the request because its context window was exceeded.
    /// Retry only after reducing the model input, never as a transient failure.
    #[error("model context window exceeded")]
    ContextLengthExceeded,
    #[error("cancelled")]
    Cancelled,
    /// Cancellation settled before any tool body was dispatched. Adapters must
    /// never return this after an external effect may have occurred.
    #[error("tool cancelled before dispatch")]
    ToolCancelledBeforeDispatch,
    /// The adapter guarantees no request was dispatched under the stale definition.
    #[error("tool definition changed before dispatch")]
    ToolDefinitionChanged,
    /// Policy rejected the call before dispatch; no external effect occurred.
    #[error("tool denied: {0}")]
    ToolDenied(ToolDenial),
    /// Checked model-facing failure with the original dispatch/retry authority.
    #[error("{0}")]
    ToolPresented(Box<ToolFailurePresentation>),
}
pub type Result<T> = std::result::Result<T, Error>;
pub fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn fingerprint(name: &str, args: &Value) -> String {
    digest(serde_json::to_vec(&(name, args)).expect("JSON values serialize"))
}

/// A bounded, single-line policy reason, validated on construction and decoding.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct ToolDenial(String);
impl ToolDenial {
    pub fn try_new(reason: impl Into<String>) -> Result<Self> {
        let reason = reason.into();
        if reason.trim().is_empty()
            || reason.len() > 1024
            || reason
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err(Error::Invalid("tool denial reason".into()));
        }
        Ok(Self(reason))
    }
    pub fn reason(&self) -> &str {
        &self.0
    }
}
impl std::fmt::Display for ToolDenial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl<'de> Deserialize<'de> for ToolDenial {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Self::try_new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScopeData {
    pub principal: String,
    pub tenant: String,
    pub session: String,
}
validated_type!(Scope, ScopeData);
impl Scope {
    pub fn key(&self) -> Result<String> {
        if [&self.principal, &self.tenant, &self.session]
            .iter()
            .any(|s| s.is_empty() || s.len() > 512)
        {
            return Err(Error::Invalid("scope".into()));
        }
        Ok(digest(serde_json::to_vec(self)?))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToolCallData {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}
validated_type!(ToolCall, ToolCallData);
impl ToolCall {
    pub fn try_call(id: &str, name: &str, arguments: Value) -> Result<Self> {
        Self::try_new(ToolCallData {
            id: id.into(),
            name: name.into(),
            arguments,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "role", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageData {
    User {
        text: String,
    },
    /// Tool-produced user context with immutable identity, source and blocks.
    ToolContext {
        context: ToolContext,
    },
    /// Harness-authored availability, projected as a user message by model adapters.
    SkillCatalog {
        catalog: SkillCatalog,
    },
    Assistant {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replay: Option<AssistantReplay>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<ModelReasoning>,
        #[serde(default)]
        calls: Vec<ToolCall>,
    },
    Tool {
        call_id: String,
        result: ToolResult,
        read_only: bool,
    },
    Context {
        text: String,
    },
}
validated_type!(
/// A message whose local invariants have been checked. History ordering and
/// tool-result pairing are checked separately by `validate_messages`.
///
/// ```compile_fail
/// use kirin_core::Message;
/// let message = Message::User { text: "unchecked".into() };
/// ```
///
/// ```compile_fail
/// use kirin_core::{Message, MessageData};
/// let mut message = Message::try_new(MessageData::User { text: "checked".into() }).unwrap();
/// if let MessageData::User { text } = &mut *message {
///     text.clear();
/// }
/// ```
Message, MessageData);
impl AsRef<MessageData> for Message {
    fn as_ref(&self) -> &MessageData {
        &self.data
    }
}
impl Validate for MessageData {
    fn check(&self) -> Result<()> {
        match self {
            Self::Assistant {
                text,
                replay,
                reasoning,
                calls,
            } => {
                let mut ids = BTreeSet::new();
                invalid_if(
                    calls.len() > 128 || calls.iter().any(|call| !ids.insert(&call.id)),
                    "assistant message calls",
                )?;
                if let Some(replay) = replay {
                    replay.validate_projection(text, reasoning.as_ref(), calls)?;
                }
                Ok(())
            }
            Self::Tool { call_id, .. } => invalid_if(
                call_id.is_empty() || call_id.len() > 256 || call_id.chars().any(char::is_control),
                "tool message call id",
            ),
            _ => Ok(()),
        }
    }
}
/// Host-authored verification, never inferred from an untrusted tool annotation.
/// Values containing {"$args":"/pointer"} or {"$result":"/pointer"} are bound at dispatch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VerificationData {
    pub tool: String,
    pub arguments: Value,
    /// JSON pointer -> expected value in structured read-back content.
    pub expected: BTreeMap<String, Value>,
}
validated_type!(Verification, VerificationData);
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolPolicy {
    ReadOnly {
        #[serde(default)]
        poll: bool,
    },
    Mutation {
        #[serde(default = "yes")]
        approval: bool,
        verification: Verification,
    },
}
fn yes() -> bool {
    true
}
impl ToolPolicy {
    pub fn read_only(&self) -> bool {
        matches!(self, Self::ReadOnly { .. })
    }
    pub fn poll(&self) -> bool {
        matches!(self, Self::ReadOnly { poll: true })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ToolSpecData {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    pub policy: ToolPolicy,
    #[serde(default)]
    pub local: bool,
}
validated_type!(ToolSpec, ToolSpecData);
impl ToolSpec {
    pub fn try_read(name: &str, input_schema: Value) -> Result<Self> {
        Self::try_new(ToolSpecData {
            name: name.into(),
            description: String::new(),
            input_schema,
            output_schema: None,
            policy: ToolPolicy::ReadOnly { poll: false },
            local: false,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskStepData {
    pub description: String,
    pub status: StepStatus,
}
validated_type!(TaskStep, TaskStepData);
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskStateData {
    pub goal: String,
    pub steps: Vec<TaskStep>,
}
validated_type!(TaskState, TaskStateData);
impl TaskState {
    pub fn complete(&self) -> bool {
        self.steps.iter().all(|s| s.status == StepStatus::Completed)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PendingState {
    Unstarted,
    Started,
    Approval { intent: String },
    Local { token: String },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingCallData {
    pub call: ToolCall,
    pub state: PendingState,
}
validated_type!(PendingCall, PendingCallData);
impl PendingCall {
    pub fn try_with_state(&self, state: PendingState) -> Result<Self> {
        let mut data = self.to_data();
        data.state = state;
        Self::try_new(data)
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct PendingVerificationData {
    pub mutation_id: String,
    pub verification: Verification,
    pub arguments: Value,
    /// A successful receipt, including an explicit JSON null. None leaves
    /// references to the mutation result unresolved.
    pub result: Option<Value>,
}
validated_type!(PendingVerification, PendingVerificationData);
impl PendingVerification {
    pub fn try_with_result(&self, result: Value) -> Result<Self> {
        let mut data = self.to_data();
        data.result = Some(result);
        Self::try_new(data)
    }
}
/// Host-resolved working directory and stable composition identity. These are
/// opaque identities; the core neither resolves paths nor reads host configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionBindingData {
    pub cwd: String,
    pub profile: String,
}
validated_type!(SessionBinding, SessionBindingData);
impl Validate for SessionBindingData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.cwd.trim().is_empty()
                || self.cwd.len() > 32_768
                || self.cwd.chars().any(char::is_control)
                || self.profile.len() != 64
                || !self
                    .profile
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "session binding",
        )
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    Create,
    Adopt,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionAdmissionData {
    pub mode: SessionMode,
    pub binding: SessionBinding,
}
validated_type!(SessionAdmission, SessionAdmissionData);
impl SessionAdmission {
    /// Validate a loaded checkpoint against this admission, or stage a new bound
    /// checkpoint. This does not persist or acquire write ownership.
    pub fn try_checkpoint(&self, saved: Option<Checkpoint>) -> Result<Checkpoint> {
        match (self.mode, saved) {
            (SessionMode::Create, Some(_)) => Err(Error::Conflict),
            (SessionMode::Adopt, None) => Err(Error::Invalid("unknown session".into())),
            (SessionMode::Adopt, Some(cp)) => {
                let binding = cp
                    .session_binding
                    .as_ref()
                    .ok_or_else(|| Error::Invalid("session has no admission binding".into()))?;
                if binding.cwd != self.binding.cwd {
                    return Err(Error::Invalid("session working directory mismatch".into()));
                }
                if binding.profile != self.binding.profile {
                    return Err(Error::Invalid("session profile mismatch".into()));
                }
                Ok(cp)
            }
            (SessionMode::Create, None) => Checkpoint::try_new(CheckpointData {
                session_binding: Some(self.binding.clone()),
                ..Default::default()
            }),
        }
    }
}
impl Validate for SessionAdmissionData {
    fn check(&self) -> Result<()> {
        self.binding.validate()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CheckpointData {
    pub revision: u64,
    /// Logical identity for catalog discovery. Legacy checkpoints omit it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_scope: Option<Scope>,
    /// Unix milliseconds captured at initial creation; unknown for legacy state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
    /// Durable invocation counter; old checkpoints start at zero.
    pub turn: u64,
    /// Boundaries for the latest turn, atomically persisted with its state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_journal: Option<RunJournal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_binding: Option<SessionBinding>,
    pub messages: Vec<Message>,
    /// Survives compaction so a republished catalog is marked as a replacement.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skill_catalog_published: bool,
    pub pending: BTreeMap<String, PendingCall>,
    /// Await completion of the current tool batch before adding user messages.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queued_tool_contexts: Vec<ToolContext>,
    /// A committed tool requested turn completion; pending work still drains.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tool_conclusion_pending: bool,
    /// Outstanding checks in next-attempt order.
    pub verifications: Vec<PendingVerification>,
    pub task: Option<TaskState>,
    pub active_skills: BTreeMap<String, String>,
    pub skill_origins: BTreeMap<String, SkillOrigin>,
    pub context_digest: String,
    pub extensions: BTreeMap<String, Value>,
    pub last_input_tokens: u64,
}
validated_type!(Checkpoint, CheckpointData);
impl Checkpoint {
    /// Bind identity and, only for a new uncommitted session, its creation time.
    /// Restoring a legacy committed checkpoint never invents a creation timestamp.
    pub fn try_bind_session(&self, scope: &Scope) -> Result<Self> {
        if self
            .session_scope
            .as_ref()
            .is_some_and(|saved| saved != scope)
        {
            return Err(Error::Integrity);
        }
        let mut data = self.to_data();
        data.session_scope = Some(scope.clone());
        if data.revision == 0 && data.created_at_ms.is_none() {
            let elapsed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| Error::Invalid("session creation clock".into()))?;
            data.created_at_ms = Some(
                u64::try_from(elapsed.as_millis())
                    .map_err(|_| Error::Invalid("session creation clock".into()))?,
            );
        }
        Self::try_new(data)
    }
}

/// Exact durable-session lookup. None selects the latest committed revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionQueryData {
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}
validated_type!(SessionQuery, SessionQueryData);
impl Validate for SessionQueryData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        invalid_if(self.revision == Some(0), "session revision")
    }
}

/// Detached committed checkpoint. It contains no tentative observations and does
/// not imply that an unfinished tool call has been repaired or is safe to retry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionSnapshotData {
    pub scope: Scope,
    pub checkpoint: Checkpoint,
}
validated_type!(SessionSnapshot, SessionSnapshotData);
impl Validate for SessionSnapshotData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        self.checkpoint.validate()?;
        invalid_if(
            self.checkpoint
                .session_scope
                .as_ref()
                .is_some_and(|s| s != &self.scope),
            "session snapshot scope",
        )?;
        invalid_if(
            self.checkpoint.revision == 0,
            "uncommitted session snapshot",
        )
    }
}

/// Durable catalog query. Filter fields are ANDed; each optional list is ORed,
/// with an empty list matching nothing. Ranges are inclusive. The cursor is an
/// exclusive (creation time, ID) or ID cursor within one principal/tenant.
/// IDs break ties in ascending UTF-8 order; unknown times sort last.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionListQueryData {
    pub principal: String,
    pub tenant: String,
    pub session_ids: Option<Vec<String>>,
    /// None in a list matches an unbound session; strings match exact cwd values.
    pub cwds: Option<Vec<Option<String>>>,
    pub min_turn: Option<u64>,
    pub max_turn: Option<u64>,
    #[serde(default)]
    pub created_from_ms: Option<u64>,
    #[serde(default)]
    pub created_to_ms: Option<u64>,
    #[serde(default)]
    pub order: SessionOrder,
    pub after: Option<String>,
    /// With CreatedNewest, the preceding page's timestamp (None means unknown).
    #[serde(default)]
    pub after_created_at_ms: Option<u64>,
    pub limit: usize,
}
validated_type!(SessionListQuery, SessionListQueryData);
impl Validate for SessionListQueryData {
    fn check(&self) -> Result<()> {
        Scope::try_new(ScopeData {
            principal: self.principal.clone(),
            tenant: self.tenant.clone(),
            session: "catalog".into(),
        })?;
        invalid_if(
            !(1..=1000).contains(&self.limit)
                || matches!((self.min_turn, self.max_turn), (Some(a), Some(b)) if a > b)
                || matches!((self.created_from_ms, self.created_to_ms), (Some(a), Some(b)) if a > b)
                || (self.after_created_at_ms.is_some()
                    && (self.after.is_none() || self.order == SessionOrder::SessionId))
                || self
                    .after
                    .as_ref()
                    .is_some_and(|s| s.trim().is_empty() || s.len() > 512)
                || self.session_ids.as_ref().is_some_and(|ids| {
                    ids.len() > 1000 || ids.iter().any(|s| s.trim().is_empty() || s.len() > 512)
                })
                || self.cwds.as_ref().is_some_and(|cwds| {
                    cwds.len() > 1000 || cwds.iter().flatten().any(|s| !valid_session_cwd(s))
                }),
            "session list query",
        )
    }
}
impl SessionListQuery {
    pub fn matches(&self, session: &SessionSummary) -> bool {
        self.matches_metadata(
            &session.scope,
            session.turn,
            &session.cwd,
            session.created_at_ms,
        )
    }
    fn matches_metadata(
        &self,
        scope: &Scope,
        turn: u64,
        cwd: &Option<String>,
        created_at_ms: Option<u64>,
    ) -> bool {
        scope.principal == self.principal
            && scope.tenant == self.tenant
            && self.after.as_ref().is_none_or(|id| match self.order {
                SessionOrder::SessionId => scope.session > *id,
                SessionOrder::CreatedNewest => {
                    created_at_ms < self.after_created_at_ms
                        || (created_at_ms == self.after_created_at_ms && scope.session > *id)
                }
            })
            && self
                .session_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(&scope.session))
            && self.cwds.as_ref().is_none_or(|cwds| cwds.contains(cwd))
            && self.min_turn.is_none_or(|min| turn >= min)
            && self.max_turn.is_none_or(|max| turn <= max)
            && self
                .created_from_ms
                .is_none_or(|min| created_at_ms.is_some_and(|time| time >= min))
            && self
                .created_to_ms
                .is_none_or(|max| created_at_ms.is_some_and(|time| time <= max))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionSummaryData {
    pub scope: Scope,
    pub revision: u64,
    pub turn: u64,
    pub cwd: Option<String>,
    #[serde(default)]
    pub created_at_ms: Option<u64>,
}
validated_type!(SessionSummary, SessionSummaryData);
impl Validate for SessionSummaryData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        invalid_if(
            self.revision == 0 || self.cwd.as_ref().is_some_and(|s| !valid_session_cwd(s)),
            "session summary",
        )
    }
}
fn valid_session_cwd(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 32_768 && !s.chars().any(char::is_control)
}

/// Detached per-session head observations, not a transaction over the catalog.
/// A concurrent insert/update can change the next page; no live projection or
/// repair is performed. Legacy checkpoints without identity are not discoverable.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionPageData {
    pub sessions: Vec<SessionSummary>,
    pub next_after: Option<String>,
    #[serde(default)]
    pub next_after_created_at_ms: Option<u64>,
    #[serde(default)]
    pub order: SessionOrder,
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionOrder {
    #[default]
    SessionId,
    /// Known creation times descending, then unknown times; ties use UTF-8 IDs.
    CreatedNewest,
}
impl SessionOrder {
    fn compare(self, a: &SessionSummary, b: &SessionSummary) -> std::cmp::Ordering {
        match self {
            Self::SessionId => a.scope.session.cmp(&b.scope.session),
            Self::CreatedNewest => b
                .created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| a.scope.session.cmp(&b.scope.session)),
        }
    }
}
validated_type!(SessionPage, SessionPageData);
impl Validate for SessionPageData {
    fn check(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        for session in &self.sessions {
            session.validate()?;
            invalid_if(
                !ids.insert(&session.scope.session),
                "duplicate session summary",
            )?;
        }
        invalid_if(
            self.sessions.len() > 1000
                || self.sessions.windows(2).any(|pair| {
                    pair[0].scope.principal != pair[1].scope.principal
                        || pair[0].scope.tenant != pair[1].scope.tenant
                        || self.order.compare(&pair[0], &pair[1]) != std::cmp::Ordering::Less
                })
                || self
                    .next_after
                    .as_ref()
                    .is_some_and(|id| self.sessions.last().is_none_or(|s| &s.scope.session != id)),
            "session page",
        )?;
        invalid_if(
            match (self.order, self.next_after.as_ref()) {
                (SessionOrder::CreatedNewest, Some(_)) => {
                    self.next_after_created_at_ms
                        != self.sessions.last().and_then(|s| s.created_at_ms)
                }
                _ => self.next_after_created_at_ms.is_some(),
            },
            "session page cursor",
        )
    }
}
/// A valid committed prefix of the latest turn's lifecycle. Historical turns
/// remain in immutable checkpoint revisions; this is not a general session log.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunJournalData {
    pub events: Vec<RunLifecycle>,
}
validated_type!(RunJournal, RunJournalData);
impl Validate for RunJournalData {
    fn check(&self) -> Result<()> {
        crate::run_journal::validate(self)
    }
}
impl Checkpoint {
    /// Repair uncertain tools without closing an owned live turn. Approval and
    /// local-result waits remain pending; no external operation is dispatched.
    pub fn repair_interrupted_tools(&mut self) -> usize {
        let ids: Vec<_> = self
            .pending_in_proposal_order()
            .filter(|p| matches!(p.state, PendingState::Started | PendingState::Unstarted))
            .map(|p| p.call.id.clone())
            .collect();
        let mut data = self.to_data();
        for id in &ids {
            let p = data.pending.remove(id).expect("existing pending");
            let code = if matches!(p.state, PendingState::Started) {
                "TOOL_OUTCOME_UNKNOWN: verify external state before retrying"
            } else {
                "TOOL_NOT_STARTED: safe to reconsider"
            };
            data.messages.push(
                Message::try_new(MessageData::Tool {
                    call_id: id.clone(),
                    result: ToolResult::error(code),
                    read_only: false,
                })
                .expect("repaired call identity was validated on admission"),
            );
        }
        data.flush_tool_contexts();
        *self = Self::try_new(data).expect("repair preserves checkpoint invariants");
        ids.len()
    }
    /// Repair uncertain tools first, then close the interrupted step and turn.
    /// Returns the number of inserted tool results and lifecycle boundaries.
    pub fn repair_interrupted(&mut self) -> usize {
        let mut inserted = self.repair_interrupted_tools();
        let mut data = self.to_data();
        if let Some(journal) = &data.run_journal {
            let (repaired, count) = journal.repair_interrupted();
            data.run_journal = Some(repaired);
            inserted += count;
        }
        *self = Self::try_new(data).expect("repair preserves checkpoint invariants");
        inserted
    }
}
/// Tool batches must be fully settled before the next user/assistant message.
pub fn validate_messages(messages: &[Message], allow_pending: bool) -> Result<()> {
    validate_message_history(messages, allow_pending).map(|_| ())
}

// Messages already enforce their local invariants at construction. Scan only
// aggregate ordering/identity here, retaining borrowed calls for checkpoint
// comparison rather than cloning arguments or rescanning settled history.
fn validate_message_history(
    messages: &[Message],
    allow_pending: bool,
) -> Result<BTreeMap<&str, &ToolCall>> {
    let mut seen = BTreeSet::new();
    let mut pending = BTreeMap::new();
    for m in messages {
        match m.as_ref() {
            MessageData::Assistant { calls, .. } => {
                if !pending.is_empty() {
                    return Err(Error::Invalid("unsettled tool batch".into()));
                }
                for c in calls {
                    if !seen.insert(c.id.as_str()) {
                        return Err(Error::Invalid("duplicate or empty call id".into()));
                    }
                    pending.insert(c.id.as_str(), c);
                }
            }
            MessageData::Tool { call_id, .. } => {
                if pending.remove(call_id.as_str()).is_none() {
                    return Err(Error::Invalid("orphan tool result".into()));
                }
            }
            _ if !pending.is_empty() => {
                return Err(Error::Invalid("interrupted tool batch".into()));
            }
            _ => {}
        }
    }
    if !allow_pending && !pending.is_empty() {
        return Err(Error::Invalid("unresolved tool call".into()));
    }
    Ok(pending)
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetData {
    pub model_turns: u32,
    pub tool_calls: u32,
    pub mutations: u32,
    pub same_call: u32,
    pub consecutive_errors: u32,
    pub no_progress: u32,
    pub read_calls_per_tool: u32,
    pub read_retries: u32,
    pub model_retries: u32,
    pub tool_timeout_ms: u64,
    pub wall_time_ms: u64,
    pub finalization_ms: u64,
    pub history_messages: usize,
    pub context_tokens: u64,
    pub summary_chars: usize,
    pub tool_result_chars: usize,
    pub prune_threshold: usize,
    pub prune_head: usize,
    pub prune_tail: usize,
    pub prune_min_reclaim: usize,
}
validated_type!(Budget, BudgetData);
impl Default for BudgetData {
    fn default() -> Self {
        Self {
            model_turns: 18,
            tool_calls: 128,
            mutations: 50,
            same_call: 4,
            consecutive_errors: 5,
            no_progress: 2,
            read_calls_per_tool: 50,
            read_retries: 2,
            model_retries: 2,
            tool_timeout_ms: 60_000,
            wall_time_ms: 780_000,
            finalization_ms: 30_000,
            history_messages: 24,
            context_tokens: 120_000,
            summary_chars: 4000,
            tool_result_chars: 120_000,
            prune_threshold: 8192,
            prune_head: 4096,
            prune_tail: 1024,
            prune_min_reclaim: 16384,
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProgressData {
    pub model_turns: u32,
    pub tool_calls: u32,
    pub mutations: u32,
    pub retries: u32,
    pub cache_hits: u32,
    pub compactions: u32,
}
validated_type!(Progress, ProgressData);
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Termination {
    FinalResponse,
    /// A successful tool ended the turn without synthesizing an assistant answer.
    ToolConcluded,
    ModelOutputLimit,
    NoProgress,
    ApprovalPending,
    LocalToolPending,
    BudgetExhausted,
    Cancelled,
    FatalError,
    /// A persisted turn was closed during crash recovery.
    Interrupted,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResultData {
    /// Outstanding checks in next-attempt order.
    #[serde(default)]
    pub verifications: Vec<PendingVerification>,
    pub output: String,
    pub termination: Termination,
    pub budget_exhausted_by: Option<String>,
    pub revision: u64,
    pub progress: Progress,
    pub pending: Vec<PendingCall>,
    pub task: Option<TaskState>,
    pub extensions: BTreeMap<String, Value>,
}
validated_type!(RunResult, RunResultData);
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRequestData {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_output_tokens: u32,
}
validated_type!(ModelRequest, ModelRequestData);
/// Settled textual reasoning kept separate from answer text for faithful model replay.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelReasoningData {
    pub text: String,
}
validated_type!(ModelReasoning, ModelReasoningData);
impl Validate for ModelReasoningData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.text.is_empty() || self.text.len() > 4_000_000,
            "model reasoning",
        )
    }
}
/// Provider-reported usage. Optional buckets stay unknown when absent.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelUsageData {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}
validated_type!(ModelUsage, ModelUsageData);
impl Validate for ModelUsageData {
    fn check(&self) -> Result<()> {
        // Counts are independent provider buckets; no absent bucket is inferred.
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFinish {
    #[default]
    Complete,
    MaxTokens,
}
impl ModelFinish {
    fn is_complete(&self) -> bool {
        *self == Self::Complete
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelResponseData {
    pub text: String,
    #[serde(default, skip_serializing_if = "ModelFinish::is_complete")]
    pub finish: ModelFinish,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<AssistantReplay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ModelReasoning>,
    pub calls: Vec<ToolCall>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ModelUsage>,
}
validated_type!(ModelResponse, ModelResponseData);
/// Ordered model content retained solely for faithful provider replay.
/// The semantic projection is checked again whenever it enters a request or checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantReplayData {
    pub format: String,
    pub model: String,
    pub blocks: Vec<ReplayBlockData>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReplayBlockData {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    RedactedReasoning {
        data: String,
    },
    ToolCall {
        call: ToolCall,
    },
}
validated_type!(AssistantReplay, AssistantReplayData);
impl Validate for AssistantReplayData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.format.is_empty()
                || self.format.len() > 128
                || self.format.chars().any(char::is_control)
                || self.model.trim().is_empty()
                || self.model.len() > 256
                || self.model.chars().any(char::is_control)
                || self.blocks.is_empty()
                || self.blocks.len() > 1024
                || !bounded_json_encoded(self, 4_000_000),
            "assistant replay",
        )?;
        let mut ids = BTreeSet::new();
        for block in &self.blocks {
            match block {
                ReplayBlockData::RedactedReasoning { data } if data.is_empty() => {
                    return Err(Error::Invalid("empty redacted reasoning".into()));
                }
                ReplayBlockData::ToolCall { call } if !ids.insert(&call.id) => {
                    return Err(Error::Invalid("duplicate replay call".into()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}
impl AssistantReplay {
    pub fn validate_projection(
        &self,
        text: &str,
        reasoning: Option<&ModelReasoning>,
        calls: &[ToolCall],
    ) -> Result<()> {
        let mut projected_text = String::new();
        let mut projected_reasoning = String::new();
        let mut projected_calls = Vec::new();
        for block in &self.blocks {
            match block {
                ReplayBlockData::Text { text } => projected_text.push_str(text),
                ReplayBlockData::Reasoning { text, .. } => projected_reasoning.push_str(text),
                ReplayBlockData::ToolCall { call } => projected_calls.push(call.clone()),
                ReplayBlockData::RedactedReasoning { .. } => {}
            }
        }
        invalid_if(
            projected_text != text
                || projected_reasoning != reasoning.map_or("", |r| r.text.as_str())
                || projected_calls != calls,
            "assistant replay projection",
        )
    }
}
/// Presentation-only fragments. A tool fragment is never an executable ToolCall.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelDeltaData {
    Reasoning {
        text: String,
    },
    Text {
        text: String,
    },
    ToolCall {
        index: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        arguments: String,
    },
    Usage {
        input_tokens: u64,
        output_tokens: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_read_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_write_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_tokens: Option<u64>,
    },
}
validated_type!(ModelDelta, ModelDeltaData);
impl ModelDelta {
    pub fn usage(&self) -> Option<ModelUsage> {
        match **self {
            ModelDeltaData::Usage {
                input_tokens,
                output_tokens,
                total_tokens,
                cache_read_tokens,
                cache_write_tokens,
                reasoning_tokens,
            } => Some(
                ModelUsage::try_new(ModelUsageData {
                    input_tokens,
                    output_tokens,
                    total_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    reasoning_tokens,
                })
                .expect("validated usage"),
            ),
            _ => None,
        }
    }
    pub fn try_usage(usage: ModelUsage) -> Result<Self> {
        let ModelUsageData {
            input_tokens,
            output_tokens,
            total_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
        } = usage.into_data();
        Self::try_new(ModelDeltaData::Usage {
            input_tokens,
            output_tokens,
            total_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
        })
    }
}
pub trait ModelObserver: Send + Sync {
    /// Synchronous observation; hosts should enqueue rather than block the model.
    fn emit(&self, delta: ModelDelta);
}
pub struct NoModelObserver;
impl ModelObserver for NoModelObserver {
    fn emit(&self, _: ModelDelta) {}
}
#[async_trait]
pub trait Model: Send + Sync {
    async fn complete(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse>;
    /// Optional live observations; the returned validated response alone is authoritative.
    /// The default preserves existing adapters without manufacturing token boundaries.
    async fn complete_streaming(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
        _observer: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        self.complete(request, cancel).await
    }
}
/// A harness-owned definition; adapter tool names cannot shadow these controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessControl {
    UpdateTaskState,
    PresentUi,
    ActivateSkill,
    LoadSkillReference,
}
impl HarnessControl {
    pub const fn name(self) -> &'static str {
        match self {
            Self::UpdateTaskState => "update_task_state",
            Self::PresentUi => "present_ui",
            Self::ActivateSkill => "activate_skill",
            Self::LoadSkillReference => "load_skill_reference",
        }
    }
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            "update_task_state" => Some(Self::UpdateTaskState),
            "present_ui" => Some(Self::PresentUi),
            "activate_skill" => Some(Self::ActivateSkill),
            "load_skill_reference" => Some(Self::LoadSkillReference),
            _ => None,
        }
    }
}
#[async_trait]
pub trait Toolbox: Send + Sync {
    /// Side-effect-free, synchronous policy admission for this immutable call.
    /// Runs before controls, local dispatch and cached-result admission, and
    /// again at adapter dispatch. `ToolDenied` guarantees no dispatch occurred.
    /// A successful admission may finish after a later policy change. Dynamic
    /// adapters must also enforce this in overridden `execute_checked` methods.
    fn check_call(&self, _call: &ToolCall) -> Result<()> {
        Ok(())
    }

    /// Host-owned visibility in this adapter's context, rechecked before dispatch.
    /// It affects model controls, not explicit user skill selection. Existing
    /// adapters expose all applicable controls. Request data cannot override it.
    /// An admitted control call may finish after a later visibility change.
    fn control_visible(&self, _control: HarnessControl) -> bool {
        true
    }
    /// Identity of the read-result cache scope. Dynamic adapters must advance it
    /// when the configured data source changes without changing tool definitions.
    /// Never reuse a previous epoch during this toolbox's lifetime. Sampling an
    /// epoch admits a cache lookup; accepted lookups may finish after a change.
    fn cache_epoch(&self) -> Result<u64> {
        Ok(0)
    }
    /// Literal adapter guidance, subordinate to the host's instructions and policy.
    fn instructions(&self) -> Result<String> {
        Ok(String::new())
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>>;
    /// Check the full definition, including policy, before using cached/local results.
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        let catalog = crate::canonical_catalog(self.catalog().await?)?;
        let current = catalog
            .iter()
            .find(|tool| tool.name == expected.name)
            .ok_or(Error::ToolDefinitionChanged)?;
        if serde_json::to_value(current)? != serde_json::to_value(expected)? {
            return Err(Error::ToolDefinitionChanged);
        }
        Ok(())
    }
    /// Dynamic adapters must override this to select a route and check its definition
    /// atomically. `ToolDefinitionChanged` guarantees that dispatch did not occur.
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
        crate::validate_arguments(expected, &call.arguments)?;
        self.check_definition(expected).await?;
        self.check_call(call)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.execute(call, cancel).await
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult>;
}
pub trait SessionLease: Send + Sync {}
/// Read-only access to committed checkpoints, independent of model/tool hosts.
/// Reads never acquire a run lease or repair interrupted state. Missing scopes
/// and revisions beyond the observed committed head return None; corruption in
/// an observed head or a requested committed revision must fail explicitly.
#[async_trait]
pub trait SessionReader: Send + Sync {
    async fn read(&self, query: &SessionQuery) -> Result<Option<SessionSnapshot>>;
}

#[async_trait]
pub trait SessionCatalog: Send + Sync {
    async fn list(&self, query: &SessionListQuery) -> Result<SessionPage>;
}
#[async_trait]
pub trait CheckpointStore: Send + Sync {
    /// Held for the entire run so crash repair cannot race a live dispatcher.
    async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>>;
    async fn load(&self, key: &str) -> Result<Option<Checkpoint>>;
    /// Atomically commits expected+1; rejects stale writers and preserves historical revisions.
    async fn save(&self, key: &str, expected: u64, checkpoint: &Checkpoint) -> Result<u64>;
    async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint>;
}
/// A run lifecycle is separate from tentative model observations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunLifecycleData {
    TurnStart {
        turn: u64,
    },
    StepStart {
        turn: u64,
        step: u32,
    },
    StepEnd {
        turn: u64,
        step: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<ModelUsage>,
    },
    TurnEnd {
        turn: u64,
        reason: Termination,
    },
}
validated_type!(RunLifecycle, RunLifecycleData);
impl Validate for RunLifecycleData {
    fn check(&self) -> Result<()> {
        let (turn, step) = match self {
            Self::TurnStart { turn } | Self::TurnEnd { turn, .. } => (*turn, None),
            Self::StepStart { turn, step } | Self::StepEnd { turn, step, .. } => {
                (*turn, Some(*step))
            }
        };
        invalid_if(turn == 0 || step == Some(0), "run lifecycle")
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventData {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<RunLifecycle>,
    pub revision: u64,
    pub model_turns: u32,
    pub tool_calls: u32,
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_delta: Option<ModelDelta>,
}
validated_type!(Event, EventData);
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);
}
pub struct NoEvents;
impl EventSink for NoEvents {
    fn emit(&self, _: Event) {}
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SkillInfoData {
    /// Optional presentation name; canonical package identity remains `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub name: String,
    pub description: String,
    pub digest: String,
    #[serde(default = "permit_invocation")]
    pub model_invocable: bool,
    #[serde(default = "permit_invocation")]
    pub user_invocable: bool,
}
fn permit_invocation() -> bool {
    true
}
validated_type!(SkillInfo, SkillInfoData);

/// Canonical, unescaped fact published beside the model-facing catalog prose.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkillCatalogEntryData {
    pub name: String,
    pub description: String,
}
validated_type!(SkillCatalogEntry, SkillCatalogEntryData);
impl Validate for SkillCatalogEntryData {
    fn check(&self) -> Result<()> {
        invalid_if(
            !valid_skill_name(&self.name)
                || self.description.encode_utf16().count() > 500
                || crate::skill_catalog::normalize_description(&self.description)
                    != self.description,
            "skill catalog entry",
        )
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SkillCatalogData {
    pub entries: Vec<SkillCatalogEntry>,
    pub update: bool,
}
validated_type!(SkillCatalog, SkillCatalogData);
impl Validate for SkillCatalogData {
    fn check(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        invalid_if(self.entries.len() > 1024, "skill catalog size")?;
        for entry in &self.entries {
            entry.validate()?;
            invalid_if(!names.insert(&entry.name), "duplicate skill catalog entry")?;
        }
        invalid_if(
            self.entries.is_empty() && !self.update,
            "empty initial skill catalog",
        )
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkillOrigin {
    Model,
    User,
}
impl SkillInfo {
    pub fn permits(&self, origin: SkillOrigin) -> bool {
        match origin {
            SkillOrigin::Model => self.model_invocable,
            SkillOrigin::User => self.user_invocable,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSkillData {
    pub info: SkillInfo,
    pub instructions: String,
    /// Verified absolute resource base supplied by the source, absent for remote/embedded skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_directory: Option<String>,
    pub allowed_tools: Vec<String>,
    pub references: Vec<String>,
}
validated_type!(ActiveSkill, ActiveSkillData);
/// Whether a metadata refresh can supply a complete model-facing catalog.
/// Incomplete observations must not publish either partial or last-good entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillCatalogRefresh {
    Complete,
    Incomplete,
}
#[async_trait]
pub trait SkillSource: Send + Sync {
    /// Refresh metadata atomically. Errors must not publish a partial catalog.
    fn refresh(&self) -> Result<()> {
        Ok(())
    }
    fn catalog(&self) -> Vec<SkillInfo>;
    fn catalog_for(&self, origin: SkillOrigin) -> Vec<SkillInfo> {
        self.catalog()
            .into_iter()
            .filter(|s| s.permits(origin))
            .collect()
    }
    /// Candidates from the latest loading observation. Sources may expose
    /// incomplete discovery here while retaining a complete published catalog.
    fn selection_catalog(&self) -> Vec<SkillInfo> {
        self.catalog()
    }
    /// Legacy sources retain custom origin projections. Sources exposing a
    /// separate selection snapshot must override this projection as well.
    fn selection_catalog_for(&self, origin: SkillOrigin) -> Vec<SkillInfo> {
        self.catalog_for(origin)
    }
    /// Trusted host access; model/user entry points must use `activate_for`.
    fn activate(&self, name: &str) -> Result<ActiveSkill>;
    fn activate_for(&self, name: &str, origin: SkillOrigin) -> Result<ActiveSkill> {
        let selected = self
            .selection_catalog_for(origin)
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| Error::Invalid("skill unavailable for invocation origin".into()))?;
        let loaded = self.activate(name)?;
        if loaded.info != selected || !loaded.info.permits(origin) {
            return Err(Error::Integrity);
        }
        Ok(loaded)
    }
    fn reference(&self, skill: &str, path: &str) -> Result<String>;
    /// Read a reference belonging to the selected package version. Mutable
    /// providers must override this to bind lookup and reading to one snapshot.
    fn reference_at(&self, skill: &str, path: &str, expected_digest: &str) -> Result<String> {
        let selected = self
            .selection_catalog()
            .into_iter()
            .find(|s| s.name == skill && s.digest == expected_digest)
            .ok_or(Error::Integrity)?;
        let content = self.reference(skill, path)?;
        if !self.selection_catalog().contains(&selected) {
            return Err(Error::Integrity);
        }
        Ok(content)
    }
    /// Async entry points used by the engine. Legacy defaults invoke synchronous
    /// adapters inline; sources performing blocking I/O should override these.
    async fn refresh_async(&self, cancel: CancellationToken) -> Result<()> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let result = self.refresh();
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        result
    }
    /// Refresh candidates for explicit selection or retained skill validation.
    /// An incomplete observation may supply candidates, but must never fall back
    /// to stale candidates or publish a partial model-facing catalog.
    /// Existing adapters retain their strict refresh behavior by default.
    async fn refresh_selection_async(
        &self,
        cancel: CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        self.refresh_async(cancel).await?;
        Ok(SkillCatalogRefresh::Complete)
    }
    /// Metadata-only pre-step refresh. An incomplete observation allows the
    /// model step to proceed without publishing a catalog. Errors, cancellation
    /// and deadlines still fail the operation.
    async fn refresh_catalog_async(
        &self,
        cancel: CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        self.refresh_async(cancel).await?;
        Ok(SkillCatalogRefresh::Complete)
    }
    async fn activate_for_async(
        &self,
        name: &str,
        origin: SkillOrigin,
        cancel: CancellationToken,
    ) -> Result<ActiveSkill> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let result = self.activate_for(name, origin);
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        result
    }
    /// Prepare transient instructions once per activation per run. The engine
    /// applies its skill I/O deadline and cancellation to this operation too.
    async fn render_instructions_async(
        &self,
        skill: &ActiveSkill,
        scope: &Scope,
        cancel: CancellationToken,
    ) -> Result<crate::RenderedSkillInstructions> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        crate::RenderedSkillInstructions::try_new(skill.render_instructions(scope))
    }
    async fn reference_at_async(
        &self,
        skill: &str,
        path: &str,
        expected_digest: &str,
        cancel: CancellationToken,
    ) -> Result<String> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let result = self.reference_at(skill, path, expected_digest);
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        result
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalResultData {
    pub call_id: String,
    pub token: String,
    pub result: ToolResult,
}
validated_type!(LocalResult, LocalResultData);
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunInputData {
    pub scope: Scope,
    #[serde(default)]
    pub prompt: Option<String>,
    /// Recognize whitespace-delimited /canonical-name gestures in this direct prompt.
    #[serde(default)]
    pub invoke_skill_gestures: bool,
    /// Explicit user command, resolved against refreshed metadata before persistence.
    #[serde(default)]
    pub skill_command: Option<crate::SkillCommand>,
    #[serde(default)]
    pub approved: BTreeSet<String>,
    #[serde(default)]
    pub rejected: BTreeSet<String>,
    #[serde(default)]
    pub local_result: Option<LocalResult>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub deactivate_skills: Vec<String>,
}
validated_type!(RunInput, RunInputData);
impl RunInput {
    pub fn try_prompt(scope: Scope, prompt: impl Into<String>) -> Result<Self> {
        Self::try_new(RunInputData {
            scope,
            prompt: Some(prompt.into()),
            invoke_skill_gestures: false,
            skill_command: None,
            approved: BTreeSet::new(),
            rejected: BTreeSet::new(),
            local_result: None,
            skills: vec![],
            deactivate_skills: vec![],
        })
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::try_new(BudgetData::default()).expect("valid default")
    }
}

impl Default for Checkpoint {
    fn default() -> Self {
        Self::try_new(CheckpointData::default()).expect("valid default")
    }
}

impl Default for Progress {
    fn default() -> Self {
        Self::try_new(ProgressData::default()).expect("valid default")
    }
}

impl Default for ModelResponse {
    fn default() -> Self {
        Self::try_new(ModelResponseData::default()).expect("valid default")
    }
}

impl Eq for Scope {}
impl Eq for TaskStep {}
impl Eq for TaskState {}
fn invalid_if(condition: bool, field: &str) -> Result<()> {
    if condition {
        Err(Error::Invalid(field.into()))
    } else {
        Ok(())
    }
}
pub fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn token(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}
impl Validate for ScopeData {
    fn check(&self) -> Result<()> {
        invalid_if(
            [&self.principal, &self.tenant, &self.session]
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 512),
            "scope",
        )
    }
}
pub(crate) const MAX_TOOL_ARGUMENT_BYTES: usize = 1_000_000;

impl Validate for ToolCallData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.id.is_empty()
                || self.id.len() > 256
                || self.id.chars().any(char::is_control)
                || !crate::valid_tool_name(&self.name)
                || !self.arguments.is_object()
                || !bounded_json_depth(&self.arguments)
                || !bounded_json_encoded(&self.arguments, MAX_TOOL_ARGUMENT_BYTES),
            "tool call",
        )
    }
}
impl Validate for VerificationData {
    fn check(&self) -> Result<()> {
        invalid_if(
            !crate::valid_tool_name(&self.tool)
                || !self.arguments.is_object()
                || !bounded_json_depth(&self.arguments)
                || self.expected.is_empty()
                || self.expected.keys().any(|p| !valid_pointer(p))
                || !valid_bindings(&self.arguments)
                || self
                    .expected
                    .values()
                    .any(|v| !bounded_json_depth(v) || !valid_bindings(v)),
            "verification",
        )
    }
}
fn valid_pointer(pointer: &str) -> bool {
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return false;
    }
    let mut bytes = pointer.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
            return false;
        }
    }
    true
}
fn valid_bindings(value: &Value) -> bool {
    visit_bindings(value, 0, &mut |_, pointer, _| {
        pointer
            .as_str()
            .is_some_and(valid_pointer)
            .then_some(())
            .ok_or(())
    })
    .is_ok()
}

// Only a single-key object is a reference. Keep preflight and domain validation
// in agreement about nested literals and the depth at each insertion point.
pub(crate) fn visit_bindings<E>(
    value: &Value,
    depth: usize,
    check: &mut impl FnMut(&str, &Value, usize) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    match value {
        Value::Object(fields) => {
            if fields.len() == 1 {
                for key in ["$args", "$result"] {
                    if let Some(pointer) = fields.get(key) {
                        return check(key, pointer, depth);
                    }
                }
            }
            fields
                .values()
                .try_for_each(|v| visit_bindings(v, depth + 1, check))
        }
        Value::Array(values) => values
            .iter()
            .try_for_each(|v| visit_bindings(v, depth + 1, check)),
        _ => Ok(()),
    }
}
impl Validate for ToolSpecData {
    fn check(&self) -> Result<()> {
        crate::validate_spec_data(self)
    }
}
impl Validate for TaskStepData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.description.trim().is_empty() || self.description.chars().count() > 300,
            "task step",
        )
    }
}
impl Validate for TaskStateData {
    fn check(&self) -> Result<()> {
        self.validate_data()
    }
}
impl Validate for PendingCallData {
    fn check(&self) -> Result<()> {
        self.call.validate()?;
        invalid_if(
            match &self.state {
                PendingState::Approval { intent } => !token(intent),
                PendingState::Local { token: t } => !token(t),
                _ => false,
            },
            "pending state",
        )
    }
}
impl Validate for PendingVerificationData {
    fn check(&self) -> Result<()> {
        self.verification.validate()?;
        invalid_if(
            self.mutation_id.is_empty()
                || self.mutation_id.len() > 256
                || !self.arguments.is_object()
                || !bounded_json_depth(&self.arguments)
                || self.result.as_ref().is_some_and(|v| !bounded_json_depth(v)),
            "pending verification",
        )
    }
}
impl Validate for CheckpointData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.extensions.values().any(|v| !bounded_json_depth(v)),
            "checkpoint extension depth",
        )?;
        if let Some(scope) = &self.session_scope {
            scope.validate()?;
        }
        if let Some(journal) = &self.run_journal {
            journal.validate()?;
            invalid_if(journal.turn() != self.turn, "checkpoint journal turn")?;
        }
        if let Some(binding) = &self.session_binding {
            binding.validate()?;
        }
        self.validate_data()?;
        invalid_if(
            self.tool_conclusion_pending
                && !self
                    .messages
                    .iter()
                    .any(|m| matches!(m.as_ref(), MessageData::Tool {result, ..} if result.concludes_turn)),
            "tool conclusion without committed success",
        )?;
        invalid_if(
            self.pending.is_empty() && !self.queued_tool_contexts.is_empty(),
            "unflushed tool contexts",
        )?;
        invalid_if(
            !self.skill_catalog_published
                && self
                    .messages
                    .iter()
                    .any(|m| matches!(m.as_ref(), MessageData::SkillCatalog { .. })),
            "unrecorded skill catalog publication",
        )?;
        for pending in self.pending.values() {
            pending.validate()?;
        }
        for pending in &self.verifications {
            pending.validate()?;
        }
        let mut ids = BTreeSet::new();
        invalid_if(
            self.verifications
                .iter()
                .any(|v| !ids.insert(&v.mutation_id))
                || self
                    .active_skills
                    .iter()
                    .any(|(name, hash)| !valid_skill_name(name) || !token(hash))
                || self
                    .skill_origins
                    .keys()
                    .any(|name| !self.active_skills.contains_key(name))
                || !self.context_digest.is_empty() && !token(&self.context_digest),
            "checkpoint",
        )
    }
}
impl Validate for BudgetData {
    fn check(&self) -> Result<()> {
        self.validate_data()
    }
}
impl Validate for ProgressData {
    fn check(&self) -> Result<()> {
        Ok(())
    }
}
impl Validate for RunResultData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.extensions.values().any(|v| !bounded_json_depth(v)),
            "run extension depth",
        )?;
        for p in &self.pending {
            p.validate()?;
        }
        if let Some(task) = &self.task {
            task.validate()?;
        }
        let mut ids = BTreeSet::new();
        invalid_if(
            self.pending.iter().any(|p| !ids.insert(&p.call.id))
                || match self.termination {
                    Termination::FinalResponse => {
                        !self.pending.is_empty()
                            || !self.verifications.is_empty()
                            || self.task.as_ref().is_some_and(|t| !t.complete())
                    }
                    Termination::ToolConcluded => {
                        !self.pending.is_empty()
                            || !self.verifications.is_empty()
                            || !self.output.is_empty()
                    }
                    Termination::ApprovalPending => !self
                        .pending
                        .iter()
                        .any(|p| matches!(p.state, PendingState::Approval { .. })),
                    Termination::LocalToolPending => !self
                        .pending
                        .iter()
                        .any(|p| matches!(p.state, PendingState::Local { .. })),
                    Termination::BudgetExhausted => self
                        .budget_exhausted_by
                        .as_ref()
                        .is_none_or(|s| s.is_empty()),
                    _ => false,
                },
            "run result",
        )
    }
}
impl Validate for ModelRequestData {
    fn check(&self) -> Result<()> {
        validate_messages(&self.messages, false)?;
        let mut names = BTreeSet::new();
        invalid_if(
            self.system.trim().is_empty()
                || self.system.len() > 1_000_000
                || self.messages.is_empty()
                || self.tools.iter().any(|t| !names.insert(&t.name))
                || self.max_output_tokens == 0
                || self.max_output_tokens > 1_000_000,
            "model output budget",
        )
    }
}
impl Validate for ModelResponseData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.finish == ModelFinish::MaxTokens && !self.calls.is_empty(),
            "truncated tool calls",
        )?;
        if let Some(replay) = &self.replay {
            replay.validate_projection(&self.text, self.reasoning.as_ref(), &self.calls)?;
        }
        if let Some(usage) = &self.usage {
            invalid_if(
                usage.input_tokens != self.input_tokens
                    || usage.output_tokens != self.output_tokens,
                "model usage mismatch",
            )?;
        }
        let mut ids = BTreeSet::new();
        invalid_if(
            self.calls.len() > 128
                || self.calls.iter().any(|c| !ids.insert(&c.id))
                || self.text.len() > 4_000_000,
            "model response",
        )
    }
}
impl Validate for ModelDeltaData {
    fn check(&self) -> Result<()> {
        let invalid = match self {
            Self::Text { text } | Self::Reasoning { text } => {
                text.is_empty() || text.len() > 4_000_000
            }
            Self::ToolCall {
                index,
                id,
                name,
                arguments,
            } => {
                *index >= 128
                    || id.as_ref().is_some_and(|s| {
                        s.is_empty() || s.len() > 256 || s.chars().any(char::is_control)
                    })
                    || name.as_ref().is_some_and(|s| {
                        s.is_empty() || s.len() > 128 || s.chars().any(char::is_control)
                    })
                    || arguments.len() > 1_000_000
                    || (id.is_none() && name.is_none() && arguments.is_empty())
            }
            Self::Usage { .. } => false,
        };
        invalid_if(invalid, "model delta")
    }
}
impl Validate for EventData {
    fn check(&self) -> Result<()> {
        let model_event = matches!(
            self.kind.as_str(),
            "model_delta"
                | "model_attempt_started"
                | "model_attempt_completed"
                | "model_attempt_failed"
                | "model_attempt_cancelled"
        );
        invalid_if(
            self.kind.is_empty()
                || (self.kind == "run_lifecycle") != self.lifecycle.is_some()
                || (self.kind == "model_delta") != self.model_delta.is_some()
                || model_event != self.model_attempt.is_some()
                || (model_event && self.model_turns == 0)
                || self
                    .tool
                    .as_ref()
                    .is_some_and(|s| !crate::valid_tool_name(s)),
            "event",
        )
    }
}
impl Validate for SkillInfoData {
    fn check(&self) -> Result<()> {
        invalid_if(
            !valid_skill_name(&self.name)
                || self
                    .display_name
                    .as_ref()
                    .is_some_and(|name| crate::SkillCommand::slugify_display_name(name).is_err())
                || self.description.trim().is_empty()
                || self.description.chars().count() > 1024
                || !token(&self.digest),
            "skill metadata",
        )
    }
}
impl Validate for ActiveSkillData {
    fn check(&self) -> Result<()> {
        self.info.validate()?;
        crate::skill_templates::validate(self)?;
        invalid_if(
            self.instructions.trim().is_empty()
                || self
                    .allowed_tools
                    .iter()
                    .any(|n| crate::SkillToolSelector::try_new(n.as_str()).is_err())
                || self.references.iter().any(|p| {
                    p.is_empty()
                        || std::path::Path::new(p)
                            .components()
                            .any(|c| !matches!(c, std::path::Component::Normal(_)))
                }),
            "active skill",
        )
    }
}
impl Validate for LocalResultData {
    fn check(&self) -> Result<()> {
        invalid_if(
            self.call_id.is_empty() || self.call_id.len() > 256 || !token(&self.token),
            "local result",
        )
    }
}
pub(crate) const MAX_PROMPT_BYTES: usize = 1_000_000;
pub(crate) const MAX_HISTORY_MESSAGES: usize = 10_000;

pub(crate) fn valid_prompt(text: &str) -> bool {
    text.len() <= MAX_PROMPT_BYTES && !text.trim().is_empty()
}

impl Validate for RunInputData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        invalid_if(
            (self.prompt.is_some() && self.skill_command.is_some())
                || (self.invoke_skill_gestures && self.prompt.is_none())
                || self.prompt.as_ref().is_some_and(|p| !valid_prompt(p))
                || self
                    .approved
                    .iter()
                    .any(|i| !token(i) || self.rejected.contains(i))
                || self.rejected.iter().any(|i| !token(i))
                || self.skills.iter().any(|n| !valid_skill_name(n))
                || self
                    .deactivate_skills
                    .iter()
                    .any(|n| !valid_skill_name(n) || self.skills.contains(n)),
            "run input",
        )
    }
}

impl TaskStateData {
    fn validate_data(&self) -> Result<()> {
        if self.goal.trim().is_empty()
            || self.goal.chars().count() > 1000
            || self.steps.is_empty()
            || self.steps.len() > 12
            || self
                .steps
                .iter()
                .any(|s| s.description.trim().is_empty() || s.description.chars().count() > 300)
            || self
                .steps
                .iter()
                .filter(|s| s.status == StepStatus::InProgress)
                .count()
                > 1
        {
            return Err(Error::Invalid("task state".into()));
        }
        Ok(())
    }
}

impl CheckpointData {
    pub(crate) fn pending_in_proposal_order(&self) -> impl Iterator<Item = &PendingCall> {
        // Validated history can only have unresolved calls in the last
        // assistant batch. Some of its results may already be durable.
        self.messages
            .iter()
            .rev()
            .find_map(|message| match message.as_ref() {
                MessageData::Assistant { calls, .. } => Some(calls),
                _ => None,
            })
            .into_iter()
            .flatten()
            .filter_map(|call| self.pending.get(&call.id))
    }

    pub(crate) fn task_incomplete(&self) -> bool {
        self.task.as_ref().is_some_and(|task| !task.complete())
    }

    pub(crate) fn flush_tool_contexts(&mut self) {
        if self.pending.is_empty() {
            self.messages.extend(
                std::mem::take(&mut self.queued_tool_contexts)
                    .into_iter()
                    .map(|context| {
                        Message::try_new(MessageData::ToolContext { context })
                            .expect("tool context is already validated")
                    }),
            );
        }
    }
    fn validate_data(&self) -> Result<()> {
        let unresolved = validate_message_history(&self.messages, true)?;
        if let Some(task) = &self.task {
            task.validate()?;
        }
        if unresolved.len() != self.pending.len()
            || self.pending.iter().any(|(id, p)| {
                id != &p.call.id
                    || unresolved
                        .get(id.as_str())
                        .is_none_or(|call| call.data != p.call.data)
            })
        {
            return Err(Error::Invalid("pending call mismatch".into()));
        }
        Ok(())
    }
}

impl BudgetData {
    fn validate_data(&self) -> Result<()> {
        if [
            self.model_turns,
            self.tool_calls,
            self.same_call,
            self.consecutive_errors,
            self.no_progress,
            self.read_calls_per_tool,
        ]
        .contains(&0)
            || self.wall_time_ms == 0
            || self.wall_time_ms > 86_400_000
            || self.finalization_ms >= self.wall_time_ms
            || self.tool_timeout_ms == 0
            || self.tool_timeout_ms > 86_400_000
            || self.model_turns > 10_000
            || [
                self.tool_calls,
                self.mutations,
                self.same_call,
                self.consecutive_errors,
                self.no_progress,
                self.read_calls_per_tool,
            ]
            .iter()
            .any(|n| *n > 100_000)
            || self.history_messages > MAX_HISTORY_MESSAGES
            || self.context_tokens > 1_000_000_000
            || self.summary_chars > 1_000_000
            || self.tool_result_chars > 4_000_000
            || [
                self.prune_threshold,
                self.prune_head,
                self.prune_tail,
                self.prune_min_reclaim,
            ]
            .iter()
            .any(|n| *n > 4_000_000)
            || self.history_messages < 3
            || self.context_tokens == 0
            || self.summary_chars == 0
            || self.tool_result_chars == 0
            || self.prune_threshold
                <= self
                    .prune_head
                    .saturating_add(self.prune_tail)
                    .saturating_add(64)
            || self.read_retries > 10
            || self.model_retries > 10
        {
            return Err(Error::Invalid("budget".into()));
        }
        Ok(())
    }
}

mod live_search;
pub use live_search::*;
