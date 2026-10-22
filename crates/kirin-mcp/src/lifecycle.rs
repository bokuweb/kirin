use super::{
    ReconnectPolicy,
    connection::{ConnectionSpec, Opened},
    discovery::Catalog,
    reconnect::{Budget, Decision},
};
use async_trait::async_trait;
use kirin_core::{Error, Result};
use rmcp::{
    ClientHandler, Peer, RoleClient, Service,
    service::{NotificationContext, RunningService},
};
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub(super) struct CatalogClient {
    changed: watch::Sender<()>,
}
impl CatalogClient {
    pub(super) fn new() -> (Self, watch::Receiver<()>) {
        let (changed, receiver) = watch::channel(());
        (Self { changed }, receiver)
    }
}
impl ClientHandler for CatalogClient {
    async fn on_tool_list_changed(&self, _: NotificationContext<RoleClient>) {
        self.changed.send_replace(());
    }
}

/// A dispatch snapshot owns its exact transport generation, never a mutable slot.
#[derive(Clone)]
pub(super) struct Endpoint {
    pub(super) peer: Peer<RoleClient>,
    pub(super) generation: u64,
    failed: CancellationToken,
}
impl Endpoint {
    pub(super) fn try_new(peer: Peer<RoleClient>, generation: u64) -> Result<Self> {
        if peer.is_transport_closed() || generation == u64::MAX {
            return Err(Error::Adapter("MCP connection closed".into()));
        }
        Ok(Self {
            peer,
            generation,
            failed: CancellationToken::new(),
        })
    }
    pub(super) fn ensure_available(&self) -> Result<()> {
        if self.failed.is_cancelled() || self.peer.is_transport_closed() {
            return Err(Error::Adapter("MCP connection unavailable".into()));
        }
        Ok(())
    }
    pub(super) fn error(&self, error: rmcp::ServiceError) -> Error {
        if matches!(
            error,
            rmcp::ServiceError::TransportSend(_) | rmcp::ServiceError::TransportClosed
        ) {
            // HTTP session loss need not close the SDK service loop itself.
            self.failed.cancel();
        }
        Error::Adapter("MCP request failed".into())
    }
}

#[async_trait]
trait CloseService: Send + Sync {
    async fn close(self: Box<Self>);
}
#[async_trait]
impl<S: Service<RoleClient> + Send + Sync + 'static> CloseService
    for RunningService<RoleClient, S>
{
    async fn close(self: Box<Self>) {
        let _ = (*self).cancel().await;
    }
}
pub(super) struct Client {
    service: Option<Box<dyn CloseService>>,
    worker: Option<tokio::task::JoinHandle<()>>,
    stop: CancellationToken,
}
impl Client {
    pub(super) fn attached<S: Service<RoleClient> + Send + Sync + 'static>(
        service: RunningService<RoleClient, S>,
    ) -> Self {
        Self {
            service: Some(Box::new(service)),
            worker: None,
            stop: CancellationToken::new(),
        }
    }
    pub(super) fn stop(&self) {
        self.stop.cancel();
    }
    pub(super) fn supervised(
        spec: ConnectionSpec,
        policy: ReconnectPolicy,
        opened: Opened,
        endpoint: Endpoint,
        index: usize,
        catalog: Arc<Catalog>,
    ) -> Self {
        let stop = CancellationToken::new();
        let supervisor = Supervisor {
            spec,
            policy,
            index,
            catalog,
            stop: stop.clone(),
        };
        let worker = tokio::spawn(supervisor.run(opened, endpoint));
        Self {
            service: None,
            worker: Some(worker),
            stop,
        }
    }
    pub(super) async fn close(mut self) {
        self.stop.cancel();
        if let Some(worker) = self.worker.take() {
            let _ = worker.await;
        }
        if let Some(service) = self.service.take() {
            service.close().await;
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
struct Supervisor {
    spec: ConnectionSpec,
    policy: ReconnectPolicy,
    index: usize,
    catalog: Arc<Catalog>,
    stop: CancellationToken,
}
impl Supervisor {
    /// Returns only after the old transport has closed, or fails closed on uncertainty.
    async fn monitor(&self, opened: Opened, endpoint: &Endpoint) -> bool {
        let Opened {
            service,
            mut changes,
            mut closed,
        } = opened;
        let cancel = service.cancellation_token();
        let waiting = service.waiting();
        let closed_check = async {
            let mut interval = tokio::time::interval(Duration::from_millis(50));
            loop {
                interval.tick().await;
                if endpoint.peer.is_transport_closed() {
                    break;
                }
            }
        };
        tokio::pin!(waiting);
        tokio::pin!(closed_check);
        loop {
            tokio::select! { biased;
                _ = self.stop.cancelled()=>break,
                _ = endpoint.failed.cancelled()=>break,
                result = &mut waiting=>return result.is_ok() && matches!((&mut closed).await,Ok(true)),
                _ = &mut closed_check=>break,
                changed = changes.changed()=> {
                    if changed.is_err() { break; }
                    tokio::select! { biased;
                        _ = self.stop.cancelled()=>break,
                        _ = endpoint.failed.cancelled()=>break,
                        result = &mut waiting=>return result.is_ok() && matches!((&mut closed).await,Ok(true)),
                        _ = &mut closed_check=>break,
                        _ = self.catalog.synchronize(self.spec.name(),self.index,endpoint,self.spec.policies(),false)=>{}
                    }
                }
            }
        }
        cancel.cancel();
        matches!(
            tokio::time::timeout(Duration::from_secs(5), async {
                waiting.await.is_ok() && matches!(closed.await, Ok(true))
            })
            .await,
            Ok(true)
        )
    }
    async fn run(self, opened: Opened, mut endpoint: Endpoint) {
        let mut active = Some(opened);
        let mut connected_at = Some(tokio::time::Instant::now());
        let mut budget = Budget::from(self.policy.clone());
        loop {
            if let Some(opened) = active.take()
                && !self.monitor(opened, &endpoint).await
            {
                break;
            }
            if self.stop.is_cancelled() {
                break;
            }
            let delay = match budget.next(connected_at.take().map(|since| since.elapsed())) {
                Decision::Disabled => return,
                Decision::Exhausted => {
                    let _ = self.catalog.withdraw(self.index).await;
                    return;
                }
                Decision::Retry(delay) => delay,
            };
            tokio::select! { biased;
                _ = self.stop.cancelled()=>break,
                _ = tokio::time::sleep(delay)=>{}
            }
            let opened = self.spec.open_with_stop(self.stop.clone()).await;
            let opened = match opened {
                Ok(value) => value,
                Err(failure) => {
                    if !failure.quiesced {
                        break;
                    }
                    continue;
                }
            };
            let Some(generation) = endpoint
                .generation
                .checked_add(1)
                .filter(|value| *value < u64::MAX)
            else {
                let _ = opened.close().await;
                break;
            };
            let next = match Endpoint::try_new(opened.service.peer().clone(), generation) {
                Ok(value) => value,
                Err(_) => {
                    if !opened.close().await {
                        break;
                    }
                    continue;
                }
            };
            let synced = tokio::select! { biased;
                _ = self.stop.cancelled()=>false,
                result = self.catalog.synchronize(self.spec.name(),self.index,&next,self.spec.policies(),false)=>result.is_ok(),
            };
            if !synced {
                if !opened.close().await {
                    break;
                }
                continue;
            }
            endpoint = next;
            connected_at = Some(tokio::time::Instant::now());
            active = Some(opened);
        }
        // Disposal and unconfirmed closure both remove all public entry points.
        let _ = self.catalog.withdraw(self.index).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Connection, transport::Tracked};
    use rmcp::{
        ServiceExt,
        service::{RxJsonRpcMessage, TxJsonRpcMessage},
        transport::{Transport, async_rw::AsyncRwTransport},
    };
    use tokio::sync::Notify;

    struct EmptyServer;
    impl rmcp::ServerHandler for EmptyServer {}

    struct GatedClose<T> {
        inner: T,
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }
    impl<T: Transport<RoleClient> + 'static> Transport<RoleClient> for GatedClose<T> {
        type Error = T::Error;
        fn send(
            &mut self,
            item: TxJsonRpcMessage<RoleClient>,
        ) -> impl Future<Output = std::result::Result<(), Self::Error>> + Send + 'static {
            self.inner.send(item)
        }
        async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
            self.inner.receive().await
        }
        async fn close(&mut self) -> std::result::Result<(), Self::Error> {
            let result = self.inner.close().await;
            self.entered.notify_one();
            self.release.notified().await;
            result
        }
    }
    #[tokio::test(start_paused = true)]
    async fn unconfirmed_established_close_withdraws_and_never_starts_a_second_transport() {
        let (client_io, server_io) = tokio::io::duplex(8192);
        let (read, write) = tokio::io::split(client_io);
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let transport = GatedClose {
            inner: AsyncRwTransport::new(read, write),
            entered: entered.clone(),
            release: release.clone(),
        };
        let (transport, closed) = Tracked::new(transport);
        let (handler, changes) = CatalogClient::new();
        let (client, server) = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(handler.serve(transport), EmptyServer.serve(server_io))
        })
        .await
        .expect("duplex handshake must complete");
        let service = client.unwrap();
        let server = server.unwrap();
        let endpoint = Endpoint::try_new(service.peer().clone(), 0).unwrap();
        let catalog = Arc::new(Catalog::default());
        catalog
            .synchronize("server", 0, &endpoint, &Default::default(), true)
            .await
            .unwrap();
        assert_eq!(catalog.state.read().unwrap().servers.len(), 1);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let spec = ConnectionSpec::try_all(vec![Connection::Http {
            name: "server".into(),
            url: format!("http://{}/mcp", listener.local_addr().unwrap()),
            bearer_env: None,
            tools: Default::default(),
        }])
        .unwrap()
        .pop()
        .unwrap();
        let supervisor = Supervisor {
            spec,
            policy: ReconnectPolicy::try_new(true, 1, 10, 10).unwrap(),
            index: 0,
            catalog: catalog.clone(),
            stop: CancellationToken::new(),
        };
        endpoint.failed.cancel();
        let worker = tokio::spawn(supervisor.run(
            Opened {
                service,
                changes,
                closed,
            },
            endpoint,
        ));
        tokio::time::timeout(Duration::from_secs(1), entered.notified())
            .await
            .expect("transport cleanup must start");
        tokio::time::advance(Duration::from_secs(5)).await;
        tokio::time::timeout(Duration::from_secs(1), worker)
            .await
            .expect("unconfirmed cleanup must stop recovery")
            .unwrap();
        assert!(catalog.state.read().unwrap().servers.is_empty());
        assert!(
            matches!(listener.accept(),Err(error) if error.kind()==std::io::ErrorKind::WouldBlock)
        );
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(1), server.cancel())
            .await
            .expect("server cleanup must complete")
            .unwrap();
    }
}
