use futures::{StreamExt, stream::BoxStream};
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::{
    model::ClientJsonRpcMessage,
    transport::streamable_http_client::{
        SseError, StreamableHttpClient, StreamableHttpError, StreamableHttpPostResponse,
    },
};
use sse_stream::Sse;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

type HttpResult<T> = Result<T, StreamableHttpError<reqwest::Error>>;
type Events = BoxStream<'static, Result<Sse, SseError>>;

#[path = "http_response.rs"]
mod response;

/// A rejected POST or invalid reply does not establish that its session closed.
/// Keep the SDK's typed session-expiry and channel errors on the recovery path.
pub(super) fn is_request_local(error: &rmcp::transport::DynamicTransportError) -> bool {
    use super::transport::TransportError;
    let Some(TransportError::Inner(error)) = error
        .error
        .downcast_ref::<TransportError<StreamableHttpError<reqwest::Error>>>()
    else {
        return false;
    };
    match error {
        StreamableHttpError::Client(error) => error.status().is_some(),
        StreamableHttpError::UnexpectedServerResponse(_)
        | StreamableHttpError::UnexpectedContentType(_)
        | StreamableHttpError::Deserialize(_)
        | StreamableHttpError::AuthRequired(_)
        | StreamableHttpError::InsufficientScope(_) => true,
        _ => false,
    }
}

/// The SDK bootstrap awaits HTTP outside its worker's cancellation select.
/// Bind HTTP futures and response bodies to that same transport lifetime.
#[derive(Clone)]
pub(super) struct CancellableClient {
    inner: reqwest::Client,
    stop: CancellationToken,
    // Match the server preference across response/notification streams, but
    // reset it when recovery constructs a fresh transport generation.
    server_retry: Arc<Mutex<Option<Duration>>>,
}
impl CancellableClient {
    pub(super) fn new(inner: reqwest::Client, stop: CancellationToken) -> Self {
        Self {
            inner,
            stop,
            server_retry: Arc::new(Mutex::new(None)),
        }
    }
    fn server_retry(&self) -> Option<Duration> {
        *self
            .server_retry
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
    fn observe_retry(&self, events: Events) -> Events {
        let server_retry = self.server_retry.clone();
        events
            .inspect(move |event| {
                if let Ok(Sse {
                    retry: Some(ms), ..
                }) = event
                {
                    *server_retry
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) =
                        Some(Duration::from_millis(*ms));
                }
            })
            .boxed()
    }
    async fn request<T>(&self, request: impl Future<Output = HttpResult<T>>) -> HttpResult<T> {
        tokio::select! { biased;
            _ = self.stop.cancelled()=>Err(StreamableHttpError::TransportChannelClosed),
            result = request=>result,
        }
    }
    fn events(&self, events: Events) -> Events {
        events
            .take_until(self.stop.clone().cancelled_owned())
            .boxed()
    }
    async fn open_stream(
        &self,
        request: &response::Request,
        last_event_id: Option<String>,
    ) -> HttpResult<Events> {
        let events = self
            .request(self.inner.get_stream_with_max_sse_event_size(
                request.uri.clone(),
                request.session_id.clone(),
                last_event_id,
                request.auth_header.clone(),
                request.custom_headers.clone(),
                request.max_sse_event_size,
            ))
            .await?;
        Ok(self.events(self.observe_retry(events)))
    }
}
impl StreamableHttpClient for CancellableClient {
    type Error = reqwest::Error;
    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> HttpResult<StreamableHttpPostResponse> {
        self.post_message_with_max_sse_event_size(
            uri,
            message,
            session_id,
            auth_header,
            custom_headers,
            2_000_000,
        )
        .await
    }
    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> HttpResult<StreamableHttpPostResponse> {
        let resume = response::Request {
            uri: uri.clone(),
            session_id: session_id.clone(),
            auth_header: auth_header.clone(),
            custom_headers: custom_headers.clone(),
            max_sse_event_size,
        };
        let response = self
            .request(self.inner.post_message_with_max_sse_event_size(
                uri,
                message,
                session_id,
                auth_header,
                custom_headers,
                max_sse_event_size,
            ))
            .await?;
        Ok(match response {
            StreamableHttpPostResponse::Sse(events, session) => {
                let events = response::resumable(
                    self.clone(),
                    resume,
                    session.clone(),
                    self.observe_retry(events),
                );
                StreamableHttpPostResponse::Sse(self.events(events), session)
            }
            response => response,
        })
    }
    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> HttpResult<()> {
        // The SDK deliberately deletes after cancelling the worker. Preserve its
        // bounded session cleanup rather than cancelling DELETE with ordinary work.
        self.inner
            .delete_session(uri, session_id, auth_header, custom_headers)
            .await
    }
    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> HttpResult<Events> {
        self.get_stream_with_max_sse_event_size(
            uri,
            session_id,
            last_event_id,
            auth_header,
            custom_headers,
            2_000_000,
        )
        .await
    }
    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> HttpResult<Events> {
        let request = response::Request {
            uri,
            session_id,
            auth_header,
            custom_headers,
            max_sse_event_size,
        };
        let events = self.open_stream(&request, last_event_id).await?;
        Ok(self.events(response::notifications(self.clone(), request, events)))
    }
}
