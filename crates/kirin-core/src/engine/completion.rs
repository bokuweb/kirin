//! Optional host checks on assistant answers and read-only submissions.
use super::RunState;
use crate::{
    Budget, CheckpointData, HarnessControl, Message, MessageData, ModelFinish, ModelResponseData,
    Result, RunInput, Termination, ToolCall, ToolDenial, ToolResult, ToolSpec, Toolbox, digest,
    fingerprint, validate_arguments,
};

use std::collections::BTreeSet;

/// Host-owned configuration. The factory creates isolated state for each run,
/// including each resume. It can seed the check from application-owned facts.
pub struct CompletionGate {
    max_corrections: u8,
    track_cache_epoch: bool,
    partial_responses: bool,
    start: Box<StartCheck>,
}

type StartCheck = dyn Fn(&RunInput) -> Box<dyn CompletionCheck> + Send + Sync;

impl CompletionGate {
    /// Zero permits rejection but no correction. Existing execution budgets
    /// always apply, including the consecutive no-progress limit.
    pub fn new<C: CompletionCheck + 'static>(
        max_corrections: u8,
        start: impl Fn(&RunInput) -> C + Send + Sync + 'static,
    ) -> Self {
        Self {
            max_corrections,
            track_cache_epoch: false,
            partial_responses: true,
            start: Box::new(move |input| Box::new(start(input))),
        }
    }

    /// Track changes to the toolbox cache scope within each run. Pair with
    /// `CompletionCheck::invalidate_read_scope` to discard stale evidence.
    /// Recheck the scope after freshness review before serving a cached read
    /// and after saving the checkpoint before executing a read.
    /// Automatic read retries require the same epoch after backoff. If it
    /// changed or cannot be sampled, the original failure stands.
    #[must_use]
    pub fn with_cache_epoch_tracking(mut self) -> Self {
        self.track_cache_epoch = true;
        self
    }

    /// Skip tool-free finalization and discard responses cut off by the
    /// model output limit, including their reasoning and replay. Neither
    /// partial-response hook runs. Configured output recovery still runs
    /// first, and observers can still receive tentative streaming deltas.
    #[must_use]
    pub fn without_partial_responses(mut self) -> Self {
        self.partial_responses = false;
        self
    }

    pub(super) fn start(
        &self,
        input: &RunInput,
        tools: &dyn Toolbox,
        state: &RunState,
    ) -> Result<RunCheck> {
        // Verification of a saved conclusion still goes through execute_checked,
        // but there can be no submission or draft to review in this run.
        let track = self.track_cache_epoch && !state.concluding();
        Ok(RunCheck {
            cache_epoch: track.then(|| tools.cache_epoch()).transpose()?,
            policy: (self.start)(input),
            partial_responses: self.partial_responses,
            max_corrections: self.max_corrections,
            corrections: 0,
            pending: None,
        })
    }
}

/// Why an attempted read did not supply usable evidence. Classified before
/// model-facing presentation, without interpreting tool-supplied text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadFailure {
    /// The toolbox returned an error result.
    ToolError,
    /// The adapter or output validation failed after any permitted retries.
    AdapterError,
    /// An otherwise successful result exceeded the tool output limit.
    OutputTooLarge,
}

/// A known non-local read did not match the toolbox contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadMismatch {
    /// Arguments failed schema validation before the permission check.
    InvalidArguments,
    /// The toolbox reported a changed definition before dispatch. Kirin
    /// evicts all cached reads for this tool before notifying the host.
    DefinitionChanged,
}

/// An engine limit that blocks a toolbox read before dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadLimit {
    /// The same tool and arguments reached the configured repetition limit.
    SameCall,
    /// This tool reached its configured read allowance.
    PerTool,
    /// Repeated errors blocked this argument set.
    RepeatedError,
    /// Repeated operational failures blocked all reads on this tool.
    AdapterErrors,
}

/// State of the outstanding correction before the next ordinary model request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CorrectionStatus {
    /// The request includes answer feedback and, until clarified, the draft.
    Answer,
    /// The request includes feedback for a rejected read-only submission.
    Submission,
    /// A settled call or a host decision retired the feedback. No fresh
    /// success has met the host's progress requirement. This does not
    /// imply that a previous action is safe to repeat.
    AwaitingProgress,
}

/// Read-only snapshot for choosing the next hint before an ordinary model request.
pub struct GuidanceContext<'a> {
    /// The same catalog the model will see.
    pub tools: &'a [ToolSpec],
    /// Pending feedback or recovery state. Absence does not prove completion.
    pub correction: Option<CorrectionStatus>,
    /// Further retries allowed across answers and submissions in this run.
    /// Model, tool and no-progress budgets still apply.
    pub remaining_corrections: u8,
    /// Whether the current task still has unfinished steps.
    pub task_incomplete: bool,
    /// Outstanding verification obligations before this request. A pending
    /// verification is not evidence that the original action must be repeated.
    pub pending_verifications: usize,
    cache_epoch: Option<u64>,
    state: &'a RunState,
    budget: &'a Budget,
}

impl GuidanceContext<'_> {
    /// Ordinary model turns left, including the upcoming request.
    pub fn remaining_model_turns(&self) -> u32 {
        self.budget
            .model_turns
            .saturating_sub(self.state.progress.model_turns)
    }

    /// Global tool call allowance left, before tool-specific limits.
    pub fn remaining_tool_calls(&self) -> u32 {
        self.budget
            .tool_calls
            .saturating_sub(self.state.progress.tool_calls)
    }

    /// No-progress charges left, including the one that stops the run.
    /// At one, another rejected answer or submission cannot trigger a
    /// correction even with retries left in [`Self::remaining_corrections`].
    /// A successful toolbox execution resets the count. Cache hits do not.
    pub fn remaining_no_progress(&self) -> u32 {
        self.budget
            .no_progress
            .saturating_sub(self.state.no_progress)
    }

    /// Consecutive tool errors left until the stop threshold checked between
    /// batches. A failed execution after retries counts once. A successful
    /// execution resets the count. Cache hits leave it unchanged.
    pub fn remaining_consecutive_errors(&self) -> u32 {
        self.state.remaining_consecutive_errors(self.budget)
    }

    /// Whether the visible catalog and current read guards support suggesting
    /// this non-local toolbox read with these arguments. Excludes controls.
    /// Does not contact the toolbox, check permissions, reserve budget or
    /// predict cache hits. Dispatch still checks the actual request.
    pub fn is_read_candidate(&self, name: &str, arguments: &serde_json::Value) -> bool {
        self.read_candidate_key(name, arguments).is_some()
    }

    /// Like [`Self::is_read_candidate`], but skip a matching engine cache entry.
    /// With [`CompletionGate::with_cache_epoch_tracking`], entries from previous
    /// epochs are ignored. Otherwise any matching entry counts as cached.
    /// This snapshot does not consult [`CompletionCheck::requires_fresh_read`]
    /// or guarantee fresh data from the toolbox.
    pub fn is_uncached_read_candidate(&self, name: &str, arguments: &serde_json::Value) -> bool {
        let Some(key) = self.read_candidate_key(name, arguments) else {
            return false;
        };
        match self.state.cache.get(&key) {
            None => true,
            Some(entry) => self
                .cache_epoch
                .is_some_and(|current| current != entry.epoch),
        }
    }

    fn read_candidate_key(&self, name: &str, arguments: &serde_json::Value) -> Option<String> {
        let spec = self.visible_read(name)?;
        validate_arguments(spec, arguments).ok()?;
        let key = fingerprint(name, arguments);
        self.limit_for(spec, &key).is_none().then_some(key)
    }

    /// Check whether every argument set for this visible toolbox read is
    /// blocked by the tool's read budget or repeated adapter failures.
    /// Returns `None` for ineligible tools and argument-specific limits.
    /// This does not check permissions or guarantee a call can run.
    pub fn tool_read_limit(&self, name: &str) -> Option<ReadLimit> {
        let spec = self.visible_read(name)?;
        self.state.tool_read_limit(&spec.name, self.budget)
    }

    /// Preview the current repetition and read guards for a visible non-local
    /// toolbox read. None means no known limit, including for ineligible tools.
    /// This does not check arguments or permissions, reserve a call, or prove
    /// that the tool can run. Dispatch checks admission and limits again.
    pub fn read_limit(&self, name: &str, arguments: &serde_json::Value) -> Option<ReadLimit> {
        self.limit_for(self.visible_read(name)?, &fingerprint(name, arguments))
    }

    fn visible_read(&self, name: &str) -> Option<&ToolSpec> {
        self.tools
            .iter()
            .find(|spec| spec.name == name && is_toolbox_read(spec))
    }

    fn limit_for(&self, spec: &ToolSpec, key: &str) -> Option<ReadLimit> {
        self.state.call_limits(spec, key, self.budget).1
    }
}

/// Candidate partial answer before it enters the result and checkpoint.
/// Neither reasoning nor provider replay is exposed.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub struct PartialResponse<'a> {
    /// Public answer text after the engine's output cap.
    pub output: &'a str,
    /// Full assistant text that would be saved for subsequent turns.
    pub message_text: &'a str,
    /// The original stop reason, independent of the host's decision.
    pub termination: Termination,
    /// The partial answer itself may also have hit the model's output limit.
    pub finish: ModelFinish,
    /// A model output limit can interrupt an outstanding correction.
    pub correction: Option<CorrectionStatus>,
    pub task_incomplete: bool,
    pub pending_verifications: usize,
}

/// Engine state immediately before the host reviews a read-only submission.
/// Counts describe scheduling, not proof that earlier calls succeeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubmissionContext {
    /// Corrections already charged across answers and tools in this run.
    pub corrections: u8,
    /// Calls in this dispatch batch, including earlier settled calls
    /// and the current call.
    pub batch_size: usize,
    /// Calls still pending after this one, including local calls and writes.
    pub remaining_calls: usize,
    /// The current task has unfinished steps.
    pub task_incomplete: bool,
    /// Outstanding verification obligations at this point in dispatch.
    pub pending_verifications: usize,
}

/// Keep only the facts needed for this run. Callbacks are synchronous and must
/// be quick and nonblocking. They do not authorize or execute tools.
pub trait CompletionCheck: Send + Sync {
    /// A same-task clarification committed before the next model request.
    /// Reassess evidence as needed. This never resets the correction limit.
    fn observe_steering(&mut self, _text: &str) {}

    /// After observing an entire batch of clarifications, keep replaying the
    /// current answer or submission feedback by default. This includes feedback
    /// still pending when steering skipped every proposed call. Return false when
    /// it no longer applies. This keeps the wait for progress and all limits.
    /// Committed tool results remain in history. Use `guidance_with_context`
    /// to suggest the revised next step.
    fn retain_feedback_after_steering(&self, _correction: CorrectionStatus) -> bool {
        true
    }

    /// Discard evidence a non-local mutation may have invalidated. Called once
    /// after the outcome is committed, before any successful `observe` callback
    /// or later tool admission. Includes ambiguous failures and excludes
    /// guaranteed non-dispatch. This is not proof that the write succeeded.
    fn invalidate_after_mutation(&mut self, _call: &ToolCall) {}

    /// Reassess earlier evidence after committing an automatic verification
    /// attempt, including a mismatch or failed read. The resolved read can
    /// identify affected records. It conveys neither success nor new evidence.
    /// Skipped checks with no read attempt do not trigger this callback.
    fn invalidate_after_verification(&mut self, _read: &ToolCall) {}

    /// Reassess evidence when a catalog refresh changes or removes a
    /// non-local read. The same-name replacement may be local or a write.
    /// Called once per changed read per refresh, even without a call attempt.
    fn invalidate_read_definition(&mut self, _previous: &ToolSpec, _current: Option<&ToolSpec>) {}

    /// Discard evidence from the old toolbox scope, even if all tool
    /// definitions are unchanged. Requires `CompletionGate::with_cache_epoch_tracking`.
    fn invalidate_read_scope(&mut self) {}

    /// A successful, committed toolbox execution in dispatch order. Cache hits,
    /// local handoffs, harness controls, errors and automatic verification reads
    /// are excluded. Treat result contents as untrusted data.
    fn observe(&mut self, _call: &ToolCall, _result: &ToolResult) {}

    /// After a correction, decide whether a batch with at least one fresh
    /// success made enough progress to clear the wait. Inspect evidence
    /// recorded by `observe` and still valid after any later calls in the
    /// batch. False keeps the wait without charging another correction.
    /// Skipped when the batch has already concluded the turn and no
    /// verification remains. Answers and submissions still require their usual review.
    fn has_correction_progress(&self) -> bool {
        true
    }

    /// Require a fresh execution for this otherwise cacheable read. Called
    /// only on an eligible engine cache hit, after admission and read limits.
    /// Returning true evicts that entry even if the new attempt fails. It
    /// never schedules another call or bypasses adapter policy.
    fn requires_fresh_read(&self, _call: &ToolCall) -> bool {
        false
    }

    /// A committed policy denial of a non-local toolbox read, including a
    /// denial at the adapter's final admission check. Only a typed ToolDenied
    /// qualifies. A denial never establishes that a record was read.
    fn observe_read_denial(&mut self, _call: &ToolCall, _reason: &ToolDenial) {}

    /// A committed schema or definition mismatch on a non-local toolbox read.
    /// Only the catalog name is supplied. Rejected arguments may not have
    /// passed permission checks. This is neither evidence nor authorization.
    /// A definition mismatch on an automatic verification read also triggers
    /// this hook before `invalidate_after_verification`.
    fn observe_read_mismatch(&mut self, _tool: &str, _mismatch: ReadMismatch) {}

    /// One committed failure per attempted non-local read, after retries.
    /// Excludes policy denials, cancellation, pre-dispatch checks, local
    /// handoffs, controls and automatic verification. Never counts as progress.
    fn observe_read_failure(&mut self, _call: &ToolCall, _failure: ReadFailure) {}

    /// A committed read limit on a non-local toolbox call. No read was
    /// attempted. A limit cannot count as evidence or authorize another call.
    fn observe_read_limit(&mut self, _call: &ToolCall, _limit: ReadLimit) {}

    /// Optional host-authored next step based on current evidence. Recomputed
    /// after compaction for each ordinary model request. Never persisted or
    /// charged as a correction. Blank or oversized hints are ignored.
    /// The catalog is the same snapshot the model will see.
    fn guidance(&self, _tools: &[ToolSpec]) -> Option<String> {
        None
    }

    /// Choose a hint using current budgets and read limits, without waiting
    /// for a blocked call. Defaults to the catalog-only guidance hook.
    fn guidance_with_context(&self, context: GuidanceContext<'_>) -> Option<String> {
        self.guidance(context.tools)
    }

    /// Allow the optional tool-free partial answer when execution stops on a
    /// budget or lack of progress. Returning false keeps the original stop
    /// reason and uses the fixed unfinished-work message without another call.
    fn allow_partial_response(&self) -> bool {
        true
    }

    /// Review a tool-free partial answer or a response cut off by the model's
    /// output limit. False discards the candidate and its replay, preserving
    /// the stop reason and using the fixed fallback without retrying. Streamed
    /// deltas are tentative and may already have reached observers.
    fn accept_partial_response(&self, _partial: PartialResponse<'_>) -> bool {
        true
    }

    /// Called after built-in task and verification checks. The public answer
    /// may be empty for a reasoning-only response. No private replay is exposed.
    fn check(&self, answer: &str, corrections: u8) -> CompletionDecision;

    /// Inspect a validated, non-local read before cache lookup or execution.
    /// Return Accept for unrelated tools. For submission tools, Retry denies
    /// dispatch and returns feedback as a tool error. Both exit paths share
    /// the same correction limit. In a non-local read-only batch, identical
    /// calls receiving the same Retry share one correction. Every call is
    /// still reviewed. This cannot override toolbox policy.
    fn check_submission(&self, _call: &ToolCall, _corrections: u8) -> CompletionDecision {
        CompletionDecision::Accept
    }

    /// Review with live task, verification and batch state. The default
    /// delegates to `check_submission`. Overrides can call that method
    /// explicitly to reuse their existing checks.
    fn check_submission_with_context(
        &self,
        call: &ToolCall,
        context: SubmissionContext,
    ) -> CompletionDecision {
        self.check_submission(call, context.corrections)
    }
}

pub enum CompletionDecision {
    Accept,
    /// Give the model a host-authored instruction for its next attempt.
    /// Blank or oversized instructions (over 4096 bytes) stop with NoProgress.
    Retry(String),
    /// Stop with NoProgress without another model request.
    Reject,
}

pub(super) enum SubmissionReview {
    Decision(CompletionDecision),
    DuplicateRetry,
}

pub(super) struct RunCheck {
    policy: Box<dyn CompletionCheck>,
    partial_responses: bool,
    cache_epoch: Option<u64>,
    pending: Option<PendingCorrection>,
    max_corrections: u8,
    corrections: u8,
}

// Keep only the current turn's correction. Compaction preserves or removes
// an entire tool batch, so the last call ID also covers earlier errors.
enum PendingCorrection {
    Answer {
        draft: Option<Box<Message>>,
        instruction: Box<Message>,
    },
    Submission {
        call_id: String,
        errors: Vec<String>,
    },
    // Feedback is retired. Keep the partial-answer guard until the host
    // reviews fresh progress.
    AwaitingProgress {
        observed: bool,
    },
}

const MAX_INSTRUCTION_BYTES: usize = 4096;

fn is_toolbox_read(spec: &ToolSpec) -> bool {
    spec.policy.read_only() && !spec.local && HarnessControl::from_name(&spec.name).is_none()
}

fn valid_instruction(text: &str) -> bool {
    text.len() <= MAX_INSTRUCTION_BYTES && !text.trim().is_empty()
}

impl RunCheck {
    pub fn observe_steering(&mut self, batch: &[std::sync::Arc<str>]) {
        for text in batch {
            self.policy.observe_steering(text);
        }
        if let Some(status @ (CorrectionStatus::Answer | CorrectionStatus::Submission)) =
            self.correction_status()
            && !self.policy.retain_feedback_after_steering(status)
        {
            self.await_correction_progress();
        }
        // The rejected draft predates this clarification. Replaying it
        // after the new user message would misrepresent what it answered.
        if let Some(PendingCorrection::Answer { draft, .. }) = &mut self.pending {
            *draft = None;
        }
    }

    pub fn correct_answer(&mut self, draft: Message, feedback: String) -> Result<()> {
        let instruction = Message::try_new(MessageData::User {
            text: format!("Host completion check: {feedback}"),
        })?;
        self.pending = Some(PendingCorrection::Answer {
            draft: Some(Box::new(draft)),
            instruction: Box::new(instruction),
        });
        Ok(())
    }

    pub fn correct_submission(&mut self, call_id: &str, latest: String) {
        let mut errors = match self.pending.take() {
            Some(PendingCorrection::Submission { errors, .. }) => errors,
            _ => Vec::new(),
        };
        // Restore only bounded, model-visible errors. Keep the latest intact
        // even when its error prefix takes it over the instruction limit.
        errors.retain(|previous| previous != &latest);
        let mut bytes = latest.len() + errors.iter().map(|s| s.len() + 1).sum::<usize>();
        while bytes > MAX_INSTRUCTION_BYTES && !errors.is_empty() {
            bytes -= errors.remove(0).len() + 1;
        }
        errors.push(latest);
        self.pending = Some(PendingCorrection::Submission {
            call_id: call_id.to_owned(),
            errors,
        });
    }

    pub fn has_submission_correction(&self) -> bool {
        matches!(self.pending, Some(PendingCorrection::Submission { .. }))
    }

    pub fn append_correction(&self, messages: &mut Vec<Message>) -> Result<()> {
        match &self.pending {
            Some(PendingCorrection::Answer { draft, instruction }) => {
                if let Some(draft) = draft {
                    messages.push((**draft).clone());
                }
                messages.push((**instruction).clone());
            }
            Some(PendingCorrection::Submission { call_id, errors }) => {
                let retained = messages.iter().rev().any(|m| {
                    matches!(m.as_ref(), MessageData::Tool { call_id: id, .. } if id == call_id)
                });
                if !retained {
                    messages.push(Message::try_new(MessageData::User {
                        text: format!(
                            "Previous submission rejected by host: {}",
                            errors.join("\n")
                        ),
                    })?);
                }
            }
            Some(PendingCorrection::AwaitingProgress { .. }) | None => {}
        }
        Ok(())
    }

    pub fn await_correction_progress(&mut self) {
        if self.pending.is_some() {
            self.pending = Some(PendingCorrection::AwaitingProgress { observed: false });
        }
    }

    pub fn invalidate_after_mutation(&mut self, call: &ToolCall) {
        self.policy.invalidate_after_mutation(call);
    }

    pub fn invalidate_after_verification(&mut self, read: &ToolCall) {
        self.policy.invalidate_after_verification(read);
    }

    pub fn refresh_read_scope(&mut self, tools: &dyn Toolbox) -> Result<Option<u64>> {
        let Some(previous) = &mut self.cache_epoch else {
            return Ok(None);
        };
        let current = tools.cache_epoch()?;
        if *previous != current {
            *previous = current;
            self.policy.invalidate_read_scope();
        }
        Ok(Some(current))
    }

    // The first attempt still belongs to the admitted scope. Settle its
    // failure there before the next normal refresh invalidates evidence.
    pub fn can_retry_read(&self, tools: &dyn Toolbox) -> bool {
        self.cache_epoch
            .is_none_or(|admitted| tools.cache_epoch().is_ok_and(|current| current == admitted))
    }

    pub fn invalidate_changed_reads(&mut self, previous: &[ToolSpec], current: &[ToolSpec]) {
        // Both canonical catalogs have unique names in sorted order.
        let mut remaining = current.iter().peekable();
        for read in previous.iter().filter(|spec| is_toolbox_read(spec)) {
            while remaining.next_if(|spec| spec.name < read.name).is_some() {}
            let replacement = remaining.next_if(|spec| spec.name == read.name);
            if replacement.is_none_or(|spec| **spec != **read) {
                self.policy.invalidate_read_definition(read, replacement);
            }
        }
    }

    pub fn observe(&mut self, call: &ToolCall, result: &ToolResult) {
        // A new submission correction in this same batch still needs delivery.
        if let Some(PendingCorrection::AwaitingProgress { observed }) = &mut self.pending {
            *observed = true;
        }
        self.policy.observe(call, result);
    }

    pub fn finish_tool_batch(&mut self, tools: &dyn Toolbox) -> Result<()> {
        // Later calls in the same batch may invalidate an earlier observation.
        if matches!(
            self.pending,
            Some(PendingCorrection::AwaitingProgress { observed: true })
        ) {
            self.refresh_read_scope(tools)?;
            if self.policy.has_correction_progress() {
                self.pending = None;
            }
        }
        Ok(())
    }

    pub fn observe_read_denial(&mut self, spec: &ToolSpec, call: &ToolCall, reason: &ToolDenial) {
        if is_toolbox_read(spec) {
            self.policy.observe_read_denial(call, reason);
        }
    }

    pub fn observe_read_mismatch(&mut self, spec: &ToolSpec, mismatch: ReadMismatch) {
        if is_toolbox_read(spec) {
            self.policy.observe_read_mismatch(&spec.name, mismatch);
        }
    }

    pub fn observe_read_failure(&mut self, call: &ToolCall, failure: ReadFailure) {
        self.policy.observe_read_failure(call, failure);
    }

    pub fn observe_read_limit(&mut self, call: &ToolCall, limit: ReadLimit) {
        self.policy.observe_read_limit(call, limit);
    }

    pub fn requires_fresh_read(&self, call: &ToolCall) -> bool {
        self.policy.requires_fresh_read(call)
    }

    pub fn reviews_partial_responses(&self) -> bool {
        self.partial_responses
    }

    pub fn allow_partial_response(&mut self, tools: &dyn Toolbox) -> Result<bool> {
        if !self.partial_responses || self.pending.is_some() {
            return Ok(false);
        }
        self.refresh_read_scope(tools)?;
        Ok(self.policy.allow_partial_response())
    }

    pub fn accept_partial_response(
        &self,
        cp: &CheckpointData,
        termination: Termination,
        response: &ModelResponseData,
        output: &str,
    ) -> bool {
        if !self.partial_responses {
            return false;
        }
        self.policy.accept_partial_response(PartialResponse {
            output,
            message_text: &response.text,
            termination,
            finish: response.finish,
            correction: self.correction_status(),
            task_incomplete: cp.task_incomplete(),
            pending_verifications: cp.verifications.len(),
        })
    }

    pub(super) fn correction_status(&self) -> Option<CorrectionStatus> {
        self.pending.as_ref().map(|pending| match pending {
            PendingCorrection::Answer { .. } => CorrectionStatus::Answer,
            PendingCorrection::Submission { .. } => CorrectionStatus::Submission,
            PendingCorrection::AwaitingProgress { .. } => CorrectionStatus::AwaitingProgress,
        })
    }

    pub fn guidance(
        &self,
        tools: &[ToolSpec],
        state: &RunState,
        budget: &Budget,
    ) -> Option<String> {
        self.policy
            .guidance_with_context(GuidanceContext {
                tools,
                correction: self.correction_status(),
                remaining_corrections: self.max_corrections - self.corrections,
                task_incomplete: state.cp.task_incomplete(),
                pending_verifications: state.cp.verifications.len(),
                cache_epoch: self.cache_epoch,
                state,
                budget,
            })
            .filter(|text| valid_instruction(text))
    }

    pub fn review(&mut self, answer: &str) -> CompletionDecision {
        // A clarification during review can supersede an accepted draft.
        // Keep its outstanding instruction until we actually stop or replace it.
        self.limit(self.policy.check(answer, self.corrections))
    }

    pub fn review_submission(
        &mut self,
        call: &ToolCall,
        batch_size: usize,
        cp: &CheckpointData,
        batch_retries: Option<&mut BTreeSet<(String, String)>>,
    ) -> SubmissionReview {
        // Review every call. Only an identical retry in this batch can share
        // the first correction. The model has not seen its feedback yet.
        let decision = self.policy.check_submission_with_context(
            call,
            SubmissionContext {
                corrections: self.corrections,
                batch_size,
                remaining_calls: cp.pending.len() - 1,
                task_incomplete: cp.task_incomplete(),
                pending_verifications: cp.verifications.len(),
            },
        );
        if let CompletionDecision::Retry(text) = &decision
            && valid_instruction(text)
            && let Some(retries) = batch_retries
            && !retries.insert((fingerprint(&call.name, &call.arguments), digest(text)))
        {
            return SubmissionReview::DuplicateRetry;
        }
        SubmissionReview::Decision(self.limit(decision))
    }

    fn limit(&mut self, decision: CompletionDecision) -> CompletionDecision {
        if let CompletionDecision::Retry(feedback) = &decision {
            if self.corrections >= self.max_corrections || !valid_instruction(feedback) {
                return CompletionDecision::Reject;
            }
            self.corrections += 1;
        }
        decision
    }
}
