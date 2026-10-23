//! Request-scoped SSE resumption. GET failures never replay the original POST
//! or consume the endpoint supervisor's separate connection recovery budget.
use super::{CancellableClient, Events};
use futures::{StreamExt, stream};
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::{model::ServerJsonRpcMessage, transport::streamable_http_client::StreamableHttpClient};
use std::{collections::HashMap, sync::Arc, time::Duration};

pub(super) struct Request {
    pub(super) uri: Arc<str>,
    pub(super) session_id: Option<Arc<str>>,
    pub(super) auth_header: Option<String>,
    pub(super) custom_headers: HashMap<HeaderName, HeaderValue>,
    pub(super) max_sse_event_size: usize,
}

// An original POST needs a priming ID before it may reconnect. Each successful
// GET is already reconnectable, but starts without a cursor of its own.
enum Cursor {
    Unprimed,
    Reconnectable(Option<String>),
}

pub(super) fn resumable(
    client: CancellableClient,
    request: Request,
    session: Option<String>,
    events: Events,
) -> Events {
    let session = session
        .map(Arc::from)
        .or_else(|| request.session_id.clone());
    // A fresh unfold state belongs to this response only; independent calls
    // cannot share cursors, retry counters or cancellation ownership.
    let state = (events, Cursor::Unprimed, None::<Duration>, false);
    stream::unfold(
        state,
        move |(mut events, mut cursor, mut retry, finished)| {
            let client = client.clone();
            let uri = request.uri.clone();
            let session = session.clone();
            let auth_header = request.auth_header.clone();
            let headers = request.custom_headers.clone();
            let max_size = request.max_sse_event_size;
            async move {
                if finished {
                    return None;
                }
                loop {
                    match events.next().await {
                        Some(Ok(mut event)) => {
                            if let Some(id) = event.id.take().filter(|id| !id.is_empty()) {
                                cursor = Cursor::Reconnectable(Some(id));
                            }
                            if let Some(ms) = event.retry.take() {
                                retry = Some(Duration::from_millis(ms));
                            }
                            let finished =
                                matches!(event.event.as_deref(), None | Some("") | Some("message"))
                                    && event.data.as_deref().is_some_and(|data| {
                                        matches!(
                                            serde_json::from_str::<ServerJsonRpcMessage>(data),
                                            Ok(ServerJsonRpcMessage::Response(_)
                                                | ServerJsonRpcMessage::Error(_))
                                        )
                                    });
                            // Consume SSE IDs here so rmcp's outer reconnect stream
                            // cannot independently retry an exhausted response.
                            return Some((Ok(event), (events, cursor, retry, finished)));
                        }
                        Some(Err(error)) if matches!(cursor, Cursor::Unprimed) => {
                            return Some((Err(error), (events, cursor, retry, true)));
                        }
                        Some(Err(_)) | None => {}
                    }
                    let token = match &cursor {
                        Cursor::Unprimed => return None,
                        Cursor::Reconnectable(token) => token.clone(),
                    };
                    let mut resumed = None;
                    // Match the pinned client SDK: at most two consecutive GET
                    // failures, honoring the latest server retry on every attempt.
                    for attempt in 0..2 {
                        let delay = retry.unwrap_or(Duration::from_millis(if attempt == 0 {
                            1_000
                        } else {
                            1_500
                        }));
                        let deadline = tokio::time::Instant::now().checked_add(delay)?;
                        tokio::time::sleep_until(deadline).await;
                        match client
                            .get_stream_with_max_sse_event_size(
                                uri.clone(),
                                session.clone(),
                                token.clone(),
                                auth_header.clone(),
                                headers.clone(),
                                max_size,
                            )
                            .await
                        {
                            Ok(stream) => {
                                cursor = Cursor::Reconnectable(None);
                                resumed = Some(stream);
                                break;
                            }
                            Err(error) => {
                                use rmcp::transport::streamable_http_client::StreamableHttpError;
                                if matches!(
                                    error,
                                    StreamableHttpError::ServerDoesNotSupportSse
                                        | StreamableHttpError::UnexpectedContentType(_)
                                ) {
                                    return None;
                                }
                            }
                        }
                    }
                    events = resumed?;
                }
            }
        },
    )
    .boxed()
}
