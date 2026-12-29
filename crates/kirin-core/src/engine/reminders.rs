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
    pub pending: bool,
}

impl LoopReminders {
    pub fn observe(&mut self, batch: &[Message], catalog: &[ToolSpec]) {
        let Some(key) = read_batch_key(batch, catalog) else {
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
        self.pending = period.is_some() && self.period != period;
        self.period = period;
    }
}

// Ignore transport IDs and assistant prose. Include the whole result so a
// changing observation never looks like a loop. Stream into a fixed-size key.
fn read_batch_key(batch: &[Message], catalog: &[ToolSpec]) -> Option<[u8; 32]> {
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
        serde_json::to_writer(&mut hash, &(&call.name, &call.arguments, result)).ok()?;
    }
    Some(hash.finalize().into())
}
