//! Optional host checks on otherwise final assistant responses.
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
    max_corrections: u8,
    corrections: u8,
}

impl RunCheck {
    pub fn review(&mut self, answer: &str) -> CompletionDecision {
        let decision = self.policy.check(answer, self.corrections);
        if let CompletionDecision::Retry(feedback) = &decision {
            if self.corrections >= self.max_corrections
                || feedback.len() > 4096
                || feedback.trim().is_empty()
            {
                return CompletionDecision::Reject;
            }
            self.corrections += 1;
        }
        decision
    }
}
