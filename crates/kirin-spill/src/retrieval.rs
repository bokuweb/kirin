use crate::MAX_SPILL_BYTES;
use async_trait::async_trait;
use kirin_core::{Error, Result, Scope};
use serde::Serialize;

/// A host-bound, bounded byte window. Only the host supplies the checked owner.
#[derive(Clone, Debug)]
pub struct SpillRead {
    owner: Scope,
    locator: String,
    offset: usize,
    limit: usize,
}
impl SpillRead {
    pub fn try_new(owner: Scope, locator: String, offset: usize, limit: usize) -> Result<Self> {
        if locator.trim().is_empty()
            || locator.len() > 8192
            || locator.chars().any(char::is_control)
            || offset > MAX_SPILL_BYTES
            || !(4..=65536).contains(&limit)
        {
            return Err(Error::Invalid("spill read window".into()));
        }
        Ok(Self {
            owner,
            locator,
            offset,
            limit,
        })
    }
    pub fn owner(&self) -> &Scope {
        &self.owner
    }
    pub fn locator(&self) -> &str {
        &self.locator
    }
    pub fn offset(&self) -> usize {
        self.offset
    }
    pub fn limit(&self) -> usize {
        self.limit
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct SpillPage {
    text: String,
    offset: usize,
    next_offset: usize,
    total_bytes: usize,
}
impl SpillPage {
    pub fn try_new(text: String, offset: usize, total_bytes: usize) -> Result<Self> {
        let next_offset = offset
            .checked_add(text.len())
            .ok_or_else(|| Error::Invalid("spill page".into()))?;
        if total_bytes > MAX_SPILL_BYTES
            || next_offset > total_bytes
            || text.len() > 65536
            || (text.is_empty() && offset < total_bytes)
        {
            return Err(Error::Invalid("spill page".into()));
        }
        Ok(Self {
            text,
            offset,
            next_offset,
            total_bytes,
        })
    }
    pub fn text(&self) -> &str {
        &self.text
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
#[async_trait]
pub trait SpillReader: Send + Sync {
    /// Authorize the complete owner before reading; never trust a locator alone.
    /// Offsets are UTF-8 byte positions; reject positions inside a scalar. Return
    /// up to limit bytes without splitting a scalar; next_offset permits paging.
    async fn read_text(&self, request: &SpillRead) -> Result<SpillPage>;
}
