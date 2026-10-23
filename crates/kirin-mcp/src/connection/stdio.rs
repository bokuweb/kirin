//! Negotiate on a disposable stdio sibling before starting the actual session.
use super::{McpProtocol, OpenFailure};
use crate::{lifecycle::CatalogClient, quiescence::Quiescence, transport::Tracked};
use kirin_core::Error;
use rmcp::{RoleClient, Service, model::*, transport::Transport};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(super) enum Verdict {
    Legacy,
    Modern(Box<ServerPeerInfo>),
}

pub(super) async fn probe<T: Transport<RoleClient> + 'static>(
    transport: T,
    stop: CancellationToken,
    tracking: Option<&Quiescence>,
    protocol: McpProtocol,
) -> Result<Verdict, OpenFailure> {
    let (mut transport, mut closed) = Tracked::try_tracked(transport, tracking)?;
    let result = tokio::select! { biased;
        _ = stop.cancelled() => Err(Error::Cancelled),
        result = exchange(&mut transport) => result,
    };
    // Retain the tracked close future on timeout; never launch a session while
    // its sibling's cleanup is unconfirmed, including on cancellation/drop.
    let _ = tokio::time::timeout(Duration::from_secs(5), transport.close()).await;
    let quiesced = matches!(
        tokio::time::timeout(Duration::from_secs(5), &mut closed).await,
        Ok(Ok(true))
    );
    if !quiesced {
        return Err(OpenFailure {
            error: Error::Integrity,
            quiesced: false,
        });
    }
    if stop.is_cancelled() {
        return Err(Error::Cancelled.into());
    }
    let verdict = result.map_err(OpenFailure::from)?;
    if protocol == McpProtocol::Modern && matches!(verdict, Verdict::Legacy) {
        return Err(Error::Adapter("MCP modern negotiation failed".into()).into());
    }
    Ok(verdict)
}

async fn exchange<T: Transport<RoleClient> + 'static>(transport: &mut T) -> Result<Verdict, Error> {
    let (handler, _) = CatalogClient::new();
    let info = handler.get_info();
    for attempt in 0..2 {
        // A corrective discovery gets a fresh request deadline, like the SDK.
        // Ignored messages within a request never extend that deadline.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        let id = RequestId::Number(attempt);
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
            Err(_) => return Ok(Verdict::Legacy),
            Ok(sent) => sent.map_err(|_| Error::Adapter("MCP discovery send failed".into()))?,
        }
        loop {
            let message = match tokio::time::timeout_at(deadline, transport.receive()).await {
                Err(_) => return Ok(Verdict::Legacy),
                Ok(message) => message,
            };
            match message {
                None => return Ok(Verdict::Legacy),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::tests::Controlled;

    #[tokio::test(start_paused = true)]
    async fn timeout_reaps_sibling_and_only_auto_may_fall_back() {
        for protocol in [McpProtocol::Auto, McpProtocol::Modern] {
            let transport = Controlled::default();
            let entered = transport.entered.clone();
            transport.release.add_permits(1);
            let started = tokio::time::Instant::now();
            let result = probe(transport, CancellationToken::new(), None, protocol).await;
            assert_eq!(started.elapsed(), Duration::from_secs(60));
            assert_eq!(entered.available_permits(), 1);
            match (protocol, result) {
                (McpProtocol::Auto, Ok(Verdict::Legacy)) => {}
                (McpProtocol::Modern, Err(failure)) => assert!(failure.quiesced),
                _ => panic!("unexpected timeout verdict"),
            }
        }
    }

    struct DelayedCorrection {
        requests: usize,
    }
    impl Transport<RoleClient> for DelayedCorrection {
        type Error = std::io::Error;
        fn send(
            &mut self,
            message: ClientJsonRpcMessage,
        ) -> impl Future<Output = std::io::Result<()>> + Send + 'static {
            let ClientJsonRpcMessage::Request(request) = message else {
                panic!("unexpected probe message")
            };
            assert_eq!(request.id, RequestId::Number(self.requests as i64));
            self.requests += 1;
            std::future::ready(Ok(()))
        }
        async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
            if self.requests == 1 {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Some(
                    serde_json::from_value(serde_json::json!({
                        "jsonrpc":"2.0", "id":0,
                        "error":{"code":-32022,"message":"retry with a supported revision",
                            "data":{"supported":["2026-07-28"]}}
                    }))
                    .unwrap(),
                )
            } else {
                std::future::pending().await
            }
        }
        async fn close(&mut self) -> std::io::Result<()> {
            assert_eq!(self.requests, 2);
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn corrective_probe_gets_its_own_full_deadline_before_cleanup_and_fallback() {
        for protocol in [McpProtocol::Auto, McpProtocol::Modern] {
            let started = tokio::time::Instant::now();
            let result = probe(
                DelayedCorrection { requests: 0 },
                CancellationToken::new(),
                None,
                protocol,
            )
            .await;
            assert_eq!(started.elapsed(), Duration::from_secs(90));
            match (protocol, result) {
                (McpProtocol::Auto, Ok(Verdict::Legacy)) => {}
                (McpProtocol::Modern, Err(failure)) => assert!(failure.quiesced),
                _ => panic!("unexpected corrective timeout verdict"),
            }
        }
    }

    #[tokio::test]
    async fn cancelled_probe_joins_owned_cleanup_before_returning() {
        let transport = Controlled::default();
        let entered = transport.entered.clone();
        let release = transport.release.clone();
        let tracking = Quiescence::try_new().unwrap();
        let tracked = tracking.clone();
        let stop = CancellationToken::new();
        let stopping = stop.clone();
        let task = tokio::spawn(async move {
            probe(transport, stopping, Some(&tracked), McpProtocol::Auto).await
        });
        tokio::task::yield_now().await;
        stop.cancel();
        entered.acquire().await.unwrap().forget();
        assert!(!task.is_finished());
        release.add_permits(1);
        let Err(failure) = task.await.unwrap() else {
            panic!("cancelled probe succeeded")
        };
        assert!(matches!(failure.error, Error::Cancelled));
        assert!(failure.quiesced);
        tracking.wait().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn unconfirmed_sibling_cleanup_stops_negotiation_and_retains_ownership() {
        let transport = Controlled::default();
        let release = transport.release.clone();
        let tracking = Quiescence::try_new().unwrap();
        let stop = CancellationToken::new();
        stop.cancel();
        let Err(failure) = probe(transport, stop, Some(&tracking), McpProtocol::Auto).await else {
            panic!("unconfirmed cleanup permitted a session");
        };
        assert!(!failure.quiesced);
        release.add_permits(1);
        tracking.wait().await.unwrap();
    }
}
