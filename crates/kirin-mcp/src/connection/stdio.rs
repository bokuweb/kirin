//! Negotiate on a disposable stdio sibling before starting the actual session.
use super::{
    McpProtocol, OpenFailure,
    negotiation::{self, ProbeKind, Verdict},
};
use crate::{quiescence::Quiescence, transport::Tracked};
use kirin_core::Error;
use rmcp::{RoleClient, transport::Transport};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(super) async fn probe<T: Transport<RoleClient> + 'static>(
    transport: T,
    stop: CancellationToken,
    tracking: Option<&Quiescence>,
    protocol: McpProtocol,
) -> Result<Verdict, OpenFailure> {
    let (mut transport, mut closed) = Tracked::try_tracked(transport, tracking)?;
    let result = tokio::select! { biased;
        _ = stop.cancelled() => Err(Error::Cancelled),
        result = negotiation::exchange(&mut transport, ProbeKind::Stdio) => result,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::tests::Controlled;
    use rmcp::model::*;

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
