use async_trait::async_trait;
use kirin_core::ToolPolicy;
use rmcp::{
    ClientHandler, Peer, RoleClient, Service,
    service::{NotificationContext, RunningService},
};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::watch;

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
    peer: Peer<RoleClient>,
    service: Option<Box<dyn CloseService>>,
    worker: Option<tokio::task::JoinHandle<()>>,
}
impl Client {
    pub(super) fn new<S: Service<RoleClient> + Send + Sync + 'static>(
        service: RunningService<RoleClient, S>,
        changes: Option<watch::Receiver<()>>,
        prefix: String,
        index: usize,
        policies: BTreeMap<String, ToolPolicy>,
        catalog: Arc<super::discovery::Catalog>,
    ) -> Self {
        let peer = service.peer().clone();
        let worker = changes.map(|mut changes| {
            let peer = peer.clone();
            tokio::spawn(async move {
                while changes.changed().await.is_ok() {
                    // A failed refresh leaves the complete previous generation intact.
                    let _ = catalog
                        .synchronize(&prefix, index, &peer, &policies, false)
                        .await;
                }
            })
        });
        Self {
            peer,
            service: Some(Box::new(service)),
            worker,
        }
    }
    pub(super) fn peer(&self) -> &Peer<RoleClient> {
        &self.peer
    }
    pub(super) async fn close(mut self) {
        if let Some(worker) = self.worker.take() {
            worker.abort();
            let _ = worker.await;
        }
        if let Some(service) = self.service.take() {
            service.close().await;
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        if let Some(worker) = &self.worker {
            worker.abort();
        }
    }
}
