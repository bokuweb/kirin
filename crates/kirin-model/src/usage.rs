//! Chat Completions usage normalization. Unknown counters are never inferred.
use kirin_core::*;
use serde_json::Value;

fn invalid() -> Error {
    Error::Adapter("invalid model usage".into())
}

fn optional(value: Option<&Value>) -> Result<Option<u64>> {
    value.map(|v| v.as_u64().ok_or_else(invalid)).transpose()
}

fn bucket(value: Option<&Value>) -> Result<Option<u64>> {
    optional(value.filter(|v| !v.is_null()))
}

// A missing report is distinct from an explicit report of zero tokens.
pub(super) fn decode_usage(value: &Value) -> Result<Option<ModelUsage>> {
    let Some(raw) = value.get("usage").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    for name in ["prompt_tokens_details", "completion_tokens_details"] {
        if raw
            .get(name)
            .is_some_and(|v| !v.is_null() && !v.is_object())
        {
            return Err(invalid());
        }
    }
    let input_tokens = raw["prompt_tokens"].as_u64().ok_or_else(invalid)?;
    let output_tokens = raw["completion_tokens"].as_u64().ok_or_else(invalid)?;
    let total_tokens = optional(raw.get("total_tokens"))?;
    let cache_write_tokens = bucket(raw.pointer("/prompt_tokens_details/cache_write_tokens"))?;
    let reasoning_tokens = bucket(raw.pointer("/completion_tokens_details/reasoning_tokens"))?;
    let cached = bucket(raw.pointer("/prompt_tokens_details/cached_tokens"))?;
    let hit = bucket(raw.get("prompt_cache_hit_tokens"))?;
    let miss = bucket(raw.get("prompt_cache_miss_tokens"))?;
    let cache_read_tokens = hit.or(cached);
    // Chat Completions details are subsets of the corresponding required
    // counts. Check supplied totals without inferring omitted counters. Other
    // protocols may use different bucket semantics, so keep this at the wire.
    if total_tokens.is_some_and(|n| input_tokens.checked_add(output_tokens) != Some(n))
        || cache_read_tokens.is_some_and(|n| n > input_tokens)
        || cache_write_tokens.is_some_and(|n| n > input_tokens)
        || reasoning_tokens.is_some_and(|n| n > output_tokens)
    {
        return Err(invalid());
    }
    // DeepSeek's hit/miss counters partition prompt_tokens; cached_tokens is
    // an alias for hits. Validate supplied aliases instead of choosing one
    // silently. Cache misses do not establish cache writes.
    if cached.zip(hit).is_some_and(|(a, b)| a != b)
        || miss.is_some_and(|n| n > input_tokens)
        || cache_read_tokens
            .zip(miss)
            .is_some_and(|(a, b)| a.checked_add(b) != Some(input_tokens))
    {
        return Err(invalid());
    }
    Ok(Some(ModelUsage::try_new(ModelUsageData {
        input_tokens,
        output_tokens,
        total_tokens,
        cache_read_tokens,
        cache_write_tokens,
        reasoning_tokens,
    })?))
}
