use crate::MAX_SPILL_BYTES;
use kirin_core::{Error, Result};

/// Fixed-density estimate matching the pinned meter: UTF-16 units / 4,
/// rounded up, plus four tokens for each text block. Not exact tokenization.
pub fn estimate_text_tokens(text: &str) -> u64 {
    (text.encode_utf16().count() as u64).div_ceil(4) + 4
}

pub(crate) fn check_tokens(tokens: u64) -> Result<()> {
    if tokens > 9_007_199_254_740_991 {
        return Err(Error::Invalid("spill inline token budget".into()));
    }
    Ok(())
}

/// Ordered text blocks retained under the fixed-density estimate. Each end
/// receives half the budget; unused framing space stays unused. Scalars remain
/// whole, and each retained block pays its own framing cost before later merging.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenTextRetention {
    head: Vec<String>,
    tail: Vec<String>,
    omitted_bytes: usize,
}
impl TokenTextRetention {
    pub fn try_new(blocks: &[String], budget: u64) -> Result<Self> {
        check_tokens(budget)?;
        let bytes = blocks
            .iter()
            .try_fold(0usize, |total, text| {
                total
                    .checked_add(text.len())
                    .filter(|n| *n <= MAX_SPILL_BYTES)
            })
            .ok_or_else(|| Error::Invalid("spill retention size".into()))?;
        let mut head = vec![];
        let mut tail = vec![];
        let mut first = 0;
        let mut last = blocks.len();
        let mut head_bytes = 0;
        let mut remaining = budget.div_ceil(2);
        while first < last {
            let block = &blocks[first];
            let price = estimate_text_tokens(block);
            if price <= remaining {
                head.push(block.clone());
                remaining -= price;
                first += 1;
            } else {
                let text = fit(block, remaining, false);
                head_bytes = text.len();
                if !text.is_empty() {
                    head.push(text.into());
                }
                break;
            }
        }
        remaining = budget / 2;
        while first < last {
            let original = &blocks[last - 1];
            let block = if last - 1 == first {
                &original[head_bytes..]
            } else {
                original
            };
            let price = estimate_text_tokens(block);
            if price <= remaining {
                tail.push(block.into());
                remaining -= price;
                last -= 1;
            } else {
                let text = fit(block, remaining, true);
                if !text.is_empty() {
                    tail.push(text.into());
                }
                break;
            }
        }
        tail.reverse();
        let kept: usize = head.iter().chain(&tail).map(String::len).sum();
        Ok(Self {
            head,
            tail,
            omitted_bytes: bytes - kept,
        })
    }
    pub fn head(&self) -> &[String] {
        &self.head
    }
    pub fn tail(&self) -> &[String] {
        &self.tail
    }
    pub fn omitted_bytes(&self) -> usize {
        self.omitted_bytes
    }
}

fn fit(text: &str, budget: u64, tail: bool) -> &str {
    // Invert the fixed density instead of repeatedly tokenizing candidate ends.
    let limit = budget.saturating_sub(4).saturating_mul(4);
    let mut units = 0;
    let mut bytes = 0;
    let mut consume = |ch: char| {
        let next = units + ch.len_utf16() as u64;
        if next > limit {
            return false;
        }
        units = next;
        bytes += ch.len_utf8();
        true
    };
    if tail {
        for ch in text.chars().rev() {
            if !consume(ch) {
                break;
            }
        }
        &text[text.len() - bytes..]
    } else {
        for ch in text.chars() {
            if !consume(ch) {
                break;
            }
        }
        &text[..bytes]
    }
}
