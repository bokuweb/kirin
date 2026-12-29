//! Optional host checks on assistant answers and read-only submissions.
use crate::{RunInput, ToolCall, ToolResult, ToolSpec};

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

    /// Optional host-authored next step based on current evidence. Recomputed
    /// after compaction for each ordinary model request. Never persisted or
    /// charged as a correction. Blank or oversized hints are ignored.
    /// The catalog is the same snapshot the model will see.
    fn guidance(&self, _tools: &[ToolSpec]) -> Option<String> {
        None
    }

    /// Allow the optional tool-free partial answer when execution stops on a
    /// budget or lack of progress. Returning false keeps the original stop
    /// reason and uses the fixed unfinished-work message without another call.
    fn allow_partial_response(&self) -> bool {
        true
    }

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
    awaiting_correction: bool,
    max_corrections: u8,
    corrections: u8,
}

fn valid_instruction(text: &str) -> bool {
    text.len() <= 4096 && !text.trim().is_empty()
}

impl RunCheck {
    pub fn response_received(&mut self) {
        self.awaiting_correction = false;
    }

    pub fn allow_partial_response(&self) -> bool {
        !self.awaiting_correction && self.policy.allow_partial_response()
    }

    pub fn guidance(&self, tools: &[ToolSpec]) -> Option<String> {
        self.policy
            .guidance(tools)
            .filter(|text| valid_instruction(text))
    }

    pub fn review(&mut self, answer: &str) -> CompletionDecision {
        self.limit(self.policy.check(answer, self.corrections))
    }

    pub fn review_submission(&mut self, call: &ToolCall) -> CompletionDecision {
        self.limit(self.policy.check_submission(call, self.corrections))
    }

    fn limit(&mut self, decision: CompletionDecision) -> CompletionDecision {
        if let CompletionDecision::Retry(feedback) = &decision {
            if self.corrections >= self.max_corrections || !valid_instruction(feedback) {
                return CompletionDecision::Reject;
            }
            self.corrections += 1;
            self.awaiting_correction = true;
        }
        decision
    }
}
