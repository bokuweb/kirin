//! Adapt HTTP/JSON semantics while sharing the bounded SSE decoder.
use super::{HttpResult, get, response::Request, sse};
use reqwest::{
    StatusCode,
    header::{ACCEPT, CONTENT_TYPE, WWW_AUTHENTICATE},
};
use rmcp::{
    model::{ClientJsonRpcMessage, ClientRequest, ErrorData, ServerJsonRpcMessage},
    transport::streamable_http_client::{
        AuthRequiredError, InsufficientScopeError, StreamableHttpError,
        StreamableHttpPostResponse as Reply,
    },
};

pub(super) async fn send(
    client: &reqwest::Client,
    request: &Request,
    message: ClientJsonRpcMessage,
) -> HttpResult<Reply> {
    let mut builder = client
        .post(request.uri.as_ref())
        .header(ACCEPT, "text/event-stream, application/json");
    if let Some(token) = &request.auth_header {
        builder = builder.bearer_auth(token);
    }
    for (name, value) in &request.custom_headers {
        if matches!(name.as_str(), "accept" | "mcp-session-id" | "last-event-id") {
            return Err(StreamableHttpError::ReservedHeaderConflict(
                name.to_string(),
            ));
        }
        builder = builder.header(name, value);
    }
    if let Some(session) = &request.session_id {
        builder = builder.header("mcp-session-id", session.as_ref());
    }
    // This is the only POST. Parsing/reconnection must never resend a mutation.
    let response = builder.json(&message).send().await?;
    let status = response.status();
    if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        && let Some(header) = response.headers().get(WWW_AUTHENTICATE)
    {
        let header = header.to_str().map_err(|_| {
            StreamableHttpError::UnexpectedServerResponse(
                "invalid www-authenticate header value".into(),
            )
        })?;
        return Err(if status == StatusCode::UNAUTHORIZED {
            StreamableHttpError::AuthRequired(AuthRequiredError::new(header.into()))
        } else {
            StreamableHttpError::InsufficientScope(InsufficientScopeError::new(
                header.into(),
                get::scope(header),
            ))
        });
    }
    if matches!(status, StatusCode::ACCEPTED | StatusCode::NO_CONTENT) {
        return Ok(Reply::Accepted);
    }
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .map(|ct| String::from_utf8_lossy(ct.as_bytes()).into_owned());
    let session = response
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let needs_reply = matches!(message, ClientJsonRpcMessage::Request(_));
    if status.is_success() && response.content_length() == Some(0) && !needs_reply {
        return Ok(Reply::Accepted);
    }
    if !status.is_success() {
        let body = match read_body(response).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(StreamableHttpError::Client(_)) => "<failed to read response body>".into(),
            Err(error) => return Err(error),
        };
        if let Some(reply) =
            discover_rejection(&message, request.session_id.is_some(), status, &body)
        {
            return Ok(reply);
        }
        // The pinned TypeScript client rejects a POST 404 without closing its
        // transport, regardless of the body. Do not report rmcp's SessionExpired:
        // its worker would clear the session and our supervisor would reconnect.
        if status != StatusCode::NOT_FOUND
            && content_type
                .as_deref()
                .is_some_and(|ct| ct.starts_with("application/json"))
            && let Ok(error @ ServerJsonRpcMessage::Error(_)) = serde_json::from_str(&body)
        {
            return Ok(Reply::Json(error, session));
        }
        return Err(StreamableHttpError::UnexpectedServerResponse(
            format!("HTTP {status}: {body}").into(),
        ));
    }
    match content_type.as_deref() {
        Some(ct) if ct.starts_with("text/event-stream") => Ok(Reply::Sse(
            sse::decode(response.bytes_stream(), request.max_sse_event_size),
            session,
        )),
        Some(ct) if ct.starts_with("application/json") => {
            let body = read_body(response).await?;
            match serde_json::from_slice(&body) {
                Ok(message) => Ok(Reply::Json(message, session)),
                Err(_) if !needs_reply => Ok(Reply::Accepted),
                Err(error) => Err(StreamableHttpError::UnexpectedServerResponse(
                    parse_error(&error, &body).into(),
                )),
            }
        }
        _ => Err(StreamableHttpError::UnexpectedContentType(content_type)),
    }
}

// Match the admitted MCP result/SSE budget before buffering or parsing a whole
// HTTP body. Unknown lengths and misleading Content-Length cannot bypass it.
async fn read_body(mut response: reqwest::Response) -> HttpResult<Vec<u8>> {
    const LIMIT: usize = 2_000_000;
    let too_large = || {
        StreamableHttpError::UnexpectedServerResponse(
            "MCP HTTP response body exceeded 2000000 byte limit".into(),
        )
    };
    if response
        .content_length()
        .is_some_and(|size| size > LIMIT as u64)
    {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > LIMIT.saturating_sub(bytes.len()) {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

// rmcp's compatibility helpers are private. Keep these branches covered against
// the actual SDK: legacy discovery must correlate even an uncorrelated rejection.
fn discover_rejection(
    message: &ClientJsonRpcMessage,
    attached: bool,
    status: StatusCode,
    body: &str,
) -> Option<Reply> {
    if attached
        || !status.is_client_error()
        || matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
    {
        return None;
    }
    let ClientJsonRpcMessage::Request(request) = message else {
        return None;
    };
    if !matches!(request.request, ClientRequest::DiscoverRequest(_)) {
        return None;
    }
    let error = match serde_json::from_str::<ServerJsonRpcMessage>(body) {
        Ok(ServerJsonRpcMessage::Error(error)) => error.error,
        _ => ErrorData::invalid_request(
            format!("server/discover rejected with HTTP {status}: {body}"),
            None,
        ),
    };
    Some(Reply::Json(
        ServerJsonRpcMessage::error(error, Some(request.id.clone())),
        None,
    ))
}

fn parse_error(error: &serde_json::Error, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let mut end = text.len().min(256);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let preview = if text.is_empty() {
        "<empty>"
    } else {
        &text[..end]
    };
    format!("could not parse JSON response as ServerJsonRpcMessage: {error}: {preview}")
}
