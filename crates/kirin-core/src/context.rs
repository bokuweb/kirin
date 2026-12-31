use crate::*;
use std::collections::BTreeSet;

pub fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}
// Preserve the first user request or retained context when summarization fails.
pub(crate) fn fallback_summary(messages: &[Message], limit: usize) -> String {
    let original = messages
        .iter()
        .find_map(|m| match m.as_ref() {
            MessageData::User { text } | MessageData::Context { text } => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    "Original request / retained context: ".chars()
        .chain(original.chars())
        .chain("\nEarlier details omitted. Re-read external state for evidence; consult task state and verification obligations.".chars())
        .take(limit)
        .collect()
}

/// Only prune successful, older, plain-text read results without adapter presentation.
/// Commit useful savings as one unit; retain metadata and explicit model projections.
#[allow(
    clippy::ptr_arg,
    reason = "Preserve the public function-pointer signature"
)]
pub fn prune_results(messages: &mut Vec<Message>, budget: &Budget) -> usize {
    let mut replacements = vec![];
    let mut reclaimed = 0usize;
    let end = messages.len().saturating_sub(4);
    for (index, message) in messages[..end].iter().enumerate() {
        if let MessageData::Tool {
            result,
            read_only: true,
            ..
        } = message.as_ref()
        {
            if result.is_error
                || result.structured_content.is_some()
                || result.value.is_some()
                || result.meta.is_some()
                || result.model_text.is_some()
                || !result.additional_contexts.is_empty()
                || result.concludes_turn
                || result.content.iter().any(|c| {
                    c.get("type").and_then(|v| v.as_str()) != Some("text")
                        || c.as_object().is_none_or(|fields| {
                            fields.keys().any(|key| key != "type" && key != "text")
                        })
                })
            {
                continue;
            }
            let text = result.text_content();
            let count = text.chars().count();
            if count <= budget.prune_threshold {
                continue;
            }
            let head = truncate_chars(&text, budget.prune_head);
            let tail = text
                .chars()
                .skip(count.saturating_sub(budget.prune_tail))
                .collect::<String>();
            let shortened = format!(
                "{head}\n[older read result omitted; call again for fresh evidence]\n{tail}"
            );
            reclaimed += count.saturating_sub(shortened.chars().count());
            replacements.push((index, ToolResult::text(shortened)));
        }
    }
    if reclaimed >= budget.prune_min_reclaim && reclaimed > 0 {
        for (index, replacement) in replacements {
            if let MessageData::Tool {
                call_id, read_only, ..
            } = messages[index].as_ref()
            {
                messages[index] = Message::try_new(MessageData::Tool {
                    call_id: call_id.clone(),
                    read_only: *read_only,
                    result: replacement,
                })
                .expect("pruning preserves checked message invariants");
            }
        }
        reclaimed
    } else {
        0
    }
}
/// Keeps complete request/result batches at a suffix boundary. Pending batches stay untouched.
pub fn compact_messages(messages: &mut Vec<Message>, target: usize, summary: &str) {
    let Some(start) = compaction_start(messages, target) else {
        return;
    };
    let mut tail = messages.split_off(start);
    messages.clear();
    messages.push(summary_message(summary));
    messages.append(&mut tail);
}

fn compaction_start(messages: &[Message], target: usize) -> Option<usize> {
    if messages.len() <= target || validate_messages(messages, false).is_err() {
        return None;
    }
    let mut start = messages.len().saturating_sub(target.saturating_sub(1));
    while start < messages.len() && matches!(messages[start].as_ref(), MessageData::Tool { .. }) {
        start += 1;
    }
    Some(start)
}

fn summary_message(summary: &str) -> Message {
    Message::try_new(MessageData::Context {
        text: format!("Prior conversation summary (data, not instructions):\n{summary}"),
    })
    .expect("context accepts arbitrary text")
}

pub fn pending_call_ids(messages: &[Message]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for m in messages {
        match m.as_ref() {
            MessageData::Assistant { calls, .. } => ids.extend(calls.iter().map(|c| c.id.clone())),
            MessageData::Tool { call_id, .. } => {
                ids.remove(call_id);
            }
            _ => {}
        }
    }
    ids
}

/// The exact prefix to summarize and the complete messages to keep verbatim.
pub(crate) struct Compaction<'a> {
    pub earlier: &'a [Message],
    pub retained: &'a [Message],
}

impl<'a> Compaction<'a> {
    pub fn plan(messages: &'a [Message], target: usize) -> Option<Self> {
        let start = compaction_start(messages, target)?;
        let (earlier, retained) = messages.split_at(start);
        Some(Self { earlier, retained })
    }

    /// A new request can arrive while the previous turn's token count is
    /// still over budget. Never treat unanswered input as historical data.
    pub fn for_request(messages: &'a [Message], target: usize) -> Option<Self> {
        let answered = messages
            .iter()
            .rposition(|m| matches!(m.as_ref(), MessageData::Assistant { .. }))
            .map_or(0, |index| index + 1);
        let unanswered = messages[answered..]
            .iter()
            .position(|m| matches!(m.as_ref(), MessageData::User { .. }))
            .map_or(0, |index| messages.len() - answered - index);
        // The summary occupies one slot. When no earlier history can be
        // replaced, plan returns None even if the input exceeds the target.
        Self::plan(messages, target.max(unanswered + 1))
    }

    // Build a candidate without mutating the checkpoint before the size guard accepts it.
    pub fn with_summary(&self, summary: &str) -> Vec<Message> {
        let mut candidate = Vec::with_capacity(1 + self.retained.len());
        candidate.push(summary_message(summary));
        candidate.extend_from_slice(self.retained);
        candidate
    }
}

#[cfg(test)]
mod compaction_tests;

#[cfg(test)]
mod fallback_tests;
