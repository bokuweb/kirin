//! Literal search in a bounded, scope-authorized UTF-8 byte window.
use crate::{MAX_SPILL_BYTES, SpillPage, SpillRead, SpillReader};
use kirin_core::{Error, Result, Scope};
use serde::Serialize;

/// Validated request; limits include room for a trailing UTF-8 scalar and query overlap.
#[derive(Clone, Debug)]
pub struct SpillSearch {
    read: SpillRead,
    query: String,
}
impl SpillSearch {
    pub fn try_new(
        owner: Scope,
        locator: String,
        query: String,
        offset: usize,
        limit: usize,
    ) -> Result<Self> {
        if query.is_empty() || query.len() > 1024 || limit < query.len() + 3 {
            return Err(Error::Invalid("spill search query/window".into()));
        }
        Ok(Self {
            read: SpillRead::try_new(owner, locator, offset, limit)?,
            query,
        })
    }
    pub fn request(&self) -> &SpillRead {
        &self.read
    }
    pub fn query(&self) -> &str {
        &self.query
    }
    /// Read one window and return its first literal match. Continue with next_offset,
    /// including after a match, to find overlapping matches without duplicates.
    pub async fn search(&self, reader: &dyn SpillReader) -> Result<SpillSearchPage> {
        let page = reader.read_text(&self.read).await?;
        validate_page(&self.read, &page)?;
        let text = page.text();
        let (hit, next) = if let Some(index) = text.find(&self.query) {
            let start = page.offset() + index;
            let next = start + self.query.chars().next().expect("checked query").len_utf8();
            (
                Some(SpillMatch::try_new(start, start + self.query.len())?),
                next,
            )
        } else if page.is_eof() {
            (None, page.next_offset())
        } else {
            // An adapter returning a shorter window cannot establish absence
            // across the boundary. Refuse to advance rather than skip a match.
            if text.len() < self.query.len() {
                return Err(Error::Integrity);
            }
            let mut overlap = text.len() - self.query.len() + 1;
            while !text.is_char_boundary(overlap) {
                overlap += 1;
            }
            (None, page.offset() + overlap)
        };
        SpillSearchPage::try_new(hit, page.offset(), next, page.total_bytes())
    }
}
pub(crate) fn validate_page(request: &SpillRead, page: &SpillPage) -> Result<()> {
    if page.offset() != request.offset() || page.text().len() > request.limit() {
        return Err(Error::Integrity);
    }
    Ok(())
}
/// Absolute UTF-8 byte range of a literal match; end is exclusive.
#[derive(Clone, Debug, Serialize)]
pub struct SpillMatch {
    start: usize,
    end: usize,
}
impl SpillMatch {
    fn try_new(start: usize, end: usize) -> Result<Self> {
        if start >= end || end > MAX_SPILL_BYTES {
            return Err(Error::Integrity);
        }
        Ok(Self { start, end })
    }
    pub fn start(&self) -> usize {
        self.start
    }
    pub fn end(&self) -> usize {
        self.end
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct SpillSearchPage {
    hit: Option<SpillMatch>,
    offset: usize,
    next_offset: usize,
    total_bytes: usize,
}
impl SpillSearchPage {
    fn try_new(
        hit: Option<SpillMatch>,
        offset: usize,
        next_offset: usize,
        total_bytes: usize,
    ) -> Result<Self> {
        if total_bytes > MAX_SPILL_BYTES
            || next_offset > total_bytes
            || next_offset < offset
            || (offset < total_bytes && next_offset == offset)
            || hit.as_ref().is_some_and(|h| {
                h.start < offset
                    || h.end > total_bytes
                    || next_offset <= h.start
                    || next_offset > h.end
            })
        {
            return Err(Error::Integrity);
        }
        Ok(Self {
            hit,
            offset,
            next_offset,
            total_bytes,
        })
    }
    pub fn hit(&self) -> Option<&SpillMatch> {
        self.hit.as_ref()
    }
    pub fn offset(&self) -> usize {
        self.offset
    }
    pub fn next_offset(&self) -> usize {
        self.next_offset
    }
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }
    pub fn is_eof(&self) -> bool {
        self.next_offset == self.total_bytes
    }
}
