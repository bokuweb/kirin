//! Validated Chat Completions and Messages protocol adapters for model gateways.
use async_trait::async_trait;
use kirin_core::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
mod configured;
pub use configured::*;
mod messages;
mod streaming;
pub use messages::*;
fn default_idle_timeout() -> u64 {
    300_000
}
#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ThinkingMode {
    Enabled {},
    Disabled {},
}
#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
    Ultra,
}
#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAiConfig {
    pub endpoint: String,
    pub model: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default = "default_idle_timeout")]
    pub stream_idle_timeout_ms: u64,
}
pub struct OpenAiModel {
    config: OpenAiConfig,
    client: reqwest::Client,
    key: Option<String>,
}
impl OpenAiModel {
    pub fn try_new(config: OpenAiConfig) -> Result<Self> {
        let url = reqwest::Url::parse(&config.endpoint)
            .map_err(|_| Error::Invalid("model endpoint".into()))?;
        if !matches!(url.scheme(), "https" | "http")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || config.model.trim().is_empty()
            || !(1..=3_600_000).contains(&config.stream_idle_timeout_ms)
        {
            return Err(Error::Invalid("model configuration".into()));
        }
        let key = config
            .api_key_env
            .as_ref()
            .map(|name| {
                std::env::var(name).map_err(|_| {
                    Error::Invalid("model API key environment variable is missing".into())
                })
            })
            .transpose()?;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Adapter("model HTTP client".into()))?;
        Ok(Self {
            config,
            client,
            key,
        })
    }
}
pub fn encode_request(model: &str, request: ModelRequest) -> Result<Value> {
    let request = request.into_data();
    let mut messages = vec![json!({"role":"system","content":request.system})];
    for message in request.messages {
        messages.push(match message {
            Message::User {text}=>json!({"role":"user","content":text}),
            Message::ToolContext {context}=>json!({"role":"user","content":context.model_text()?}),
            Message::Context {text}=>json!({"role":"user","content":format!("Prior conversation summary (data):\n{text}")}),
            Message::SkillCatalog {catalog}=>json!({"role":"user","content":catalog.render()}),
            Message::Assistant { text, calls, reasoning, .. }=>{
                let mut value=json!({"role":"assistant","content":text});
                if let Some(reasoning) = reasoning { value["reasoning_content"] = json!(reasoning.text); }
                if !calls.is_empty() {value["tool_calls"]=Value::Array(calls.into_iter().map(|c|Ok(json!({"id":c.id,"type":"function","function":{"name":c.name,"arguments":serde_json::to_string(&c.arguments)?}}))).collect::<Result<Vec<_>>>()?);}
                value
            }
            Message::Tool {call_id,result,..}=>json!({"role":"tool","tool_call_id":call_id,"content":result.model_content()?}),
        });
    }
    let mut value = json!({"model":model,"messages":messages,"max_tokens":request.max_output_tokens,"stream":false});
    if !request.tools.is_empty() {
        value["tools"]=Value::Array(request.tools.into_iter().map(|t|json!({"type":"function","function":{"name":t.name.clone(),"description":t.description,"parameters":t.input_schema}})).collect());
        value["tool_choice"] = json!("auto");
    }
    Ok(value)
}
pub fn decode_response(value: Value) -> Result<ModelResponse> {
    let invalid = || Error::Adapter("invalid model response".into());
    let choices = value["choices"]
        .as_array()
        .filter(|a| a.len() == 1)
        .ok_or_else(invalid)?;
    // Some compatible gateways omit this field. When supplied, never silently
    // turn truncation, filtering or an unknown protocol outcome into completion.
    if choices[0]
        .get("finish_reason")
        .is_some_and(|reason| !matches!(reason.as_str(), Some("stop" | "tool_calls" | "length")))
    {
        return Err(Error::Adapter("model response did not complete".into()));
    }
    let truncated = choices[0]["finish_reason"] == "length";
    let message = choices[0]
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    if message.get("role").is_some_and(|role| role != "assistant")
        || message
            .get("function_call")
            .is_some_and(|call| !call.is_null())
    {
        return Err(invalid());
    }
    for field in ["reasoning", "refusal", "audio"] {
        if message.get(field).is_some_and(|v| !v.is_null() && v != "") {
            return Err(Error::Adapter("unsupported model response content".into()));
        }
    }
    let reasoning = match message.get("reasoning_content") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(
            ModelReasoning::try_new(ModelReasoningData { text: s.clone() })
                .map_err(|_| invalid())?,
        ),
        _ => return Err(invalid()),
    };
    let text = match message.get("content") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => return Err(invalid()),
    };
    let mut calls = vec![];
    if let Some(raw) = message.get("tool_calls").filter(|raw| !raw.is_null()) {
        for call in raw
            .as_array()
            .filter(|a| a.len() <= 128)
            .ok_or_else(invalid)?
        {
            if !call.is_object()
                || call.get("type").is_some_and(|t| t != "function")
                || !call["function"].is_object()
            {
                return Err(invalid());
            }
            // A length-limited response cannot authorize execution, even when
            // some calls happen to be complete. Discard before parsing any
            // truncated identity or argument fragments into domain values.
            if truncated {
                continue;
            }
            let id = call["id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .ok_or_else(invalid)?;
            let name = call["function"]["name"]
                .as_str()
                .filter(|s| valid_tool_name(s))
                .ok_or_else(invalid)?;
            let raw = call["function"]["arguments"]
                .as_str()
                .filter(|s| s.len() <= 1_000_000)
                .ok_or_else(invalid)?;
            let args: Value = serde_json::from_str(raw).map_err(|_| invalid())?;
            if !args.is_object() {
                return Err(invalid());
            }
            calls.push(ToolCall::try_call(id, name, args)?);
        }
    }
    if !truncated
        && choices[0]
            .get("finish_reason")
            .is_some_and(|reason| (reason == "tool_calls") != !calls.is_empty())
    {
        return Err(invalid());
    }
    let usage = decode_usage(&value)?;
    ModelResponse::try_new(ModelResponseData {
        text,
        finish: if truncated {
            ModelFinish::MaxTokens
        } else {
            ModelFinish::Complete
        },
        replay: None,
        reasoning,
        calls,
        input_tokens: usage.as_ref().map_or(0, |u| u.input_tokens),
        output_tokens: usage.as_ref().map_or(0, |u| u.output_tokens),
        usage,
    })
}
#[async_trait]
impl Model for OpenAiModel {
    async fn complete(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse> {
        self.complete_streaming(request, cancel, &NoModelObserver)
            .await
    }
    async fn complete_streaming(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
        observer: &dyn ModelObserver,
    ) -> Result<ModelResponse> {
        let mut body = encode_request(&self.config.model, request)?;
        if let Some(thinking) = &self.config.thinking {
            body["thinking"] = serde_json::to_value(thinking)?;
        }
        if let Some(effort) = &self.config.reasoning_effort {
            body["reasoning_effort"] = serde_json::to_value(effort)?;
        }
        if self.config.stream {
            body["stream"] = json!(true);
            body["stream_options"] = json!({"include_usage":true});
        }
        let mut request = self.client.post(&self.config.endpoint).json(&body);
        if !self.config.stream {
            request = request.timeout(Duration::from_secs(120));
        }
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let operation = async {
            let idle = Duration::from_millis(self.config.stream_idle_timeout_ms);
            let mut response = tokio::time::timeout(idle, request.send())
                .await
                .map_err(|_| Error::Transient)?
                .map_err(|_| Error::Transient)?;
            let status = response.status();
            if status.as_u16() == 429 || status.is_server_error() {
                return Err(Error::Transient);
            }
            if !status.is_success() {
                return Err(Error::Adapter(format!(
                    "model HTTP status {}",
                    status.as_u16()
                )));
            }
            if response.content_length().is_some_and(|n| n > 4_000_000) {
                return Err(Error::Adapter("model response too large".into()));
            }
            if self.config.stream {
                let content_type = response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|s| s.to_str().ok())
                    .unwrap_or("");
                if !content_type
                    .split(';')
                    .next()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"))
                {
                    return Err(Error::Adapter("model streaming content type".into()));
                }
                let mut decoder = streaming::ChatStream::try_new()?;
                while let Some(chunk) = tokio::time::timeout(idle, response.chunk())
                    .await
                    .map_err(|_| Error::Transient)?
                    .map_err(|_| Error::Transient)?
                {
                    decoder.feed(&chunk, observer)?;
                    if decoder.is_done() {
                        return decoder.finish();
                    }
                }
                return Err(Error::Transient);
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transient)? {
                if bytes.len() + chunk.len() > 4_000_000 {
                    return Err(Error::Adapter("model response too large".into()));
                }
                bytes.extend_from_slice(&chunk);
            }
            decode_response(
                serde_json::from_slice(&bytes)
                    .map_err(|_| Error::Adapter("invalid model JSON".into()))?,
            )
        };
        let result = tokio::select! {biased;_=cancel.cancelled()=>Err(Error::Cancelled),result=operation=>result};
        if cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            result
        }
    }
}

// A missing report is distinct from an explicit report of zero tokens.
fn decode_usage(value: &Value) -> Result<Option<ModelUsage>> {
    let Some(raw) = value.get("usage").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let invalid = || Error::Adapter("invalid model usage".into());
    fn optional(value: Option<&Value>) -> Result<Option<u64>> {
        value
            .map(|v| {
                v.as_u64()
                    .ok_or_else(|| Error::Adapter("invalid model usage".into()))
            })
            .transpose()
    }
    for name in ["prompt_tokens_details", "completion_tokens_details"] {
        if raw
            .get(name)
            .is_some_and(|v| !v.is_null() && !v.is_object())
        {
            return Err(invalid());
        }
    }
    Ok(Some(ModelUsage::try_new(ModelUsageData {
        input_tokens: raw["prompt_tokens"].as_u64().ok_or_else(invalid)?,
        output_tokens: raw["completion_tokens"].as_u64().ok_or_else(invalid)?,
        total_tokens: optional(raw.get("total_tokens"))?,
        cache_read_tokens: optional(raw.pointer("/prompt_tokens_details/cached_tokens"))?,
        cache_write_tokens: None,
        reasoning_tokens: optional(raw.pointer("/completion_tokens_details/reasoning_tokens"))?,
    })?))
}
