//! Advisory detection of repeated, fully settled read batches within one run.
use crate::{Message, MessageData, ToolSpec};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

// Two laps of up to four model steps. A single repeated read gets an extra
// step of grace, still leaving room before the default same-call limit.
const MAX_PERIOD: usize = 4;

#[derive(Default)]
pub(super) struct LoopReminders {
    history: VecDeque<[u8; 32]>,
    period: Option<usize>,
    last_read: [u8; 32],
    streak: u8,
    pub pending: bool,
}

impl LoopReminders {
    pub fn observe(&mut self, batch: &[Message], catalog: &[ToolSpec]) {
        self.pending = false;
        let Some(key) = self.observe_reads(batch, catalog) else {
            *self = Self::default();
            return;
        };
        if self.history.len() == 2 * MAX_PERIOD {
            self.history.pop_front();
        }
        self.history.push_back(key);
        let recent = self.history.make_contiguous();
        let period = (1..=MAX_PERIOD).find(|&p| {
            let required = if p == 1 { 3 } else { 2 * p };
            recent.len() >= required && {
                let tail = &recent[recent.len() - required..];
                tail[p..] == tail[..required - p]
            }
        });
        // A single streak can cross several batch boundaries. Avoid a
        // second hint when whole batches subsequently match as well.
        self.pending |= self.streak < 3 && period.is_some() && self.period != period;
        self.period = period;
    }

    // Ignore transport IDs and assistant prose. Include the whole result so a
    // changing observation never looks like a loop. Stream into a fixed-size key.
    fn observe_reads(&mut self, batch: &[Message], catalog: &[ToolSpec]) -> Option<[u8; 32]> {
        let (first, results) = batch.split_first()?;
        let MessageData::Assistant { calls, .. } = first.as_ref() else {
            return None;
        };
        if calls.is_empty() || calls.len() != results.len() {
            return None;
        }
        let mut hash = Sha256::new();
        for (call, message) in calls.iter().zip(results) {
            let spec = catalog.iter().find(|spec| spec.name == call.name)?;
            let MessageData::Tool {
                call_id,
                result,
                read_only: true,
            } = message.as_ref()
            else {
                return None;
            };
            if call.id != *call_id || spec.local || spec.policy.poll() || !spec.policy.read_only() {
                return None;
            }
            let mut read = Sha256::new();
            serde_json::to_writer(&mut read, &(&call.name, &call.arguments, result)).ok()?;
            let key: [u8; 32] = read.finalize().into();
            hash.update(key);
            if self.last_read != key {
                self.last_read = key;
                self.streak = 0;
                // A different read later in this response already changed course.
                self.pending = false;
            }
            self.streak = self.streak.saturating_add(1);
            self.pending |= self.streak == 3;
        }
        Some(hash.finalize().into())
    }
}
