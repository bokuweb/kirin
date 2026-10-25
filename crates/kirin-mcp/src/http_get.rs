//! Keep HTTP status/header handling separate from the incremental SSE decoder.
use super::{Events, HttpResult, response::Request, sse};
use reqwest::{
    StatusCode,
    header::{ACCEPT, CONTENT_TYPE, WWW_AUTHENTICATE},
};
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, InsufficientScopeError, StreamableHttpError,
};

pub(super) async fn open(
    client: &reqwest::Client,
    request: &Request,
    last_event_id: Option<String>,
) -> HttpResult<Events> {
    let mut builder = client
        .get(request.uri.as_ref())
        .header(ACCEPT, "text/event-stream, application/json");
    if let Some(session) = &request.session_id {
        builder = builder.header("mcp-session-id", session.as_ref());
    }
    if let Some(cursor) = last_event_id {
        builder = builder.header("last-event-id", cursor);
    }
    if let Some(token) = &request.auth_header {
        builder = builder.bearer_auth(token);
    }
    // Match the SDK: allow its injected protocol version, but never override
    // transport-owned negotiation/session/cursor headers.
    for (name, value) in &request.custom_headers {
        if matches!(name.as_str(), "accept" | "mcp-session-id" | "last-event-id") {
            return Err(StreamableHttpError::ReservedHeaderConflict(
                name.to_string(),
            ));
        }
        builder = builder.header(name, value);
    }
    let response = builder.send().await?;
    if response.status() == StatusCode::METHOD_NOT_ALLOWED {
        return Err(StreamableHttpError::ServerDoesNotSupportSse);
    }
    if matches!(
        response.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) && let Some(header) = response.headers().get(WWW_AUTHENTICATE)
    {
        let header = header.to_str().map_err(|_| {
            StreamableHttpError::UnexpectedServerResponse(
                "invalid www-authenticate header value".into(),
            )
        })?;
        return Err(if response.status() == StatusCode::UNAUTHORIZED {
            StreamableHttpError::AuthRequired(AuthRequiredError::new(header.into()))
        } else {
            StreamableHttpError::InsufficientScope(InsufficientScopeError::new(
                header.into(),
                scope(header),
            ))
        });
    }
    let response = response.error_for_status()?;
    let content_type = response.headers().get(CONTENT_TYPE);
    if !content_type.is_some_and(|ct| {
        ct.as_bytes().starts_with(b"text/event-stream")
            || ct.as_bytes().starts_with(b"application/json")
    }) {
        return Err(StreamableHttpError::UnexpectedContentType(
            content_type.map(|ct| String::from_utf8_lossy(ct.as_bytes()).into_owned()),
        ));
    }
    Ok(sse::decode(
        response.bytes_stream(),
        request.max_sse_event_size,
    ))
}

pub(super) fn scope(header: &str) -> Option<String> {
    let start = header.to_ascii_lowercase().find("scope=")? + "scope=".len();
    let value = &header[start..];
    if let Some(value) = value.strip_prefix('"') {
        return Some(value[..value.find('"')?].into());
    }
    let end = value
        .find(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .unwrap_or(value.len());
    (end > 0).then(|| value[..end].into())
}

#[cfg(test)]
#[path = "http_get_tests.rs"]
mod tests;
