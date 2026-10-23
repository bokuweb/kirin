use super::{
    Connection, McpProtocol, McpRequestTimeout, McpToolIdentity, lifecycle::CatalogClient,
};
use kirin_core::{Error, Result, ToolPolicy};
use rmcp::{
    RoleClient,
    service::{ClientLifecycleMode, ClientServiceExt, RunningService},
    transport::{
        TokioChildProcess,
        streamable_http_client::{StreamableHttpClientTransportConfig, StreamableHttpClientWorker},
        worker::WorkerTransport,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;
mod negotiation;
mod stdio;

pub(super) struct Opened {
    pub(super) service: RunningService<RoleClient, CatalogClient>,
    pub(super) changes: watch::Receiver<()>,
    pub(super) closed: oneshot::Receiver<bool>,
}
impl Opened {
    pub(super) async fn close(self) -> bool {
        matches!(
            tokio::time::timeout(Duration::from_secs(5), async {
                self.service.cancel().await.is_ok() && matches!(self.closed.await, Ok(true))
            })
            .await,
            Ok(true)
        )
    }
}
pub(super) struct OpenFailure {
    pub(super) error: Error,
    pub(super) quiesced: bool,
}
impl From<Error> for OpenFailure {
    fn from(error: Error) -> Self {
        Self {
            error,
            quiesced: true,
        }
    }
}
async fn initialize<T: rmcp::transport::Transport<RoleClient> + 'static>(
    handler: CatalogClient,
    transport: T,
    changes: watch::Receiver<()>,
    stop: CancellationToken,
    tracking: Option<&super::quiescence::Quiescence>,
    protocol: McpProtocol,
) -> std::result::Result<Opened, OpenFailure> {
    let (mut transport, mut closed) = super::transport::Tracked::try_tracked(transport, tracking)?;
    let startup = async move {
        if protocol != McpProtocol::Legacy {
            match negotiation::exchange(&mut transport, negotiation::ProbeKind::Http).await? {
                negotiation::Verdict::Modern(info) => {
                    return Ok(rmcp::service::serve_directly(
                        handler,
                        transport,
                        Some(*info),
                    ));
                }
                negotiation::Verdict::Legacy if protocol == McpProtocol::Modern => {
                    return Err(Error::Adapter("MCP modern negotiation failed".into()));
                }
                negotiation::Verdict::Legacy => {}
            }
        }
        // A legacy fallback starts its own request deadline after discovery.
        match tokio::time::timeout(
            Duration::from_secs(60),
            handler.serve_with_lifecycle(transport, ClientLifecycleMode::Initialize),
        )
        .await
        {
            Ok(Ok(service)) => Ok(service),
            Ok(Err(_)) => Err(Error::Adapter("MCP initialize failed".into())),
            Err(_) => Err(Error::Transient),
        }
    };
    let result = tokio::select! { biased;
        _ = stop.cancelled() => Err(Error::Cancelled),
        result = startup => result,
    };
    let error = match result {
        Ok(service) => {
            return Ok(Opened {
                service,
                changes,
                closed,
            });
        }
        Err(error) => error,
    };
    let quiesced = matches!(
        tokio::time::timeout(Duration::from_secs(5), &mut closed).await,
        Ok(Ok(true))
    );
    Err(OpenFailure { error, quiesced })
}

/// Admitted configuration, captured once and reusable for new transport generations.
#[derive(Clone, PartialEq)]
pub(super) struct ConnectionSpec {
    name: String,
    tools: BTreeMap<String, ToolPolicy>,
    transport: Transport,
    timeout: McpRequestTimeout,
    protocol: McpProtocol,
}
#[derive(Clone, PartialEq)]
enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        bearer: Option<String>,
    },
}
impl ConnectionSpec {
    fn try_new(raw: Connection) -> Result<Self> {
        let (name, tools, transport) = match raw {
            Connection::Stdio {
                name,
                command,
                args,
                env,
                tools,
            } => {
                if command.trim().is_empty()
                    || command.contains('\0')
                    || args.iter().any(|arg| arg.contains('\0'))
                    || env.iter().any(|(key, value)| {
                        key.is_empty() || key.contains(['=', '\0']) || value.contains('\0')
                    })
                {
                    return Err(Error::Invalid("MCP process configuration".into()));
                }
                (name, tools, Transport::Stdio { command, args, env })
            }
            Connection::Http {
                name,
                url,
                bearer_env,
                tools,
            } => {
                let parsed =
                    reqwest::Url::parse(&url).map_err(|_| Error::Invalid("MCP URL".into()))?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return Err(Error::Invalid("MCP URL".into()));
                }
                let bearer = bearer_env
                    .map(|key| {
                        let value = std::env::var(key).map_err(|_| {
                            Error::Invalid("missing MCP bearer environment variable".into())
                        })?;
                        if value.is_empty()
                            || reqwest::header::HeaderValue::from_str(&format!("Bearer {value}"))
                                .is_err()
                        {
                            return Err(Error::Invalid("MCP bearer environment value".into()));
                        }
                        Ok(value)
                    })
                    .transpose()?;
                (name, tools, Transport::Http { url, bearer })
            }
        };
        super::identity::validate_namespace(&name)?;
        for remote in tools.keys() {
            McpToolIdentity::try_new(&name, remote)?;
        }
        Ok(Self {
            name,
            tools,
            transport,
            timeout: McpRequestTimeout::default(),
            protocol: McpProtocol::default(),
        })
    }
    pub(super) fn try_all(config: Vec<Connection>) -> Result<Vec<Self>> {
        if config.len() > 128 {
            return Err(Error::Invalid("MCP server count exceeds limit".into()));
        }
        let mut names = BTreeSet::new();
        let mut public_names = BTreeSet::new();
        config
            .into_iter()
            .map(|raw| {
                let spec = Self::try_new(raw)?;
                if !names.insert(spec.name.clone()) {
                    return Err(Error::Invalid("duplicate MCP namespace".into()));
                }
                for remote in spec.tools.keys() {
                    let identity = McpToolIdentity::try_new(&spec.name, remote)?;
                    if !public_names.insert(identity.public_name().to_owned()) {
                        return Err(Error::Invalid("MCP tool name collision".into()));
                    }
                }
                Ok(spec)
            })
            .collect()
    }
    pub(super) fn name(&self) -> &str {
        &self.name
    }
    pub(super) fn policies(&self) -> &BTreeMap<String, ToolPolicy> {
        &self.tools
    }

    pub(super) fn with_protocol(mut self, protocol: McpProtocol) -> Self {
        self.protocol = protocol;
        self
    }
    pub(super) fn with_timeout(mut self, timeout: McpRequestTimeout) -> Self {
        self.timeout = timeout;
        self
    }
    pub(super) fn timeout(&self) -> McpRequestTimeout {
        self.timeout
    }

    pub(super) async fn open_with_stop(
        &self,
        stop: CancellationToken,
        tracking: Option<&super::quiescence::Quiescence>,
    ) -> std::result::Result<Opened, OpenFailure> {
        if stop.is_cancelled() {
            return Err(Error::Cancelled.into());
        }
        let (handler, changes) = CatalogClient::new();
        match &self.transport {
            Transport::Stdio { command, args, env } => {
                let verdict = if self.protocol == McpProtocol::Legacy {
                    None
                } else {
                    let mut cmd = tokio::process::Command::new(command);
                    cmd.args(args).env_clear().envs(env).kill_on_drop(true);
                    let (transport, _) = TokioChildProcess::builder(cmd)
                        .stderr(std::process::Stdio::null())
                        .spawn()
                        .map_err(|_| Error::Adapter("MCP probe launch failed".into()))?;
                    Some(stdio::probe(transport, stop.clone(), tracking, self.protocol).await?)
                };
                if stop.is_cancelled() {
                    return Err(Error::Cancelled.into());
                }
                let mut cmd = tokio::process::Command::new(command);
                cmd.args(args).env_clear().envs(env).kill_on_drop(true);
                let transport = TokioChildProcess::new(cmd)
                    .map_err(|_| Error::Adapter("MCP process launch failed".into()))?;
                match verdict {
                    Some(negotiation::Verdict::Modern(info)) => {
                        let (transport, closed) =
                            super::transport::Tracked::try_tracked(transport, tracking)?;
                        let service =
                            rmcp::service::serve_directly(handler, transport, Some(*info));
                        Ok(Opened {
                            service,
                            changes,
                            closed,
                        })
                    }
                    _ => {
                        initialize(
                            handler,
                            transport,
                            changes,
                            stop,
                            tracking,
                            McpProtocol::Legacy,
                        )
                        .await
                    }
                }
            }
            Transport::Http { url, bearer } => {
                let mut config = StreamableHttpClientTransportConfig::with_uri(url.clone());
                // Reconnect creates a fresh generation; an uncertain request is never replayed.
                config.reinit_on_expired_session = false;
                config.max_sse_event_size = 2_000_000;
                if let Some(bearer) = bearer {
                    config = config.auth_header(bearer.clone());
                }
                let http = reqwest::Client::builder()
                    .connect_timeout(Duration::from_secs(10))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|_| Error::Adapter("HTTP client".into()))?;
                let cancellation = CancellationToken::new();
                let http = super::http::CancellableClient::new(http, cancellation.clone());
                let transport = WorkerTransport::spawn_with_ct(
                    StreamableHttpClientWorker::new(http, config),
                    cancellation,
                );
                initialize(handler, transport, changes, stop, tracking, self.protocol).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::tests::Controlled;
    use rmcp::model::*;
    use serde_json::{Value, json};
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    struct NegotiationTransport {
        sent: Arc<Mutex<Vec<ClientJsonRpcMessage>>>,
        replies: VecDeque<(u64, Value)>,
    }
    impl rmcp::transport::Transport<RoleClient> for NegotiationTransport {
        type Error = std::io::Error;
        fn send(
            &mut self,
            message: ClientJsonRpcMessage,
        ) -> impl Future<Output = std::io::Result<()>> + Send + 'static {
            self.sent.lock().unwrap().push(message);
            std::future::ready(Ok(()))
        }
        async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
            let Some((delay, mut reply)) = self.replies.pop_front() else {
                return std::future::pending().await;
            };
            let id = {
                let sent = self.sent.lock().unwrap();
                let ClientJsonRpcMessage::Request(request) = sent.last().unwrap() else {
                    panic!("reply without request")
                };
                request.id.clone()
            };
            if delay > 0 {
                tokio::time::sleep(Duration::from_secs(delay)).await;
            }
            reply["id"] = serde_json::to_value(id).unwrap();
            Some(serde_json::from_value(reply).unwrap())
        }
        async fn close(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    fn modern_reply() -> Value {
        json!({"jsonrpc":"2.0","id":null,"result":{"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{},"ttlMs":0,"cacheScope":"private"}})
    }
    fn rpc_reply(code: i64) -> Value {
        json!({"jsonrpc":"2.0","id":null,"error":{"code":code,"message":"negotiation","data":{"supported":["2026-07-28"]}}})
    }
    fn legacy_reply() -> Value {
        json!({"jsonrpc":"2.0","id":null,"result":{"protocolVersion":"2025-11-25","serverInfo":{"name":"fixture","version":"1"},"capabilities":{}}})
    }

    #[tokio::test(start_paused = true)]
    async fn http_negotiation_deadlines_and_verdicts_match_the_reference_sdk() {
        for (name, protocol, replies, elapsed, succeeds, expected_methods) in [
            (
                "auto timeout never initializes",
                McpProtocol::Auto,
                vec![],
                60,
                false,
                vec!["server/discover"],
            ),
            (
                "auto accepts a slow modern reply",
                McpProtocol::Auto,
                vec![(30, modern_reply())],
                30,
                true,
                vec!["server/discover"],
            ),
            (
                "corrective gets a fresh deadline",
                McpProtocol::Auto,
                vec![(30, rpc_reply(-32022)), (45, modern_reply())],
                75,
                true,
                vec!["server/discover", "server/discover"],
            ),
            (
                "corrective timeout never initializes",
                McpProtocol::Auto,
                vec![(30, rpc_reply(-32022))],
                90,
                false,
                vec!["server/discover", "server/discover"],
            ),
            (
                "legacy handshake gets a fresh deadline",
                McpProtocol::Auto,
                vec![(30, rpc_reply(-32601)), (45, legacy_reply())],
                75,
                true,
                vec!["server/discover", "initialize", "notifications/initialized"],
            ),
            (
                "legacy fallback timeout gets a fresh deadline",
                McpProtocol::Auto,
                vec![(30, rpc_reply(-32601))],
                90,
                false,
                vec!["server/discover", "initialize"],
            ),
            (
                "modern cannot fall back",
                McpProtocol::Modern,
                vec![(30, rpc_reply(-32601))],
                30,
                false,
                vec!["server/discover"],
            ),
            (
                "capability rejection offers no modern evidence",
                McpProtocol::Auto,
                vec![(0, rpc_reply(-32021)), (0, legacy_reply())],
                0,
                true,
                vec!["server/discover", "initialize", "notifications/initialized"],
            ),
        ] {
            let sent = Arc::new(Mutex::new(Vec::new()));
            let transport = NegotiationTransport {
                sent: sent.clone(),
                replies: replies.into(),
            };
            let (handler, changes) = CatalogClient::new();
            let started = tokio::time::Instant::now();
            let result = initialize(
                handler,
                transport,
                changes,
                CancellationToken::new(),
                None,
                protocol,
            )
            .await;
            assert_eq!(started.elapsed(), Duration::from_secs(elapsed), "{name}");
            assert_eq!(result.is_ok(), succeeds, "{name}");
            match result {
                Ok(opened) => assert!(opened.close().await, "{name}"),
                Err(failure) => assert!(failure.quiesced, "{name}"),
            }
            let messages: Vec<Value> = sent
                .lock()
                .unwrap()
                .iter()
                .map(|message| serde_json::to_value(message).unwrap())
                .collect();
            let methods: Vec<_> = messages
                .iter()
                .map(|message| message["method"].as_str().unwrap())
                .collect();
            assert_eq!(methods, expected_methods, "{name}");
            let ids: Vec<_> = messages
                .iter()
                .filter_map(|message| message.get("id"))
                .collect();
            let unique: BTreeSet<_> = ids.iter().map(|id| id.to_string()).collect();
            assert_eq!(
                ids.len(),
                unique.len(),
                "negotiation IDs must not overlap session IDs: {name}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_during_corrective_http_discovery_never_initializes() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let transport = NegotiationTransport {
            sent: sent.clone(),
            replies: vec![(30, rpc_reply(-32022))].into(),
        };
        let stop = CancellationToken::new();
        let (handler, changes) = CatalogClient::new();
        let started = tokio::time::Instant::now();
        let (result, ()) = tokio::join!(
            initialize(
                handler,
                transport,
                changes,
                stop.clone(),
                None,
                McpProtocol::Auto
            ),
            async {
                tokio::time::sleep(Duration::from_secs(45)).await;
                stop.cancel();
            }
        );
        assert_eq!(started.elapsed(), Duration::from_secs(45));
        let Err(failure) = result else {
            panic!("cancelled discovery succeeded")
        };
        assert!(matches!(failure.error, Error::Cancelled));
        assert!(failure.quiesced);
        let methods: Vec<_> = sent
            .lock()
            .unwrap()
            .iter()
            .map(|message| serde_json::to_value(message).unwrap()["method"].clone())
            .collect();
        assert_eq!(
            methods,
            vec![json!("server/discover"), json!("server/discover")]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn initialize_uses_a_full_sixty_second_deadline_and_confirms_cleanup() {
        for protocol in [McpProtocol::Legacy, McpProtocol::Modern] {
            let transport = Controlled::default();
            let entered = transport.entered.clone();
            transport.release.add_permits(1);
            let (handler, changes) = CatalogClient::new();
            let started = tokio::time::Instant::now();
            let Err(failure) = initialize(
                handler,
                transport,
                changes,
                CancellationToken::new(),
                None,
                protocol,
            )
            .await
            else {
                panic!("unanswered handshake succeeded")
            };
            assert_eq!(started.elapsed(), Duration::from_secs(60));
            assert!(matches!(failure.error, Error::Transient));
            assert!(failure.quiesced);
            assert_eq!(entered.available_permits(), 1);
        }
    }

    #[tokio::test]
    async fn cancelled_initialize_waits_for_transport_owned_cleanup() {
        let transport = Controlled::default();
        let entered = transport.entered.clone();
        let release = transport.release.clone();
        let stop = CancellationToken::new();
        stop.cancel();
        let (handler, changes) = CatalogClient::new();
        let task = tokio::spawn(initialize(
            handler,
            transport,
            changes,
            stop,
            None,
            McpProtocol::Legacy,
        ));
        entered.acquire().await.unwrap().forget();
        assert!(!task.is_finished());
        release.add_permits(1);
        let Err(failure) = task.await.unwrap() else {
            panic!("cancelled initialize succeeded");
        };
        assert!(matches!(failure.error, Error::Cancelled));
        assert!(failure.quiesced);
    }

    #[tokio::test(start_paused = true)]
    async fn unconfirmed_cleanup_is_bounded_and_cannot_authorize_a_retry() {
        let transport = Controlled::default();
        let entered = transport.entered.clone();
        let release = transport.release.clone();
        let stop = CancellationToken::new();
        stop.cancel();
        let (handler, changes) = CatalogClient::new();
        let task = tokio::spawn(initialize(
            handler,
            transport,
            changes,
            stop,
            None,
            McpProtocol::Legacy,
        ));
        entered.acquire().await.unwrap().forget();
        tokio::time::advance(Duration::from_secs(5)).await;
        let Err(failure) = task.await.unwrap() else {
            panic!("cancelled initialize succeeded");
        };
        assert!(matches!(failure.error, Error::Cancelled));
        assert!(!failure.quiesced);
        release.add_permits(1);
        tokio::task::yield_now().await;
    }
}
