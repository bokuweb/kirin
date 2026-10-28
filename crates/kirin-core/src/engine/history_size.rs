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

// Measure the model-facing history without copying host-only evidence or buffering
// the encoded history. Byte reduction is a progress guard, not a token estimate.
pub(super) fn model_history_size(messages: &[Message]) -> Result<usize> {
    let mut size = EncodedSize::default();
    let mut serializer = serde_json::Serializer::new(&mut size);
    let mut sequence = serializer.serialize_seq(Some(messages.len()))?;
    for message in messages {
        if let Message::Tool {
            call_id,
            result,
            read_only,
        } = message
        {
            sequence.serialize_element(&Message::Tool {
                call_id: call_id.clone(),
                result: ToolResult::text(result.model_content()?),
                read_only: *read_only,
            })?;
        } else {
            sequence.serialize_element(message)?;
        }
    }
    sequence.end()?;
    Ok(size.0)
}
