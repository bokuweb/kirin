use super::{Connection, McpToolIdentity, lifecycle::CatalogClient};
use kirin_core::{Error, Result, ToolPolicy};
use rmcp::{
    RoleClient, ServiceExt,
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::sync::watch;

/// Admitted configuration, captured once and reusable for new transport generations.
pub(super) struct ConnectionSpec {
    name: String,
    tools: BTreeMap<String, ToolPolicy>,
    transport: Transport,
}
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
        })
    }
    pub(super) fn try_all(config: Vec<Connection>) -> Result<Vec<Self>> {
        if config.len() > 128 {
            return Err(Error::Invalid("MCP server count exceeds limit".into()));
        }
        let mut names = BTreeSet::new();
        config
            .into_iter()
            .map(|raw| {
                let spec = Self::try_new(raw)?;
                if !names.insert(spec.name.clone()) {
                    return Err(Error::Invalid("duplicate MCP namespace".into()));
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

    pub(super) async fn open(
        &self,
    ) -> Result<(
        RunningService<RoleClient, CatalogClient>,
        watch::Receiver<()>,
    )> {
        let (handler, changes) = CatalogClient::new();
        let connect = async {
            match &self.transport {
                Transport::Stdio { command, args, env } => {
                    let mut cmd = tokio::process::Command::new(command);
                    cmd.args(args).env_clear().envs(env).kill_on_drop(true);
                    let transport = TokioChildProcess::new(cmd)
                        .map_err(|_| Error::Adapter("MCP process launch failed".into()))?;
                    handler
                        .serve(transport)
                        .await
                        .map_err(|_| Error::Adapter("MCP initialize failed".into()))
                }
                Transport::Http { url, bearer } => {
                    let mut config = StreamableHttpClientTransportConfig::with_uri(url.clone());
                    // A new generation never transparently replays an uncertain mutation.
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
                    let transport = StreamableHttpClientTransport::with_client(http, config);
                    handler
                        .serve(transport)
                        .await
                        .map_err(|_| Error::Adapter("MCP initialize failed".into()))
                }
            }
        };
        let client = tokio::time::timeout(Duration::from_secs(15), connect)
            .await
            .map_err(|_| Error::Transient)??;
        Ok((client, changes))
    }
}
