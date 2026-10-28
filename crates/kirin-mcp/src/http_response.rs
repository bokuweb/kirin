//! Response and notification SSE resumption. GET failures never replay a POST
//! or consume the endpoint supervisor's separate connection recovery budget.
use super::{CancellableClient, Events};
use futures::{StreamExt, stream};
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::ServerJsonRpcMessage;
use std::{collections::HashMap, sync::Arc, time::Duration};

#[derive(Clone)]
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
    mut request: Request,
    session: Option<String>,
    events: Events,
) -> Events {
    request.session_id = session
        .map(Arc::from)
        .or_else(|| request.session_id.clone());
    reconnecting(client, request, events, Cursor::Unprimed)
}

pub(super) fn notifications(client: CancellableClient, request: Request, events: Events) -> Events {
    // rmcp wraps this stream with its own reconnect policy. Keep an exhausted
    // notification stream idle until transport disposal so that wrapper cannot
    // start a second retry loop. Ordinary POST traffic remains usable.
    reconnecting(client, request, events, Cursor::Reconnectable(None))
        .chain(stream::pending())
        .boxed()
}

fn reconnecting(
    client: CancellableClient,
    request: Request,
    events: Events,
    cursor: Cursor,
) -> Events {
    // Cursors, retry counters and cancellation belong to this response. Only
    // the server's retry preference is shared by the transport's client clones.
    let state = (events, cursor, false, false);
    stream::unfold(state, move |state| {
        let (mut events, mut cursor, mut received_response, finished) = state;
        let client = client.clone();
        let request = request.clone();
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
                        received_response |=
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
                        // A response suppresses resumption at EOF/disconnect,
                        // but later events in this stream still reach the SDK.
                        // Its independent notification worker keeps reading.
                        return Some((Ok(event), (events, cursor, received_response, false)));
                    }
                    // End locally rather than forwarding a parser error to
                    // rmcp's outer notification reconnect loop. A fresh GET
                    // must not give an oversized event another input budget.
                    Some(Err(error)) if super::sse::is_limit_error(&error) => return None,
                    Some(Err(_)) | None if received_response => return None,
                    Some(Err(error)) if matches!(cursor, Cursor::Unprimed) => {
                        return Some((Err(error), (events, cursor, received_response, true)));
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
                    let delay =
                        client
                            .server_retry()
                            .unwrap_or(Duration::from_millis(if attempt == 0 {
                                1_000
                            } else {
                                1_500
                            }));
                    let deadline = tokio::time::Instant::now().checked_add(delay)?;
                    tokio::time::sleep_until(deadline).await;
                    match client.open_stream(&request, token.clone()).await {
                        Ok(stream) => {
                            cursor = Cursor::Reconnectable(None);
                            resumed = Some(stream);
                            break;
                        }
                        Err(error) => {
                            use rmcp::transport::streamable_http_client::StreamableHttpError;
                            if matches!(error, StreamableHttpError::ServerDoesNotSupportSse) {
                                // Stopping GET resumption does not settle the
                                // RPC. Let its cancellation/deadline or transport
                                // disposal do that, as in the reference SDK.
                                drop(events);
                                return std::future::pending().await;
                            }
                        }
                    }
                }
                let Some(resumed) = resumed else {
                    drop(events);
                    return std::future::pending().await;
                };
                events = resumed;
            }
        }
    })
    .boxed()
}
