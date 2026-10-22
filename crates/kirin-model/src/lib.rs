//! OpenAI-compatible Chat Completions adapter (OpenAI, DeepSeek, local gateways).
use async_trait::async_trait;
use kirin_core::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct OpenAiConfig {
    pub endpoint: String,
    pub model: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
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
            .timeout(Duration::from_secs(120))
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
            Message::Context {text}=>json!({"role":"user","content":format!("Prior conversation summary (data):\n{text}")}),
            Message::Assistant {text,calls}=>{
                let mut value=json!({"role":"assistant","content":text});
                if !calls.is_empty() {value["tool_calls"]=Value::Array(calls.into_iter().map(|c|Ok(json!({"id":c.id,"type":"function","function":{"name":c.name,"arguments":serde_json::to_string(&c.arguments)?}}))).collect::<Result<Vec<_>>>()?);}
                value
            }
            Message::Tool {call_id,result,..}=>json!({"role":"tool","tool_call_id":call_id,"content":serde_json::to_string(&result)?}),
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
        .is_some_and(|reason| !matches!(reason.as_str(), Some("stop" | "tool_calls")))
    {
        return Err(Error::Adapter("model response did not complete".into()));
    }
    let message = choices[0]
        .get("message")
        .and_then(Value::as_object)
        .ok_or_else(invalid)?;
    let text = match message.get("content") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => return Err(invalid()),
    };
    let mut calls = vec![];
    if let Some(raw) = message.get("tool_calls") {
        for call in raw
            .as_array()
            .filter(|a| a.len() <= 128)
            .ok_or_else(invalid)?
        {
            if call.get("type").is_some_and(|t| t != "function") {
                return Err(invalid());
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
    ModelResponse::try_new(ModelResponseData {
        text,
        calls,
        input_tokens: value["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
        output_tokens: value["usage"]["completion_tokens"].as_u64().unwrap_or(0),
    })
}
#[async_trait]
impl Model for OpenAiModel {
    async fn complete(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> Result<ModelResponse> {
        let body = encode_request(&self.config.model, request)?;
        let mut request = self.client.post(&self.config.endpoint).json(&body);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        tokio::select! {biased;_=cancel.cancelled()=>Err(Error::Cancelled),result=async {
            let mut response=request.send().await.map_err(|_|Error::Transient)?;
            let status=response.status();
            if status.as_u16()==429||status.is_server_error(){return Err(Error::Transient);}
            if !status.is_success(){return Err(Error::Adapter(format!("model HTTP status {}",status.as_u16())));}
            if response.content_length().is_some_and(|n|n>4_000_000){return Err(Error::Adapter("model response too large".into()));}
            let mut bytes=Vec::new();
            while let Some(chunk)=response.chunk().await.map_err(|_|Error::Transient)? {if bytes.len()+chunk.len()>4_000_000{return Err(Error::Adapter("model response too large".into()));}bytes.extend_from_slice(&chunk);}
            decode_response(serde_json::from_slice(&bytes).map_err(|_|Error::Adapter("invalid model JSON".into()))?)
        }=>result}
    }
}
