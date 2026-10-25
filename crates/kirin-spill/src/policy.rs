use crate::{
    MAX_SPILL_BYTES, SpillRef, SpillRequest, SpillStore, TokenTextRetention, estimate_text_tokens,
};
use async_trait::async_trait;
use futures::FutureExt;
use kirin_core::{Error, Result, Scope, ToolCall, ToolResult};
use kirin_runtime::{ToolPostDecision, ToolPostNext, ToolPostPolicy};
use serde_json::json;
use std::panic::AssertUnwindSafe;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio_util::sync::CancellationToken;

/// Opt-in post-policy for text-only results. Register before other post policies
/// on a session-owned scope: it awaits their decisions before bounding content.
/// Byte budgets or fixed-density token estimates include the notice. These are
/// not exact model token counts. Images and other blocks pass through. Read tools bypass
/// this policy to avoid an endless spill/read loop. Host finalizers may further
/// replace presentation after post policies have settled.
pub struct SpillPolicy {
    owner: Scope,
    store: Arc<dyn SpillStore>,
    budget: Budget,
    failures: AtomicU64,
}
#[derive(Clone, Copy)]
pub(crate) enum Budget {
    Bytes(usize),
    Tokens(u64),
}
impl SpillPolicy {
    pub fn try_new(
        owner: Scope,
        store: Arc<dyn SpillStore>,
        max_inline_bytes: usize,
    ) -> Result<Self> {
        check_budget(max_inline_bytes)?;
        Ok(Self {
            owner,
            store,
            budget: Budget::Bytes(max_inline_bytes),
            failures: AtomicU64::new(0),
        })
    }
    pub fn try_new_tokens(
        owner: Scope,
        store: Arc<dyn SpillStore>,
        max_inline_tokens: u64,
    ) -> Result<Self> {
        crate::tokens::check_tokens(max_inline_tokens)?;
        Ok(Self {
            owner,
            store,
            budget: Budget::Tokens(max_inline_tokens),
            failures: AtomicU64::new(0),
        })
    }
    /// Recoverable backend/reference/notice failures, without payload details.
    pub fn failure_count(&self) -> u64 {
        self.failures.load(Ordering::Relaxed)
    }
    pub(crate) async fn preview(
        &self,
        call: &ToolCall,
        content: &[serde_json::Value],
    ) -> Option<String> {
        match AssertUnwindSafe(self.bound(call, content))
            .catch_unwind()
            .await
        {
            Ok(Ok(text)) => text,
            Ok(Err(_)) | Err(_) => {
                self.failures.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }
    async fn bound(
        &self,
        call: &ToolCall,
        content: &[serde_json::Value],
    ) -> Result<Option<String>> {
        let mut length = 0usize;
        for block in content {
            if block.get("type").and_then(|v| v.as_str()) != Some("text") {
                return Ok(None);
            }
            let Some(text) = block.get("text").and_then(|v| v.as_str()) else {
                return Ok(None);
            };
            length = length.saturating_add(text.len());
            if length > MAX_SPILL_BYTES {
                return Ok(None);
            }
        }
        let max_inline_bytes = match self.budget {
            Budget::Bytes(cap) if length <= cap || cap < 64 => return Ok(None),
            Budget::Bytes(cap) => Some(cap),
            Budget::Tokens(cap) => {
                let price: u64 = content
                    .iter()
                    .map(|b| estimate_text_tokens(b["text"].as_str().expect("checked text")))
                    .sum();
                if price <= cap {
                    return Ok(None);
                }
                None
            }
        };
        if content.is_empty() {
            return Ok(None);
        }
        let text: String = content
            .iter()
            .map(|b| b["text"].as_str().expect("checked text"))
            .collect();
        let request = SpillRequest::try_new(self.owner.clone(), call.clone(), text)?;
        let saved = self.store.save_text(&request).await?;
        if saved.bytes() != length {
            return Err(Error::Integrity);
        }
        let Some(max_inline_bytes) = max_inline_bytes else {
            let Budget::Tokens(cap) = self.budget else {
                unreachable!("checked budget")
            };
            let blocks: Vec<String> = content
                .iter()
                .map(|b| b["text"].as_str().expect("checked text").into())
                .collect();
            return token_preview(&blocks, length, &saved, cap).map(Some);
        };
        let worst = notice(length, &saved);
        if worst.len() > max_inline_bytes {
            return Err(Error::Invalid("spill notice exceeds budget".into()));
        }
        let preview = TextRetention::try_new(
            request.content(),
            max_inline_bytes.saturating_sub(worst.len() + GAP.len() + 2),
        )?;
        let footer = notice(preview.omitted_bytes(), &saved);
        if preview.head().is_empty() && preview.tail().is_empty() {
            return Ok(Some(footer));
        }
        Ok(Some(format!(
            "{}{GAP}{}\n\n{footer}",
            preview.head(),
            preview.tail()
        )))
    }
}
fn token_preview(blocks: &[String], length: usize, saved: &SpillRef, cap: u64) -> Result<String> {
    let worst = notice(length, saved);
    if estimate_text_tokens(&worst) > cap {
        return Err(Error::Invalid("spill notice exceeds token budget".into()));
    }
    let reserved = estimate_text_tokens(GAP) + estimate_text_tokens(&format!("\n\n{worst}"));
    let preview = TokenTextRetention::try_new(blocks, cap.saturating_sub(reserved))?;
    let footer = notice(preview.omitted_bytes(), saved);
    let text = if preview.head().is_empty() && preview.tail().is_empty() {
        footer
    } else {
        format!(
            "{}{GAP}{}\n\n{footer}",
            preview.head().concat(),
            preview.tail().concat()
        )
    };
    if estimate_text_tokens(&text) > cap {
        return Err(Error::Integrity);
    }
    Ok(text)
}
const GAP: &str = "\n\n[...]\n\n";
fn notice(bytes: usize, saved: &SpillRef) -> String {
    format!(
        "(Omitted {bytes} bytes. Full formatted result stored at: {}. {})",
        saved.locator(),
        saved.retrieval_hint()
    )
}

/// Ordered UTF-8 byte retention with contiguous head and tail, no split scalar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRetention {
    head: String,
    tail: String,
    omitted_bytes: usize,
}
impl TextRetention {
    pub fn try_new(text: &str, budget: usize) -> Result<Self> {
        if text.len() > MAX_SPILL_BYTES || budget > MAX_SPILL_BYTES {
            return Err(Error::Invalid("spill retention size".into()));
        }
        if text.len() <= budget {
            return Ok(Self {
                head: text.into(),
                tail: String::new(),
                omitted_bytes: 0,
            });
        }
        let mut head = budget.div_ceil(2).min(text.len());
        while !text.is_char_boundary(head) {
            head -= 1;
        }
        let mut tail = text.len().saturating_sub(budget / 2).max(head);
        while !text.is_char_boundary(tail) {
            tail += 1;
        }
        Ok(Self {
            head: text[..head].into(),
            tail: text[tail..].into(),
            omitted_bytes: tail - head,
        })
    }
    pub fn head(&self) -> &str {
        &self.head
    }
    pub fn tail(&self) -> &str {
        &self.tail
    }
    pub fn omitted_bytes(&self) -> usize {
        self.omitted_bytes
    }
}
#[async_trait]
impl ToolPostPolicy for SpillPolicy {
    async fn decide(
        &self,
        call: &ToolCall,
        result: &ToolResult,
        cancel: CancellationToken,
        next: ToolPostNext<'_>,
    ) -> Result<ToolPostDecision> {
        let decision = next.run().await?;
        if decision.is_blocked()
            || decision.replacement_value().is_some()
            || matches!(call.name.as_str(), "read" | "spill_read" | "spill_search")
            || cancel.is_cancelled()
        {
            return Ok(decision);
        }
        match self
            .preview(
                call,
                decision.replacement_content().unwrap_or(&result.content),
            )
            .await
        {
            Some(text) => {
                ToolPostDecision::try_accept(Some(vec![json!({"type":"text","text":text})]), None)?
                    .try_with_contexts(decision.additional_contexts().to_vec())
            }
            None => Ok(decision),
        }
    }
}

pub(crate) fn check_budget(bytes: usize) -> Result<()> {
    if !(1..=1_048_576).contains(&bytes) {
        return Err(Error::Invalid("spill inline byte budget".into()));
    }
    Ok(())
}
