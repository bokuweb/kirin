//! Bounded SSE decoding. HTTP chunk boundaries never become text boundaries.
//! Repeated fields replace earlier values; extensions and invalid retries are ignored.
use super::{Events, SseError};
use futures::{Stream, StreamExt, stream};
use sse_stream::Sse;
use std::{fmt, num::NonZeroUsize};

#[derive(Debug)]
struct EventLimit(usize);
impl fmt::Display for EventLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SSE event exceeded the nonzero limit of {} bytes",
            self.0
        )
    }
}
impl std::error::Error for EventLimit {}
pub(super) fn is_limit_error(error: &SseError) -> bool {
    matches!(error, SseError::Body(error) if error.is::<EventLimit>())
}

struct Decoder {
    limit: NonZeroUsize,
    retained: usize,
    line_size: usize,
    line: Vec<u8>,
    comment: bool,
    skip_lf: bool,
    first_line: bool,
    event: Sse,
}
impl Decoder {
    fn try_new(limit: usize) -> Result<Self, EventLimit> {
        Ok(Self {
            limit: NonZeroUsize::new(limit).ok_or(EventLimit(limit))?,
            retained: 0,
            line_size: 0,
            line: Vec::new(),
            comment: false,
            skip_lf: false,
            first_line: true,
            event: Sse::default(),
        })
    }
    fn check_size(&self) -> Result<(), EventLimit> {
        if self.retained.saturating_add(self.line_size) > self.limit.get() {
            Err(EventLimit(self.limit.get()))
        } else {
            Ok(())
        }
    }
    fn byte(&mut self, byte: u8) -> Result<Option<Sse>, EventLimit> {
        if std::mem::take(&mut self.skip_lf) && byte == b'\n' {
            return Ok(None);
        }
        if matches!(byte, b'\r' | b'\n') {
            self.skip_lf = byte == b'\r';
            let size = std::mem::take(&mut self.line_size);
            if size == 0 {
                self.first_line = false;
                self.retained = 0;
                let event = std::mem::take(&mut self.event);
                return Ok(event.data.is_some().then_some(event));
            }
            if !self.comment {
                // Charge every non-comment field, including ignored/overwritten
                // fields, so extensions cannot evade the remote input budget.
                self.retained = self.retained.saturating_add(size).saturating_add(1);
                self.check_size()?;
            }
            let output = self.finish_line();
            self.line.clear();
            self.comment = false;
            self.first_line = false;
            return Ok(output);
        }
        if self.line_size == 0 {
            self.comment = byte == b':';
        }
        self.line_size = self.line_size.saturating_add(1);
        self.check_size()?;
        if !self.comment {
            self.line.push(byte);
        }
        Ok(None)
    }
    fn finish_line(&mut self) -> Option<Sse> {
        let raw = if self.first_line {
            self.line
                .strip_prefix(b"\xef\xbb\xbf")
                .unwrap_or(&self.line)
        } else {
            &self.line
        };
        let line = String::from_utf8_lossy(raw);
        let (field, value) = line.split_once(':').unwrap_or((&line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                if let Some(data) = &mut self.event.data {
                    data.push('\n');
                    data.push_str(value);
                } else {
                    self.event.data = Some(value.into());
                }
            }
            "event" => self.event.event = (!value.is_empty()).then(|| value.into()),
            "id" if !value.contains('\0') => self.event.id = Some(value.into()),
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                // A retry directive takes effect immediately, even if the body
                // disconnects before its next blank line or data field.
                if let Ok(retry) = value.parse() {
                    return Some(Sse {
                        retry: Some(retry),
                        ..Sse::default()
                    });
                }
            }
            _ => {}
        }
        None
    }
}

pub(super) fn decode<S, B, E>(source: S, limit: usize) -> Events
where
    S: Stream<Item = Result<B, E>> + Send + 'static,
    B: AsRef<[u8]> + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    let decoder = match Decoder::try_new(limit) {
        Ok(decoder) => decoder,
        Err(error) => return stream::once(async { Err(SseError::Body(Box::new(error))) }).boxed(),
    };
    let state = (source.boxed(), None::<B>, 0, decoder, false);
    stream::unfold(
        state,
        |(mut source, mut chunk, mut offset, mut decoder, done)| async move {
            if done {
                return None;
            }
            loop {
                if let Some(bytes) = &chunk {
                    while offset < bytes.as_ref().len() {
                        let byte = bytes.as_ref()[offset];
                        offset += 1;
                        match decoder.byte(byte) {
                            Ok(Some(event)) => {
                                return Some((Ok(event), (source, chunk, offset, decoder, false)));
                            }
                            Ok(None) => {}
                            Err(error) => {
                                return Some((
                                    Err(SseError::Body(Box::new(error))),
                                    (source, None, 0, decoder, true),
                                ));
                            }
                        }
                    }
                }
                chunk = match source.next().await {
                    Some(Ok(chunk)) => Some(chunk),
                    Some(Err(error)) => {
                        return Some((
                            Err(SseError::Body(Box::new(error))),
                            (source, None, 0, decoder, true),
                        ));
                    }
                    // An unterminated event must never become a fabricated reply.
                    None => return None,
                };
                offset = 0;
            }
        },
    )
    .boxed()
}

#[cfg(test)]
#[path = "http_sse_tests.rs"]
mod tests;
