use crate::{Message, Result, ToolResult};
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
        match message {
            Message::Tool {
                call_id,
                result,
                read_only,
            } => {
                sequence.serialize_element(&Message::Tool {
                    call_id: call_id.clone(),
                    result: ToolResult::text(result.model_content()?),
                    read_only: *read_only,
                })?;
            }
            Message::Assistant { text, calls, .. } if matches!(projection, Projection::Summary) => {
                // Replay-only reasoning must not become summary prompt text.
                sequence.serialize_element(&Message::Assistant {
                    text: text.clone(),
                    calls: calls.clone(),
                    reasoning: None,
                    replay: None,
                })?;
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

// Summaries use semantic content, with no clone of discarded host evidence or
// private reasoning. The final JSON buffer and semantic projections still allocate.
pub(super) fn summary_history_json(messages: &[Message]) -> Result<String> {
    let mut encoded = Vec::new();
    write_projected_history(messages, Projection::Summary, &mut encoded)?;
    String::from_utf8(encoded)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error).into())
}
