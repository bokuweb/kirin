use rmcp::{
    RoleClient,
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use tokio::sync::oneshot;

/// Retains cleanup ownership even if SDK initialization drops its transport.
pub(super) struct Tracked<T: Transport<RoleClient> + 'static> {
    inner: Option<T>,
    closed: Option<oneshot::Sender<bool>>,
}
impl<T: Transport<RoleClient> + 'static> Tracked<T> {
    pub(super) fn new(inner: T) -> (Self, oneshot::Receiver<bool>) {
        let (closed, receipt) = oneshot::channel();
        (
            Self {
                inner: Some(inner),
                closed: Some(closed),
            },
            receipt,
        )
    }
}
impl<T: Transport<RoleClient> + 'static> Transport<RoleClient> for Tracked<T> {
    type Error = T::Error;
    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.inner.as_mut().expect("owned transport").send(item)
    }
    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        self.inner
            .as_mut()
            .expect("owned transport")
            .receive()
            .await
    }
    async fn close(&mut self) -> Result<(), Self::Error> {
        let result = self.inner.as_mut().expect("owned transport").close().await;
        if let Some(closed) = self.closed.take() {
            let _ = closed.send(result.is_ok());
        }
        result
    }
}
impl<T: Transport<RoleClient> + 'static> Drop for Tracked<T> {
    fn drop(&mut self) {
        if let (Some(mut inner), Some(closed)) = (self.inner.take(), self.closed.take()) {
            tokio::spawn(async move {
                let _ = closed.send(inner.close().await.is_ok());
            });
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::Semaphore;

    pub(crate) struct Controlled {
        pub(crate) entered: Arc<Semaphore>,
        pub(crate) release: Arc<Semaphore>,
        pub(crate) fail: bool,
    }
    impl Default for Controlled {
        fn default() -> Self {
            Self {
                entered: Arc::new(Semaphore::new(0)),
                release: Arc::new(Semaphore::new(0)),
                fail: false,
            }
        }
    }
    impl Transport<RoleClient> for Controlled {
        type Error = std::io::Error;
        fn send(
            &mut self,
            _: TxJsonRpcMessage<RoleClient>,
        ) -> impl Future<Output = std::io::Result<()>> + Send + 'static {
            std::future::ready(Ok(()))
        }
        async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
            std::future::pending().await
        }
        async fn close(&mut self) -> std::io::Result<()> {
            self.entered.add_permits(1);
            self.release.acquire().await.unwrap().forget();
            if self.fail {
                Err(std::io::Error::other("close failed"))
            } else {
                Ok(())
            }
        }
    }

    #[tokio::test]
    async fn dropped_transport_retains_cleanup_ownership_until_close_finishes() {
        let transport = Controlled::default();
        let entered = transport.entered.clone();
        let release = transport.release.clone();
        let (transport, mut receipt) = Tracked::new(transport);
        drop(transport);
        entered.acquire().await.unwrap().forget();
        assert!(matches!(
            receipt.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        release.add_permits(1);
        assert_eq!(receipt.await, Ok(true));
    }

    #[tokio::test]
    async fn unsuccessful_close_never_confirms_quiescence_or_runs_twice() {
        let transport = Controlled {
            fail: true,
            ..Default::default()
        };
        let entered = transport.entered.clone();
        transport.release.add_permits(1);
        let (mut transport, receipt) = Tracked::new(transport);
        assert!(transport.close().await.is_err());
        assert_eq!(receipt.await, Ok(false));
        drop(transport);
        tokio::task::yield_now().await;
        assert_eq!(entered.available_permits(), 1);
    }
}
