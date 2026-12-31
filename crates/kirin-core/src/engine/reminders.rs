//! Advisory reminders for open tasks, blank responses and repeated reads within one run.
use crate::{
    CheckpointData, Message, MessageData, ReadLimit, StepStatus, TaskState, ToolCall, ToolSpec,
};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

impl super::RunState {
    pub(super) fn work_budget_hint(
        &self,
        budget: &crate::Budget,
        has_tools: bool,
    ) -> Option<String> {
        let hint = if has_tools {
            self.tool_budget_hint(budget)
        } else {
            None
        };
        if self.no_progress == 0 || self.remaining_no_progress(budget) != 1 {
            return hint;
        }
        let mut text = hint.unwrap_or_default();
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str("One more step without progress may stop this run. Avoid empty replies and blocked repeats. Check unmet requirements before answering or submitting.");
        Some(text)
    }

    fn tool_budget_hint(&self, budget: &crate::Budget) -> Option<String> {
        let calls = budget.tool_calls.saturating_sub(self.progress.tool_calls);
        // A cache hit can break the visible failure streak without resetting
        // the engine's stop counter. Check the settled batch here.
        let risk = self.consecutive_errors > 0 && self.remaining_consecutive_errors(budget) == 1;
        let mut text = if matches!(calls, 1 | 2) {
            let unit = if calls == 1 { "call" } else { "calls" };
            format!(
                "Tool budget: at most {calls} {unit} left. Using the last call leaves no further work turn. Allow for any required verification or submission."
            )
        } else if risk {
            String::from("Tool budget:")
        } else {
            return None;
        };
        if risk {
            text.push_str(" Another tool error may stop this run. Review the failure before retrying. Avoid repeating actions with side effects.");
        }
        text.push_str(" Respect permissions.");
        Some(text)
    }
}

pub(super) fn task_hint(task: &TaskState) -> Option<String> {
    let open = task
        .steps
        .iter()
        .filter(|s| s.status != StepStatus::Completed)
        .count();
    let next = task
        .steps
        .iter()
        .position(|s| s.status == StepStatus::InProgress)
        .or_else(|| {
            task.steps
                .iter()
                .position(|s| s.status == StepStatus::Pending)
        })?
        + 1;
    let total = task.steps.len();
    Some(format!(
        "Task reminder: {open} of {total} steps open. Review step {next} against current evidence. If progress changed, use update_task_state with the entire plan, preserving unfinished steps. Do not repeat completed actions."
    ))
}

// Two laps of up to four reads or batches. A single repeated item gets
// an extra step of grace before the default same-call limit.
const MAX_PERIOD: usize = 4;

#[derive(Default)]
struct CycleWindow {
    history: VecDeque<[u8; 32]>,
    period: Option<usize>,
    notified: bool,
}

impl CycleWindow {
    fn push(&mut self, key: [u8; 32]) {
        // Check before eviction. After XAAAXAAA, either X or A can
        // continue an already visible loop of four or one, respectively.
        let continues = |p: usize| self.history[self.history.len() - p] == key;
        let mut ongoing = self.period.filter(|&p| continues(p));
        if ongoing.is_none() && self.notified {
            ongoing = (1..=MAX_PERIOD).find(|&p| self.ends_in_cycle(p) && continues(p));
        }
        if self.history.len() == 2 * MAX_PERIOD {
            self.history.pop_front();
        }
        self.history.push_back(key);
        self.notified &= ongoing.is_some();
        self.period = ongoing.or_else(|| (1..=MAX_PERIOD).find(|&p| self.ends_in_cycle(p)));
    }

    fn ends_in_cycle(&self, p: usize) -> bool {
        let required = if p == 1 { 3 } else { 2 * p };
        let len = self.history.len();
        len >= required && (len - required + p..len).all(|i| self.history[i] == self.history[i - p])
    }

    fn take_hint(&mut self) -> bool {
        self.period.is_some() && !std::mem::replace(&mut self.notified, true)
    }
}

#[derive(Default)]
pub(super) struct LoopReminders {
    blank_streak: u8,
    batches: CycleWindow,
    reads: CycleWindow,
    // Catalog changes reset the detector, so the index identifies a tool.
    failures: Option<(usize, Failures)>,
    epoch: Option<u64>,
    cycle_start: usize,
    final_cache_hit: bool,
    pending: Option<ReadHint>,
}

#[derive(Clone, Copy)]
enum ReadHint {
    Cycle { cached: bool },
    BlockedTool,
    BlockedCall,
    Failed,
}

// Two failures with the same arguments reach the engine's exact read guard.
// With different arguments, allow another attempt unless the tool is blocked.
enum Failures {
    First([u8; 32]),
    DifferentArgs,
    Pending,
    Notified,
    ToolBlocked,
}

impl LoopReminders {
    // Reuse dispatch and guidance samples. Only the suffix after the last
    // scope change can form a cycle. Failure limits span the entire run.
    pub fn observe_epoch(&mut self, epoch: u64, index: usize) {
        if self.epoch.replace(epoch).is_some_and(|old| old != epoch) {
            self.reads = CycleWindow::default();
            self.batches = CycleWindow::default();
            self.cycle_start = index;
            if matches!(self.pending, Some(ReadHint::Cycle { .. })) {
                self.pending = None;
            }
        }
    }

    pub fn record_final_cache_hit(&mut self) {
        self.final_cache_hit = true;
    }

    pub fn pending_hint(&self) -> Option<&'static str> {
        Some(match self.pending? {
            ReadHint::BlockedTool => {
                "Repeated reads are blocked on the last tool even with different arguments. Use existing evidence, try an authorized alternative or explain the blocker. Do not repeat denied requests."
            }
            ReadHint::BlockedCall => {
                "Repeated reads failed or reached a limit. The last tool cannot be retried with the same arguments. Use existing evidence, try an authorized alternative or explain the blocker. Do not repeat denied requests."
            }
            ReadHint::Failed => {
                "Repeated reads failed. Review the errors and permissions. Use an authorized alternative or explain the blocker. Do not repeat denied requests."
            }
            ReadHint::Cycle { cached: true } => {
                "Repeated reads returned identical results. The last read came from the engine cache and provides no independent confirmation. Use existing evidence, try an authorized alternative or explain the blocker. Verify outstanding work."
            }
            ReadHint::Cycle { cached: false } => {
                "Repeated reads returned identical results. Use existing evidence, change approach, or explain the blocker. Respect permissions and verify outstanding work."
            }
        })
    }

    pub fn consume_read_hint(&mut self) {
        self.pending = None;
    }

    pub fn observe_blank(&mut self) {
        self.blank_streak = self.blank_streak.saturating_add(1);
    }

    pub fn blank_hint(&self, cp: &CheckpointData, awaiting_progress: bool) -> Option<String> {
        if self.blank_streak != 1 {
            return None;
        }
        let mut hint = String::from("The last response was empty.");
        if awaiting_progress {
            hint.push_str(" Address the outstanding host requirements.");
        }
        let open_task = cp.task_incomplete();
        let unverified = !cp.verifications.is_empty();
        if open_task {
            hint.push_str(" Continue the unfinished task and keep its status accurate.");
        }
        if unverified {
            hint.push_str(" Resolve pending verification without repeating the change.");
        }
        if awaiting_progress || open_task || unverified {
            hint.push_str(" Take the next authorized step or explain the blocker.");
        } else {
            hint.push_str(
                " Use the available evidence to answer or take the next authorized step.",
            );
        }
        hint.push_str(" Do not repeat completed actions.");
        Some(hint)
    }

    pub fn observe(
        &mut self,
        batch: &[Message],
        catalog: &[ToolSpec],
        read_limit: impl FnOnce(&ToolSpec, Option<&ToolCall>) -> Option<ReadLimit>,
    ) {
        self.blank_streak = 0;
        // Provenance affects advice, not cycle identity. A refresh can
        // produce the very same observation as a cache hit.
        let cached = std::mem::take(&mut self.final_cache_hit);
        let notified_period = self.reads.period.filter(|_| self.reads.notified);
        let Some((key, count, limit)) = self.observe_reads(batch, catalog, read_limit) else {
            *self = Self::default();
            return;
        };
        let repeated = self.batches.history.back() == Some(&key);
        self.batches.push(key);
        let batch_hint = self.batches.take_hint();
        // The prefix of a repeated batch can interrupt its own trailing
        // cycle. Preserve the notification if that same cycle returns.
        if repeated
            && let Some(p) = notified_period
            && p <= count
            && self.reads.ends_in_cycle(p)
        {
            self.reads.notified = true;
        }
        // Prefer the underlying read cycle so regrouping it never produces
        // a second reminder. Keep the three-batch threshold when each lap
        // is exactly one identical batch.
        let cycle = match self.reads.period {
            None => batch_hint,
            Some(p) if p == count && repeated && self.batches.period.is_none() => false,
            Some(_) => self.reads.take_hint(),
        };
        self.pending = match &mut self.failures {
            Some((_, state))
                if matches!(limit, Some(ReadLimit::AdapterErrors | ReadLimit::PerTool)) =>
            {
                *state = Failures::ToolBlocked;
                Some(ReadHint::BlockedTool)
            }
            Some((_, Failures::Notified | Failures::ToolBlocked)) => None,
            Some((_, state)) if limit.is_some() || matches!(state, Failures::Pending) => {
                *state = Failures::Notified;
                Some(if limit.is_some() {
                    ReadHint::BlockedCall
                } else {
                    ReadHint::Failed
                })
            }
            _ if cycle => Some(ReadHint::Cycle { cached }),
            _ => None,
        };
    }

    // Ignore transport IDs and assistant prose. Include the whole result so a
    // changing observation never looks like a loop. Stream into a fixed-size key.
    fn observe_reads(
        &mut self,
        batch: &[Message],
        catalog: &[ToolSpec],
        read_limit: impl FnOnce(&ToolSpec, Option<&ToolCall>) -> Option<ReadLimit>,
    ) -> Option<([u8; 32], usize, Option<ReadLimit>)> {
        let (first, results) = batch.split_first()?;
        let MessageData::Assistant { calls, .. } = first.as_ref() else {
            return None;
        };
        // Settling the last call flushes notices after all paired results.
        // Each notice is already part of its producer's result fingerprint.
        let (results, notices) = results.split_at_checked(calls.len())?;
        let mut cycle_start = std::mem::take(&mut self.cycle_start);
        if cycle_start >= calls.len()
            || !notices
                .iter()
                .all(|m| matches!(m.as_ref(), MessageData::ToolContext { .. }))
        {
            return None;
        }
        let mut hash = Sha256::new();
        for (position, (call, message)) in calls.iter().zip(results).enumerate() {
            let MessageData::Tool {
                call_id,
                result,
                read_only,
            } = message.as_ref()
            else {
                return None;
            };
            if call.id != *call_id {
                return None;
            }
            let Some(index) = catalog.iter().position(|spec| {
                spec.name == call.name
                    && *read_only
                    && !spec.local
                    && !spec.policy.poll()
                    && spec.policy.read_only()
            }) else {
                // A non-read ends both streaks. Later reads in this batch
                // can start fresh, subject to the last scope change.
                self.failures = None;
                self.reads = CycleWindow::default();
                self.batches = CycleWindow::default();
                hash = Sha256::new();
                cycle_start = cycle_start.max(position + 1);
                continue;
            };
            let mut read = Sha256::new();
            serde_json::to_writer(&mut read, &(&call.name, &call.arguments)).ok()?;
            if result.is_error {
                let args = read.clone().finalize().into();
                let state = match self.failures.take().filter(|(tool, _)| *tool == index) {
                    None => Failures::First(args),
                    Some((_, Failures::First(first))) if first != args => Failures::DifferentArgs,
                    Some((_, state @ (Failures::Notified | Failures::ToolBlocked))) => state,
                    _ => Failures::Pending,
                };
                self.failures = Some((index, state));
            } else {
                self.failures = None;
            }
            if position < cycle_start {
                continue;
            }
            serde_json::to_writer(&mut read, result).ok()?;
            let key: [u8; 32] = read.finalize().into();
            hash.update(key);
            self.reads.push(key);
        }
        if cycle_start == calls.len() {
            return None;
        }
        // Dispatch counters can outlive a failure streak. Check only the
        // final failed read after validating the entire batch.
        let limit = match self.failures {
            None | Some((_, Failures::ToolBlocked)) => None,
            // After the first hint, only a newly blocked tool merits an
            // update. Skip fingerprinting another set of arguments.
            Some((index, Failures::Notified)) => read_limit(&catalog[index], None),
            Some((index, _)) => read_limit(&catalog[index], calls.last()),
        };
        Some((hash.finalize().into(), calls.len() - cycle_start, limit))
    }
}

#[test]
fn a_short_repeat_inside_an_established_cycle_does_not_rearm_the_hint() {
    let mut window = CycleWindow::default();
    for key in b"AAABAAAB" {
        window.push([*key; 32]);
    }
    assert!(window.take_hint());
    for key in b"AAABAAAB" {
        window.push([*key; 32]);
        assert!(!window.take_hint());
    }
}
