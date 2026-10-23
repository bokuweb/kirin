//! A request-bounded discovery exchange shared by disposable stdio and in-place HTTP.
use crate::lifecycle::CatalogClient;
use kirin_core::Error;
use rmcp::{RoleClient, Service, model::*, transport::Transport};
use std::time::Duration;

#[derive(Clone, Copy)]
pub(super) enum ProbeKind {
    Stdio,
    Http,
}
impl ProbeKind {
    fn timed_out(self) -> Result<Verdict, Error> {
        match self {
            Self::Stdio => Ok(Verdict::Legacy),
            Self::Http => Err(Error::Transient),
        }
    }
}

pub(super) enum Verdict {
    Legacy,
    Modern(Box<ServerPeerInfo>),
}

pub(super) async fn exchange<T: Transport<RoleClient> + 'static>(
    transport: &mut T,
    kind: ProbeKind,
) -> Result<Verdict, Error> {
    let (handler, _) = CatalogClient::new();
    let info = handler.get_info();
    for attempt in 0..2 {
        // A corrective discovery gets a fresh request deadline, like the SDK.
        // Ignored messages within a request never extend that deadline.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let id = match kind {
            ProbeKind::Stdio => RequestId::Number(attempt),
            // Keep probe replies distinct from the SDK session's numeric IDs.
            ProbeKind::Http => RequestId::String(format!("kirin-discover-{attempt}").into()),
        };
        let mut request = DiscoverRequest::new(DiscoverRequestParams {});
        request
            .extensions
            .insert(RequestMetaObject::with_client_context(
                ProtocolVersion::V_2026_07_28,
                info.client_info.clone(),
                info.capabilities.clone(),
            ));
        let sent = tokio::time::timeout_at(
            deadline,
            transport.send(ClientJsonRpcMessage::request(
                ClientRequest::DiscoverRequest(request),
                id.clone(),
            )),
        )
        .await;
        match sent {
            Err(_) => return kind.timed_out(),
            Ok(sent) => sent.map_err(|_| Error::Adapter("MCP discovery send failed".into()))?,
        }
        loop {
            let message = match tokio::time::timeout_at(deadline, transport.receive()).await {
                Err(_) => return kind.timed_out(),
                Ok(message) => message,
            };
            match message {
                None => {
                    return match kind {
                        ProbeKind::Stdio => Ok(Verdict::Legacy),
                        ProbeKind::Http => {
                            Err(Error::Adapter("MCP discovery connection closed".into()))
                        }
                    };
                }
                Some(ServerJsonRpcMessage::Response(response)) if response.id == id => {
                    return Ok(match response.result {
                        ServerResult::DiscoverResult(result)
                            if result
                                .supported_versions
                                .contains(&ProtocolVersion::V_2026_07_28) =>
                        {
                            Verdict::Modern(Box::new(ServerPeerInfo::from_discover_result(
                                ProtocolVersion::V_2026_07_28,
                                result,
                            )))
                        }
                        _ => Verdict::Legacy,
                    });
                }
                Some(ServerJsonRpcMessage::Error(error)) if error.id.as_ref() == Some(&id) => {
                    if error.error.code == ErrorCode::UNSUPPORTED_PROTOCOL_VERSION {
                        let supported = error
                            .error
                            .data
                            .as_ref()
                            .and_then(|data| data.get("supported"))
                            .cloned()
                            .and_then(|data| {
                                serde_json::from_value::<Vec<ProtocolVersion>>(data).ok()
                            })
                            .unwrap_or_default();
                        if supported.contains(&ProtocolVersion::V_2026_07_28) {
                            if attempt == 0 {
                                break;
                            }
                            return Err(Error::Adapter("MCP corrective discovery failed".into()));
                        }
                        if supported.iter().any(|version| !version.has_initialize()) {
                            return Err(Error::Adapter("MCP incompatible modern protocol".into()));
                        }
                    }
                    return Ok(Verdict::Legacy);
                }
                _ => {}
            }
        }
    }
    Err(Error::Integrity)
}
