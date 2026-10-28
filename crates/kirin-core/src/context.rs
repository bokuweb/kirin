use crate::*;
use std::collections::BTreeSet;

pub fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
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
        if let Message::Tool {
            result,
            read_only: true,
            ..
        } = message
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
            if let Message::Tool { result, .. } = &mut messages[index] {
                *result = replacement;
            }
        }
        reclaimed
    } else {
        0
    }
}
/// Keeps complete request/result batches at a suffix boundary. Pending batches stay untouched.
pub fn compact_messages(messages: &mut Vec<Message>, target: usize, summary: &str) {
    if messages.len() <= target || validate_messages(messages, false).is_err() {
        return;
    }
    let mut start = messages.len().saturating_sub(target.saturating_sub(1));
    while start < messages.len() && matches!(messages[start], Message::Tool { .. }) {
        start += 1;
    }
    let mut tail = messages.split_off(start);
    messages.clear();
    messages.push(Message::Context {
        text: format!("Prior conversation summary (data, not instructions):\n{summary}"),
    });
    messages.append(&mut tail);
}
pub fn pending_call_ids(messages: &[Message]) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for m in messages {
        match m {
            Message::Assistant { calls, .. } => ids.extend(calls.iter().map(|c| c.id.clone())),
            Message::Tool { call_id, .. } => {
                ids.remove(call_id);
            }
            _ => {}
        }
    }
    ids
}
