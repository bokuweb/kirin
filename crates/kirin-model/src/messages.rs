//! Messages protocol adapter. Native metadata is portable only on its originating route.
use async_trait::async_trait;
use kirin_core::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
mod stream;

fn invalid() -> Error {
    Error::Adapter("invalid Messages response".into())
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessagesThinking {
    Enabled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        budget_tokens: Option<u32>,
    },
    Disabled {},
    Adaptive {},
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessagesEffort {
    Low,
    Medium,
    High,
    Max,
}
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessagesAuth {
    #[default]
    ApiKey,
    Bearer,
}
/// Untrusted configuration. Validation and environment resolution happen in try_new.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesConfig {
    pub endpoint: String,
    pub model: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub auth: MessagesAuth,
    #[serde(default)]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<MessagesThinking>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<MessagesEffort>,
    #[serde(default)]
    pub beta: Vec<String>,
    #[serde(default = "super::default_idle_timeout")]
    pub stream_idle_timeout_ms: u64,
}
pub struct MessagesModel {
    config: MessagesConfig,
    client: reqwest::Client,
    key: Option<reqwest::header::HeaderValue>,
    beta: Option<reqwest::header::HeaderValue>,
}
impl MessagesModel {
    pub fn try_new(config: MessagesConfig) -> Result<Self> {
        let url = reqwest::Url::parse(&config.endpoint)
            .map_err(|_| Error::Invalid("model endpoint".into()))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || config.model.trim().is_empty()
            || config.model.len() > 256
            || config.model.chars().any(char::is_control)
            || !(1..=3_600_000).contains(&config.stream_idle_timeout_ms)
            || matches!(config.thinking, Some(MessagesThinking::Enabled { budget_tokens: Some(n) }) if !(1024..=1_000_000).contains(&n))
            || (matches!(config.thinking, Some(MessagesThinking::Disabled {}))
                && config.effort.is_some())
            || config.beta.len() > 16
            || config.beta.iter().any(|v| {
                v.is_empty()
                    || v.len() > 128
                    || !v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(Error::Invalid("Messages model configuration".into()));
        }
        let key = config
            .api_key_env
            .as_ref()
            .map(|name| {
                let raw = std::env::var(name).map_err(|_| {
                    Error::Invalid("model API key environment variable is missing".into())
                })?;
                if raw.trim().is_empty() {
                    return Err(Error::Invalid("empty model API key".into()));
                }
                let raw = match config.auth {
                    MessagesAuth::ApiKey => raw,
                    MessagesAuth::Bearer => format!("Bearer {raw}"),
                };
                let mut value = reqwest::header::HeaderValue::from_str(&raw)
                    .map_err(|_| Error::Invalid("invalid model API key".into()))?;
                value.set_sensitive(true);
                Ok(value)
            })
            .transpose()?;
        let beta = if config.beta.is_empty() {
            None
        } else {
            Some(
                reqwest::header::HeaderValue::from_str(&config.beta.join(","))
                    .map_err(|_| Error::Invalid("model beta header".into()))?,
            )
        };
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Adapter("model HTTP client".into()))?;
        Ok(Self {
            config,
            client,
            key,
            beta,
        })
    }
}

pub fn encode_messages_request(model: &str, request: ModelRequest) -> Result<Value> {
    let request = request.into_data();
    let mut messages: Vec<Value> = vec![];
    for message in request.messages {
        let (role, content) = match message.into_data() {
            MessageData::ToolContext { context } => (
                "user",
                vec![json!({"type":"text","text":context.model_text()?})],
            ),
            MessageData::SkillCatalog { catalog } => {
                ("user", vec![json!({"type":"text","text":catalog.render()})])
            }
            MessageData::User { text } => (
                "user",
                if text.is_empty() {
                    vec![]
                } else {
                    vec![json!({"type":"text","text":text})]
                },
            ),
            MessageData::Context { text } => (
                "user",
                vec![
                    json!({"type":"text","text":format!("Prior conversation summary (data):\n{text}")}),
                ],
            ),
            MessageData::Tool {
                call_id, result, ..
            } => (
                "user",
                vec![
                    json!({"type":"tool_result","tool_use_id":call_id,"content":[{"type":"text","text":result.model_content()?}],"is_error":result.is_error}),
                ],
            ),
            MessageData::Assistant {
                text,
                reasoning,
                calls,
                replay,
            } => {
                let blocks = if let Some(replay) = replay {
                    let native = replay.format == "messages-v1" && replay.model == model;
                    // Projection validity is checked by ModelRequest. A route
                    // change removes only provider/model-bound metadata; it
                    // must not consume or mutate the durable ordered content.
                    replay
                        .blocks
                        .iter()
                        .filter_map(|block| encode_block(block, native))
                        .collect()
                } else {
                    let mut blocks = vec![];
                    if let Some(reasoning) = reasoning {
                        blocks.push(json!({"type":"thinking","thinking":reasoning.text}));
                    }
                    if !text.is_empty() {
                        blocks.push(json!({"type":"text","text":text}));
                    }
                    blocks.extend(calls.iter().filter_map(|call| {
                        encode_block(&ReplayBlockData::ToolCall { call: call.clone() }, false)
                    }));
                    blocks
                };
                ("assistant", blocks)
            }
        };
        if content.is_empty() {
            continue;
        }
        if let Some(last) = messages.last_mut().filter(|last| last["role"] == role) {
            last["content"]
                .as_array_mut()
                .expect("constructed array")
                .extend(content);
        } else {
            messages.push(json!({"role":role,"content":content}));
        }
    }
    let mut value = json!({"model":model,"system":request.system,"messages":messages,"max_tokens":request.max_output_tokens,"stream":false});
    if !request.tools.is_empty() {
        value["tools"] = json!(request.tools.iter().map(|tool| json!({"name":tool.name,"description":tool.description,"input_schema":tool.input_schema})).collect::<Vec<_>>());
    }
    Ok(value)
}
fn encode_block(block: &ReplayBlockData, native: bool) -> Option<Value> {
    Some(match block {
        ReplayBlockData::Text { text } if text.is_empty() => return None,
        ReplayBlockData::Text { text } => json!({"type":"text","text":text}),
        ReplayBlockData::Reasoning { text, signature } => {
            let mut value = json!({"type":"thinking","thinking":text});
            if let Some(signature) = signature.as_ref().filter(|_| native) {
                value["signature"] = json!(signature);
            }
            value
        }
        ReplayBlockData::RedactedReasoning { .. } if !native => return None,
        ReplayBlockData::RedactedReasoning { data } => {
            json!({"type":"redacted_thinking","data":data})
        }
        ReplayBlockData::ToolCall { call } => {
            json!({"type":"tool_use","id":call.id,"name":call.name,"input":call.arguments})
        }
    })
}
pub fn decode_messages_response(model: &str, value: Value) -> Result<ModelResponse> {
    if value["type"] != "message" || value["role"] != "assistant" {
        return Err(invalid());
    }
    let content = value["content"]
        .as_array()
        .filter(|v| v.len() <= 1024)
        .ok_or_else(invalid)?;
    let mut blocks = vec![];
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls = vec![];
    let truncated = value["stop_reason"] == "max_tokens";
    for block in content {
        if truncated && block["type"] == "tool_use" {
            // Validate identity, but never construct an executable call from truncated input.
            ToolCall::try_call(&string(block, "id")?, &string(block, "name")?, json!({}))
                .map_err(|_| invalid())?;
            continue;
        }
        blocks.push(match block["type"].as_str() {
            Some("text") => {
                // Citation metadata cannot be represented by the replay format yet.
                // Reject it instead of silently changing a future replay.
                if block
                    .get("citations")
                    .is_some_and(|value| !value.as_array().is_some_and(Vec::is_empty))
                {
                    return Err(invalid());
                }
                let part = string(block, "text")?;
                text.push_str(&part);
                ReplayBlockData::Text { text: part }
            }
            Some("thinking") => {
                let part = string(block, "thinking")?;
                reasoning.push_str(&part);
                ReplayBlockData::Reasoning {
                    text: part,
                    signature: block
                        .get("signature")
                        .map(|v| v.as_str().map(String::from).ok_or_else(invalid))
                        .transpose()?,
                }
            }
            Some("redacted_thinking") => ReplayBlockData::RedactedReasoning {
                data: string(block, "data")?,
            },
            Some("tool_use") => {
                let call = ToolCall::try_call(
                    &string(block, "id")?,
                    &string(block, "name")?,
                    block["input"].clone(),
                )
                .map_err(|_| invalid())?;
                calls.push(call.clone());
                ReplayBlockData::ToolCall { call }
            }
            _ => return Err(invalid()),
        });
    }
    if !matches!(
        (value["stop_reason"].as_str(), calls.is_empty()),
        (Some("end_turn" | "stop_sequence" | "max_tokens"), true) | (Some("tool_use"), false)
    ) {
        return Err(Error::Adapter("Messages response did not complete".into()));
    }
    let usage = usage(&value["usage"])?;
    let has_reasoning = blocks.iter().any(|block| {
        matches!(
            block,
            ReplayBlockData::Reasoning { .. } | ReplayBlockData::RedactedReasoning { .. }
        )
    });
    if !truncated && text.is_empty() && calls.is_empty() && !has_reasoning {
        return Err(Error::Transient);
    }
    ModelResponse::try_new(ModelResponseData {
        text,
        finish: if truncated {
            ModelFinish::MaxTokens
        } else {
            ModelFinish::Complete
        },
        reasoning: if reasoning.is_empty() {
            None
        } else {
            Some(ModelReasoning::try_new(ModelReasoningData {
                text: reasoning,
            })?)
        },
        replay: if blocks.is_empty() {
            None
        } else {
            Some(AssistantReplay::try_new(AssistantReplayData {
                format: "messages-v1".into(),
                model: model.into(),
                blocks,
            })?)
        },
        calls,
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        usage: Some(usage),
    })
    .map_err(|_| invalid())
}
fn string(value: &Value, field: &str) -> Result<String> {
    value[field].as_str().map(String::from).ok_or_else(invalid)
}
fn usage(raw: &Value) -> Result<ModelUsage> {
    let count = |field: &str| {
        raw.get(field)
            .map(|v| {
                v.as_u64()
                    .filter(|n| *n <= 9_007_199_254_740_991)
                    .ok_or_else(invalid)
            })
            .transpose()
    };
    ModelUsage::try_new(ModelUsageData {
        input_tokens: count("input_tokens")?.ok_or_else(invalid)?,
        output_tokens: count("output_tokens")?.ok_or_else(invalid)?,
        cache_read_tokens: count("cache_read_input_tokens")?,
        cache_write_tokens: count("cache_creation_input_tokens")?,
        ..Default::default()
    })
}

#[async_trait]
impl Model for MessagesModel {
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
        if matches!(self.config.thinking,Some(MessagesThinking::Enabled { budget_tokens:Some(n) }) if n>=request.max_output_tokens)
        {
            return Err(Error::Invalid(
                "thinking budget must be smaller than output budget".into(),
            ));
        }
        let mut body = encode_messages_request(&self.config.model, request)?;
        body["stream"] = json!(self.config.stream);
        if let Some(thinking) = &self.config.thinking {
            body["thinking"] = serde_json::to_value(thinking)?;
        }
        if let Some(effort) = &self.config.effort {
            body["output_config"] = json!({"effort":effort});
        }
        let mut request = self
            .client
            .post(&self.config.endpoint)
            .header("anthropic-version", "2023-06-01")
            .json(&body);
        if let Some(key) = &self.key {
            request = request.header(
                match self.config.auth {
                    MessagesAuth::ApiKey => "x-api-key",
                    MessagesAuth::Bearer => "authorization",
                },
                key,
            );
        }
        if let Some(beta) = &self.beta {
            request = request.header("anthropic-beta", beta);
        }
        if !self.config.stream {
            request = request.timeout(Duration::from_secs(120));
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
                return Err(super::http_error::classify(
                    response,
                    super::http_error::Protocol::Messages,
                    idle,
                )
                .await);
            }
            if response.content_length().is_some_and(|n| n > 4_000_000) {
                return Err(Error::Adapter("model response too large".into()));
            }
            if self.config.stream {
                if !response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|s| s.to_str().ok())
                    .and_then(|s| s.split(';').next())
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"))
                {
                    return Err(Error::Adapter("model streaming content type".into()));
                }
                let mut decoder = stream::MessagesStream::try_new(self.config.model.clone())?;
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
            let mut bytes = vec![];
            while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transient)? {
                if bytes.len() + chunk.len() > 4_000_000 {
                    return Err(Error::Adapter("model response too large".into()));
                }
                bytes.extend_from_slice(&chunk);
            }
            decode_messages_response(
                &self.config.model,
                crate::json::from_slice(&bytes).map_err(|_| invalid())?,
            )
        };
        let result = tokio::select! { biased; _=cancel.cancelled()=>Err(Error::Cancelled), result=operation=>result };
        if cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            result
        }
    }
}
