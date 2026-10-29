//! Recognize explicit context rejection without retaining provider error text.
use kirin_core::Error;
use serde_json::Value;
use std::time::Duration;

pub(crate) enum Protocol {
    Chat,
    Messages,
}

pub(crate) async fn classify(
    mut response: reqwest::Response,
    protocol: Protocol,
    idle: Duration,
) -> Error {
    let status = response.status();
    let fallback = Error::Adapter(format!("model HTTP status {}", status.as_u16()));
    const LIMIT: usize = 65_536;
    if status != reqwest::StatusCode::BAD_REQUEST
        || response.content_length().is_some_and(|n| n > LIMIT as u64)
    {
        return fallback;
    }
    let read = async {
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > LIMIT.saturating_sub(bytes.len()) {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        // Recovery changes durable history. Admit the same unambiguous JSON as
        // successful responses instead of resolving duplicate control fields.
        crate::json::from_slice(&bytes).ok()
    };
    let Ok(Some(body)) = tokio::time::timeout(Duration::from_secs(2).min(idle), read).await else {
        return fallback;
    };
    if is_context_overflow(&body, protocol) {
        Error::ContextLengthExceeded
    } else {
        fallback
    }
}

pub(crate) fn is_context_overflow(body: &Value, protocol: Protocol) -> bool {
    match protocol {
        Protocol::Chat => body["error"]["code"] == "context_length_exceeded",
        Protocol::Messages => {
            body["type"] == "error"
                && body["error"]["type"] == "invalid_request_error"
                && body["error"]["message"].as_str().is_some_and(|message| {
                    message == "prompt is too long" || message.starts_with("prompt is too long:")
                })
        }
    }
}
