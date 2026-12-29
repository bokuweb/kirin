//! Optional host checks on assistant answers and read-only submissions.
use crate::{RunInput, ToolCall, ToolResult};

/// Host-owned configuration. The factory creates isolated state for each run,
/// including each resume. It can seed the check from application-owned facts.
pub struct CompletionGate {
    max_corrections: u8,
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
            start: Box::new(move |input| Box::new(start(input))),
        }
    }

    pub(super) fn start(&self, input: &RunInput) -> RunCheck {
        RunCheck {
            policy: (self.start)(input),
            max_corrections: self.max_corrections,
            corrections: 0,
            awaiting_correction: false,
        }
    }
}

/// Keep only the facts needed for this run. Callbacks are synchronous and must
/// be quick and nonblocking. They do not authorize or execute tools.
pub trait CompletionCheck: Send + Sync {
    /// A successful, committed toolbox execution in dispatch order. Cache hits,
    /// local handoffs, harness controls, errors and automatic verification reads
    /// are excluded. Treat result contents as untrusted data.
    fn observe(&mut self, _call: &ToolCall, _result: &ToolResult) {}

    /// Called after built-in task and verification checks. The public answer
    /// may be empty for a reasoning-only response. No private replay is exposed.
    fn check(&self, answer: &str, corrections: u8) -> CompletionDecision;

    /// Inspect a validated, non-local read before cache lookup or execution.
    /// Return Accept for unrelated tools. For submission tools, Retry denies
    /// dispatch and returns feedback as a tool error. Both exit paths share
    /// the same correction limit. This cannot override toolbox policy.
    fn check_submission(&self, _call: &ToolCall, _corrections: u8) -> CompletionDecision {
        CompletionDecision::Accept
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

pub(super) struct RunCheck {
    pub policy: Box<dyn CompletionCheck>,
    pub awaiting_correction: bool,
    max_corrections: u8,
    corrections: u8,
}

impl RunCheck {
    pub fn review(&mut self, answer: &str) -> CompletionDecision {
        self.limit(self.policy.check(answer, self.corrections))
    }

    pub fn review_submission(&mut self, call: &ToolCall) -> CompletionDecision {
        self.limit(self.policy.check_submission(call, self.corrections))
    }

    fn limit(&mut self, decision: CompletionDecision) -> CompletionDecision {
        if let CompletionDecision::Retry(feedback) = &decision {
            if self.corrections >= self.max_corrections
                || feedback.len() > 4096
                || feedback.trim().is_empty()
            {
                return CompletionDecision::Reject;
            }
            self.corrections += 1;
            self.awaiting_correction = true;
        }
        decision
    }
}
