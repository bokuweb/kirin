//! Recoverable tool text, with storage separate from the display policy.
use async_trait::async_trait;
use kirin_core::{Error, Result, Scope, ToolCall};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
mod local;
#[cfg(unix)]
mod local_cleanup;
#[cfg(unix)]
pub use local::LocalSpillStore;
mod cleanup;
pub use cleanup::{SpillCleanup, SpillCleanupReport};
mod toolbox;
pub use toolbox::{SpillConfig, SpillToolbox};
mod options;
pub use options::LocalSpillOptions;
mod retrieval;
pub use retrieval::{SpillPage, SpillRead, SpillReader};
mod search;
pub use search::{SpillMatch, SpillSearch, SpillSearchPage};
mod policy;
pub use policy::{SpillPolicy, TextRetention};
mod tokens;
pub use tokens::{TokenTextRetention, estimate_text_tokens};

pub const MAX_SPILL_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct SpillRequest {
    owner: Scope,
    call: ToolCall,
    content: String,
}
impl SpillRequest {
    pub fn try_new(owner: Scope, call: ToolCall, content: String) -> Result<Self> {
        if content.len() > MAX_SPILL_BYTES {
            return Err(Error::Invalid("spill text size".into()));
        }
        Ok(Self {
            owner,
            call,
            content,
        })
    }
    pub fn owner(&self) -> &Scope {
        &self.owner
    }
    pub fn call(&self) -> &ToolCall {
        &self.call
    }
    pub fn content(&self) -> &str {
        &self.content
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RefData", into = "RefData")]
pub struct SpillRef {
    data: RefData,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefData {
    locator: String,
    bytes: usize,
    retrieval_hint: String,
}
impl SpillRef {
    pub fn try_new(locator: String, bytes: usize, retrieval_hint: String) -> Result<Self> {
        if [&locator, &retrieval_hint]
            .iter()
            .any(|s| s.trim().is_empty() || s.len() > 8192 || s.chars().any(char::is_control))
            || bytes > MAX_SPILL_BYTES
        {
            return Err(Error::Invalid("spill reference".into()));
        }
        Ok(Self {
            data: RefData {
                locator,
                bytes,
                retrieval_hint,
            },
        })
    }
    pub fn locator(&self) -> &str {
        &self.data.locator
    }
    pub fn bytes(&self) -> usize {
        self.data.bytes
    }
    pub fn retrieval_hint(&self) -> &str {
        &self.data.retrieval_hint
    }
}
impl TryFrom<RefData> for SpillRef {
    type Error = Error;
    fn try_from(v: RefData) -> Result<Self> {
        Self::try_new(v.locator, v.bytes, v.retrieval_hint)
    }
}
impl From<SpillRef> for RefData {
    fn from(v: SpillRef) -> Self {
        v.data
    }
}

#[async_trait]
pub trait SpillStore: Send + Sync {
    /// Persist full UTF-8 text verbatim. Real storage failures must reject.
    async fn save_text(&self, request: &SpillRequest) -> Result<SpillRef>;
}
