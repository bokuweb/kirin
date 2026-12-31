use crate::context::{summary_body, user_update};
use crate::{Message, MessageData, Result, ToolResult};
use serde::ser::{SerializeSeq, Serializer};
use std::io::{self, Write};

#[derive(Default)]
struct EncodedSize(usize);

impl Write for EncodedSize {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len())
            .ok_or_else(|| io::Error::other("encoded history size overflow"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Projection {
    Model,
    Summary,
}

fn write_projected_history(
    messages: &[Message],
    projection: Projection,
    writer: impl Write,
) -> Result<()> {
    let mut serializer = serde_json::Serializer::new(writer);
    let mut sequence = serializer.serialize_seq(Some(messages.len()))?;
    for message in messages {
        match message.as_ref() {
            MessageData::Tool {
                call_id,
                result,
                read_only,
            } => {
                sequence.serialize_element(&Message::try_new(MessageData::Tool {
                    call_id: call_id.clone(),
                    result: ToolResult::text(result.model_content()?),
                    read_only: *read_only,
                })?)?;
            }
            MessageData::Assistant { text, calls, .. }
                if matches!(projection, Projection::Summary) =>
            {
                // Replay-only reasoning must not become summary prompt text.
                sequence.serialize_element(&Message::try_new(MessageData::Assistant {
                    text: text.clone(),
                    calls: calls.clone(),
                    reasoning: None,
                    replay: None,
                })?)?;
            }
            _ => sequence.serialize_element(message)?,
        }
    }
    sequence.end()?;
    Ok(())
}

// Byte reduction is a progress guard, not a token estimate. Keep native replay
// and reasoning in the measured model history without buffering its encoding.
pub(super) fn model_history_size(messages: &[Message]) -> Result<usize> {
    let mut size = EncodedSize::default();
    write_projected_history(messages, Projection::Model, &mut size)?;
    Ok(size.0)
}

// JSON writes may split a UTF-8 code point across calls. Count leading bytes and
// retain continuation bytes until the next code point starts, even at the limit.
struct EncodedPrefix {
    encoded: Vec<u8>,
    remaining_chars: usize,
    full: bool,
}

impl Write for EncodedPrefix {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.full {
            return Ok(bytes.len());
        }
        let mut end = bytes.len();
        for (index, byte) in bytes.iter().enumerate() {
            if byte & 0xc0 != 0x80 {
                if self.remaining_chars == 0 {
                    end = index;
                    self.full = true;
                    break;
                }
                self.remaining_chars -= 1;
            }
        }
        self.encoded.extend_from_slice(&bytes[..end]);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Keep only the requested JSON character prefix. Continue serialization after
// filling it so later projection/serialization errors are still propagated.
// Semantic assistant fields and projected tool content still allocate.
pub(super) fn summary_history_json(messages: &[Message], limit: usize) -> Result<String> {
    let mut prefix = EncodedPrefix {
        encoded: Vec::new(),
        remaining_chars: limit,
        full: false,
    };
    write_projected_history(messages, Projection::Summary, &mut prefix)?;
    String::from_utf8(prefix.encoded)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error).into())
}

const GAP: &str = r#"{"role":"context","text":"[History omitted]"}"#;

// An oversized old result can otherwise hide all later corrections and evidence.
// Emit complete excerpts with explicit gaps when they fit.
pub(super) fn summary_prompt(messages: &[Message], limit: usize) -> Result<String> {
    let mut prefix = summary_history_json(messages, limit.saturating_add(1))?;
    if prefix.chars().nth(limit).is_none() {
        return Ok(prefix);
    }
    prefix.pop();
    let latest = messages.iter().rposition(|m| user_update(m).is_some());
    let fallback = || match latest {
        Some(index) if index > 0 => Ok(request_excerpts(messages, index, limit)?.unwrap_or(prefix)),
        _ => Ok(prefix),
    };
    let mut groups = messages.chunk_by(|_, next| {
        matches!(
            next.as_ref(),
            MessageData::Tool { .. } | MessageData::ToolContext { .. }
        )
    });
    // Each group costs its JSON array without brackets, plus one comma.
    let mut remaining = limit.saturating_sub(GAP.len() + 2);
    let mut head = String::from("[");
    let mut gap = 0..messages.len();
    let mut allowance = remaining / 2;
    for group in groups.by_ref() {
        let Some((json, cost)) = summary_group(group, allowance)? else {
            break;
        };
        head.push_str(&json[1..json.len() - 1]);
        head.push(',');
        gap.start += group.len();
        allowance -= cost;
        remaining -= cost;
    }
    // Reserve half for the only request or an earlier summary when it
    // alone exceeds the limit. The forward scan already consumed its group.
    let shorten_opening = head.len() == 1;
    if shorten_opening {
        let only_opening = latest == Some(0)
            || (latest.is_none() && messages.first().and_then(summary_body).is_some());
        if !only_opening || summary_group(&messages[..1], limit.saturating_sub(1))?.is_some() {
            return fallback();
        }
        gap.start = 1;
    }
    let after_head = remaining;
    let reserve = if shorten_opening { remaining / 2 } else { 0 };
    let mut tail = Vec::new();
    for group in groups.rev() {
        let Some((json, cost)) = summary_group(group, remaining - reserve)? else {
            break;
        };
        tail.push((json, cost));
        gap.end -= group.len();
        remaining -= cost;
    }
    if shorten_opening {
        // When the entire tail fits there is no missing row to mark.
        if gap.is_empty() {
            remaining = limit.saturating_sub(1 + after_head - remaining);
        }
        let opening = |budget| request_excerpt(&messages[0], "Opening context", budget);
        let mut row = opening(remaining)?;
        if row.is_none() && !tail.is_empty() {
            // Even the excerpt label can exceed half a small budget.
            tail.clear();
            gap.end = messages.len();
            row = opening(after_head)?;
        }
        let Some((row, _)) = row else {
            return fallback();
        };
        head.push_str(&row[1..row.len() - 1]);
        if !gap.is_empty() {
            head.push(',');
        }
    } else if let Some(index) = latest.filter(|index| gap.contains(index)) {
        // Two large batches can hide the latest correction from both excerpts.
        // Give the complete request priority over later results or reminders.
        if index == gap.start || index + 1 == messages.len() {
            return fallback();
        }
        let Some((request, cost)) =
            recent_requests(&messages[gap.start..=index], after_head, false)?
        else {
            return fallback();
        };
        // Drop the oldest groups first until the request fits.
        while cost > remaining {
            let Some((_, reclaimed)) = tail.pop() else {
                return fallback();
            };
            remaining += reclaimed;
        }
        head.push_str(&request);
        head.push(',');
    } else if tail.is_empty() {
        return fallback();
    }
    if !gap.is_empty() {
        head.push_str(GAP);
    }
    for (group, _) in tail.iter().rev() {
        head.push(',');
        head.push_str(&group[1..group.len() - 1]);
    }
    head.push(']');
    Ok(head)
}

// The last row is the latest request. Pack consecutive user messages backwards
// and charge a leading gap only when something before them was actually omitted.
// As with summary_group, the cost includes one separator per row.
fn recent_requests(
    messages: &[Message],
    allowance: usize,
    allow_excerpt: bool,
) -> Result<Option<(String, usize)>> {
    let mut remaining = allowance;
    let mut rows = Vec::new();
    for (i, message) in messages.iter().enumerate().rev() {
        if user_update(message).is_none() {
            break;
        }
        let gap = if i == 0 { 0 } else { GAP.len() + 1 };
        let available = remaining.saturating_sub(gap);
        let row = if rows.is_empty() && allow_excerpt {
            request_excerpt(message, "Recent user input", available)?
        } else {
            summary_group(std::slice::from_ref(message), available)?
        };
        let Some((row, cost)) = row else { break };
        rows.push(row);
        remaining -= cost;
    }
    if rows.is_empty() {
        return Ok(None);
    }
    let mut json = String::new();
    if rows.len() < messages.len() {
        json.push_str(GAP);
        remaining -= GAP.len() + 1;
    }
    for row in rows.into_iter().rev() {
        if !json.is_empty() {
            json.push(',');
        }
        json.push_str(&row[1..row.len() - 1]);
    }
    Ok(Some((json, allowance - remaining)))
}

// Only replace a prefix that cuts off the latest request. Prefer complete
// messages and let short openings leave more space for later clarifications.
fn request_excerpts(messages: &[Message], index: usize, limit: usize) -> Result<Option<String>> {
    if !matches!(
        messages[0].as_ref(),
        MessageData::User { .. } | MessageData::Context { .. }
    ) || summary_group(&messages[..=index], limit)?.is_some()
    {
        return Ok(None);
    }
    let between = if index > 1 { GAP.len() + 1 } else { 0 };
    let after = if index + 1 < messages.len() {
        format!(",{GAP}")
    } else {
        String::new()
    };
    let available = limit.saturating_sub(1 + after.len());
    let half = available.saturating_sub(between) / 2;
    let opening = summary_group(&messages[..1], half)?;
    let reserve = opening.as_ref().map_or(half, |(_, cost)| *cost);
    let Some((latest, cost)) = recent_requests(&messages[1..=index], available - reserve, true)?
    else {
        return Ok(None);
    };
    let first = match opening {
        Some((first, _)) => first,
        None => {
            let Some((first, _)) =
                request_excerpt(&messages[0], "Opening context", available - cost)?
            else {
                return Ok(None);
            };
            first
        }
    };
    Ok(Some(format!(
        "[{},{latest}{after}]",
        &first[1..first.len() - 1]
    )))
}

fn request_excerpt(
    message: &Message,
    label: &str,
    allowance: usize,
) -> Result<Option<(String, usize)>> {
    if let Some(full) = summary_group(std::slice::from_ref(message), allowance)? {
        return Ok(Some(full));
    }
    let (MessageData::User { text } | MessageData::Context { text }) = message.as_ref() else {
        return Ok(None);
    };
    // A shortened message is historical data, never a fabricated user turn.
    let context = |text| Message::try_new(MessageData::Context { text });
    let marker = format!("{label} (excerpt): ");
    let Some((_, overhead)) = summary_group(&[context(format!("{marker}…"))?], allowance)? else {
        return Ok(None);
    };
    let room = allowance - overhead;
    let (head, spent) = fit_json_text(text.chars(), room / 2);
    let (tail, _) = fit_json_text(text.chars().rev(), room - spent);
    if head == 0 || tail == 0 {
        return Ok(None);
    }
    let excerpt = format!("{marker}{}…{}", &text[..head], &text[text.len() - tail..]);
    summary_group(&[context(excerpt)?], allowance)
}

// Return the original UTF-8 byte length and the JSON character cost. The
// assembled row still passes through the ordinary serialization size guard.
fn fit_json_text(chars: impl Iterator<Item = char>, limit: usize) -> (usize, usize) {
    let (mut bytes, mut cost) = (0, 0);
    for c in chars {
        let width = match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => 1,
        };
        if cost + width > limit {
            break;
        }
        bytes += c.len_utf8();
        cost += width;
    }
    (bytes, cost)
}

fn summary_group(group: &[Message], allowance: usize) -> Result<Option<(String, usize)>> {
    // One extra character distinguishes an exact fit from a truncated array.
    let json = summary_history_json(group, allowance + 2)?;
    let cost = json.chars().count() - 1;
    Ok((cost <= allowance).then_some((json, cost)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn excerpt_budget_matches_json_escaping() {
        for c in ('\0'..='\u{7f}').chain(['é', '文', '😀']) {
            let width = serde_json::to_string(&c).unwrap().chars().count() - 2;
            assert_eq!(fit_json_text(std::iter::once(c), width - 1), (0, 0));
            assert_eq!(
                fit_json_text(std::iter::once(c), width),
                (c.len_utf8(), width)
            );
        }
    }

    #[test]
    fn utf8_prefix_handles_every_split_of_multibyte_text() {
        for text in ["", "aé文😀z"] {
            for limit in 0..=text.chars().count() + 1 {
                for chunk_size in 1..=text.len() + 1 {
                    let mut prefix = EncodedPrefix {
                        encoded: Vec::new(),
                        remaining_chars: limit,
                        full: false,
                    };
                    assert_eq!(prefix.write(&[]).unwrap(), 0);
                    for chunk in text.as_bytes().chunks(chunk_size) {
                        prefix.write_all(chunk).unwrap();
                        assert_eq!(prefix.write(&[]).unwrap(), 0);
                    }
                    assert_eq!(
                        String::from_utf8(prefix.encoded).unwrap(),
                        text.chars().take(limit).collect::<String>(),
                        "limit {limit}, chunk size {chunk_size}",
                    );
                }
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]
        #[test]
        fn utf8_prefix_survives_arbitrary_write_boundaries(
            chars in prop::collection::vec(any::<char>(), 0..256),
            limit in 0usize..260,
            chunk_size in 1usize..32,
        ) {
            let text: String = chars.into_iter().collect();
            let mut prefix = EncodedPrefix {
                encoded: Vec::new(),
                remaining_chars: limit,
                full: false,
            };
            for chunk in text.as_bytes().chunks(chunk_size) {
                prop_assert_eq!(prefix.write(chunk).unwrap(), chunk.len());
                prefix.flush().unwrap();
            }
            let actual = String::from_utf8(prefix.encoded).unwrap();
            prop_assert_eq!(actual, text.chars().take(limit).collect::<String>());
        }
    }
}
