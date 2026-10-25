use crate::search::validate_page;
use crate::{SpillPolicy, SpillRead, SpillReader, SpillSearch, SpillStore};
use async_trait::async_trait;
use kirin_core::{
    Error, HarnessControl, Result, Scope, ToolCall, ToolPolicy, ToolResult, ToolSpec, ToolSpecData,
    Toolbox,
};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Immutable host configuration; bind a fresh toolbox to each checked session.
#[derive(Clone)]
pub struct SpillConfig {
    store: Arc<dyn SpillStore>,
    reader: Arc<dyn SpillReader>,
    budget: crate::policy::Budget,
}
impl SpillConfig {
    pub fn try_new(
        store: Arc<dyn SpillStore>,
        reader: Arc<dyn SpillReader>,
        max_inline_bytes: usize,
    ) -> Result<Self> {
        crate::policy::check_budget(max_inline_bytes)?;
        Ok(Self {
            store,
            reader,
            budget: crate::policy::Budget::Bytes(max_inline_bytes),
        })
    }
    pub fn try_new_tokens(
        store: Arc<dyn SpillStore>,
        reader: Arc<dyn SpillReader>,
        max_inline_tokens: u64,
    ) -> Result<Self> {
        crate::tokens::check_tokens(max_inline_tokens)?;
        Ok(Self {
            store,
            reader,
            budget: crate::policy::Budget::Tokens(max_inline_tokens),
        })
    }
    pub fn try_toolbox(&self, owner: Scope, inner: Arc<dyn Toolbox>) -> Result<SpillToolbox> {
        Ok(SpillToolbox {
            policy: match self.budget {
                crate::policy::Budget::Bytes(cap) => {
                    SpillPolicy::try_new(owner.clone(), self.store.clone(), cap)?
                }
                crate::policy::Budget::Tokens(cap) => {
                    SpillPolicy::try_new_tokens(owner.clone(), self.store.clone(), cap)?
                }
            },
            owner,
            inner,
            reader: self.reader.clone(),
            read_spec: read_spec()?,
            search_spec: search_spec()?,
        })
    }
}
/// Bounds the final adapter result and supplies scope-authorized read/search tools.
/// Inner checked routing, admission, cache epochs and control visibility survive.
/// This adapter is outside native post policies/finalizers; use SpillPolicy when
/// a host needs spill to participate in that waterfall instead.
pub struct SpillToolbox {
    owner: Scope,
    inner: Arc<dyn Toolbox>,
    policy: SpillPolicy,
    reader: Arc<dyn SpillReader>,
    read_spec: ToolSpec,
    search_spec: ToolSpec,
}
impl SpillToolbox {
    pub fn failure_count(&self) -> u64 {
        self.policy.failure_count()
    }
    async fn finish(
        &self,
        call: &ToolCall,
        result: ToolResult,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        if cancel.is_cancelled()
            || matches!(call.name.as_str(), "read" | "spill_read" | "spill_search")
        {
            return Ok(result);
        }
        let Some(text) = self.policy.preview(call, &result.content).await else {
            return Ok(result);
        };
        ToolResult::try_new(kirin_core::ToolResultData {
            content: vec![json!({"type":"text","text":text})],
            model_text: None,
            ..result.into_data()
        })
    }
    async fn read(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        let args: ReadArgs = serde_json::from_value(call.arguments.clone())?;
        let request =
            SpillRead::try_new(self.owner.clone(), args.locator, args.offset, args.limit)?;
        let page = tokio::select! {
            biased;
            _=cancel.cancelled()=>return Err(Error::Cancelled),
            page=self.reader.read_text(&request)=>page?,
        };
        validate_page(&request, &page)?;
        Ok(ToolResult::text(serde_json::to_string(&page)?))
    }
    async fn search(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        let request = search_request(&self.owner, call)?;
        let page = tokio::select! {
            biased;
            _=cancel.cancelled()=>return Err(Error::Cancelled),
            page=request.search(self.reader.as_ref())=>page?,
        };
        Ok(ToolResult::text(serde_json::to_string(&page)?))
    }
}
fn search_request(owner: &Scope, call: &ToolCall) -> Result<SpillSearch> {
    let args: SearchArgs = serde_json::from_value(call.arguments.clone())?;
    SpillSearch::try_new(
        owner.clone(),
        args.locator,
        args.query,
        args.offset,
        args.limit,
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    locator: String,
    query: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "search_limit")]
    limit: usize,
}
fn search_limit() -> usize {
    65536
}
fn search_spec() -> Result<ToolSpec> {
    ToolSpec::try_new(ToolSpecData {
        name: "spill_search".into(),
        description: "Find the first case-sensitive literal match in one saved-result window belonging to this session. Use the exact locator and a nonempty query of at most 1024 UTF-8 bytes. Limit defaults to 65536 bytes and must be at least query byte length + 3. Continue at next_offset, even after a match, until it equals total_bytes. hit contains absolute UTF-8 start/end byte offsets (end exclusive), or null; use spill_read around a match for text. Overlapping matches are supported.".into(),
        input_schema: json!({"type":"object","additionalProperties":false,"required":["locator","query"],"properties":{
            "locator":{"type":"string","minLength":1,"maxLength":8192},
            "query":{"type":"string","minLength":1,"maxLength":1024},
            "offset":{"type":"integer","minimum":0,"maximum":crate::MAX_SPILL_BYTES},
            "limit":{"type":"integer","minimum":4,"maximum":65536}
        }}),
        output_schema: None, policy: ToolPolicy::ReadOnly{poll:true},local:false,
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    locator: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_limit")]
    limit: usize,
}
fn default_limit() -> usize {
    4096
}
fn read_spec() -> Result<ToolSpec> {
    ToolSpec::try_new(ToolSpecData {
        name:"spill_read".into(),description:"Read a saved tool result belonging to this session. Use the exact locator from its spill notice; offset and limit are UTF-8 bytes. Continue with next_offset until it equals total_bytes.".into(),
        input_schema:json!({"type":"object","additionalProperties":false,"required":["locator"],"properties":{
            "locator":{"type":"string","minLength":1,"maxLength":8192},
            "offset":{"type":"integer","minimum":0,"maximum":crate::MAX_SPILL_BYTES},
            "limit":{"type":"integer","minimum":4,"maximum":65536}
        }}),output_schema:None,policy:ToolPolicy::ReadOnly{poll:true},local:false,
    })
}
#[async_trait]
impl Toolbox for SpillToolbox {
    fn check_call(&self, call: &ToolCall) -> Result<()> {
        if call.name == "spill_search" {
            search_request(&self.owner, call)?;
            Ok(())
        } else if call.name == "spill_read" {
            let args: ReadArgs = serde_json::from_value(call.arguments.clone())?;
            SpillRead::try_new(self.owner.clone(), args.locator, args.offset, args.limit)?;
            Ok(())
        } else {
            self.inner.check_call(call)
        }
    }
    fn control_visible(&self, control: HarnessControl) -> bool {
        self.inner.control_visible(control)
    }
    fn cache_epoch(&self) -> Result<u64> {
        self.inner.cache_epoch()
    }
    fn instructions(&self) -> Result<String> {
        self.inner.instructions()
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        let mut catalog = self.inner.catalog().await?;
        if catalog
            .iter()
            .any(|s| matches!(s.name.as_str(), "spill_read" | "spill_search"))
        {
            return Err(Error::Invalid("spill retrieval tool name collision".into()));
        }
        catalog.push(self.read_spec.clone());
        catalog.push(self.search_spec.clone());
        kirin_core::canonical_catalog(catalog)
    }
    async fn check_definition(&self, expected: &ToolSpec) -> Result<()> {
        if matches!(expected.name.as_str(), "spill_read" | "spill_search") {
            self.catalog().await?;
            let current = if expected.name == "spill_read" {
                &self.read_spec
            } else {
                &self.search_spec
            };
            if expected != current {
                return Err(Error::ToolDefinitionChanged);
            }
            Ok(())
        } else {
            self.inner.check_definition(expected).await
        }
    }
    async fn execute_checked(
        &self,
        expected: &ToolSpec,
        call: &ToolCall,
        cancel: CancellationToken,
    ) -> Result<ToolResult> {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if expected.name != call.name {
            return Err(Error::ToolDefinitionChanged);
        }
        if matches!(call.name.as_str(), "spill_read" | "spill_search") {
            kirin_core::validate_arguments(expected, &call.arguments)?;
            self.check_definition(expected).await?;
            self.check_call(call)?;
            if call.name == "spill_read" {
                self.read(call, cancel).await
            } else {
                self.search(call, cancel).await
            }
        } else {
            let result = self
                .inner
                .execute_checked(expected, call, cancel.clone())
                .await?;
            self.finish(call, result, cancel).await
        }
    }
    async fn execute(&self, call: &ToolCall, cancel: CancellationToken) -> Result<ToolResult> {
        let spec = self
            .catalog()
            .await?
            .into_iter()
            .find(|s| s.name == call.name)
            .ok_or(Error::ToolDefinitionChanged)?;
        self.execute_checked(&spec, call, cancel).await
    }
}
