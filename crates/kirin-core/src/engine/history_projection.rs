use crate::context::UNFINISHED_REMINDER;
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

// An oversized old result can otherwise hide all later corrections and evidence.
// Emit complete excerpts with explicit gaps when they fit.
pub(super) fn summary_prompt(messages: &[Message], limit: usize) -> Result<String> {
    const GAP: &str = r#"{"role":"context","text":"[History omitted]"}"#;
    let mut prefix = summary_history_json(messages, limit.saturating_add(1))?;
    if prefix.chars().nth(limit).is_none() {
        return Ok(prefix);
    }
    prefix.pop();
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
    if head.len() == 1 {
        return Ok(prefix);
    }
    let after_head = remaining;
    let mut tail = Vec::new();
    for group in groups.rev() {
        let Some((json, cost)) = summary_group(group, remaining)? else {
            break;
        };
        tail.push((json, cost));
        gap.end -= group.len();
        remaining -= cost;
    }
    // Two large batches can hide the latest correction from both excerpts.
    // Give the complete request priority over later results or reminders.
    if let Some(index) = messages
        .iter()
        .rposition(
            |m| matches!(m.as_ref(), MessageData::User { text } if text != UNFINISHED_REMINDER),
        )
        .filter(|index| gap.contains(index))
    {
        if index == gap.start || index + 1 == messages.len() {
            return Ok(prefix);
        }
        let extra_gap = GAP.len() + 1;
        let Some((request, cost)) = summary_group(
            &messages[index..=index],
            after_head.saturating_sub(extra_gap),
        )?
        else {
            return Ok(prefix);
        };
        // Drop the oldest groups first until the request fits.
        while cost + extra_gap > remaining {
            let Some((_, reclaimed)) = tail.pop() else {
                return Ok(prefix);
            };
            remaining += reclaimed;
        }
        head.push_str(GAP);
        head.push(',');
        head.push_str(&request[1..request.len() - 1]);
        head.push(',');
    } else if tail.is_empty() {
        return Ok(prefix);
    }
    head.push_str(GAP);
    for (group, _) in tail.iter().rev() {
        head.push(',');
        head.push_str(&group[1..group.len() - 1]);
    }
    head.push(']');
    Ok(head)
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
