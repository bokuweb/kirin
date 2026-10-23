use rmcp::{
    RoleClient,
    service::{RxJsonRpcMessage, TxJsonRpcMessage},
    transport::Transport,
};
use tokio::{runtime::Handle, sync::oneshot};

#[derive(Debug)]
pub(super) enum TransportError<E> {
    Inner(E),
    Interrupted,
}
impl<E: std::fmt::Display> std::fmt::Display for TransportError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Inner(error) => std::fmt::Display::fmt(error, f),
            Self::Interrupted => f.write_str("MCP transport cleanup interrupted"),
        }
    }
}
impl<E: std::error::Error + 'static> std::error::Error for TransportError<E> {}

/// Retains cleanup ownership even if SDK initialization drops its transport.
pub(super) struct Tracked<T: Transport<RoleClient> + 'static> {
    inner: Option<T>,
    closed: Option<oneshot::Sender<bool>>,
    closing: Option<oneshot::Receiver<Result<(), T::Error>>>,
    result: Option<bool>,
    work: Option<super::quiescence::Work>,
    executor: Handle,
}
impl<T: Transport<RoleClient> + 'static> Tracked<T> {
    #[cfg(test)]
    pub(super) fn new(inner: T) -> (Self, oneshot::Receiver<bool>) {
        Self::try_tracked(inner, None).expect("test transport has an executor")
    }
    pub(super) fn try_tracked(
        inner: T,
        tracking: Option<&super::quiescence::Quiescence>,
    ) -> kirin_core::Result<(Self, oneshot::Receiver<bool>)> {
        let executor = match tracking {
            Some(tracking) => tracking.executor().clone(),
            None => Handle::try_current().map_err(|_| {
                kirin_core::Error::Invalid("MCP transport requires a Tokio runtime".into())
            })?,
        };
        let work = tracking.map(|tracking| tracking.try_work()).transpose()?;
        let (closed, receipt) = oneshot::channel();
        Ok((
            Self {
                inner: Some(inner),
                closed: Some(closed),
                closing: None,
                result: None,
                work,
                executor,
            },
            receipt,
        ))
    }
    fn start_close(&mut self) {
        let (Some(mut inner), Some(closed)) = (self.inner.take(), self.closed.take()) else {
            return;
        };
        let work = self.work.take();
        let (result, receipt) = oneshot::channel();
        self.closing = Some(receipt);
        // Own the entire first close future. Some SDK transports move their join
        // handle out on first poll, so recreating close after cancellation loses it.
        self.executor.spawn(async move {
            let value = inner.close().await;
            drop(inner);
            if let Some(work) = work {
                work.complete(value.is_ok());
            }
            let _ = closed.send(value.is_ok());
            let _ = result.send(value);
        });
    }
}
impl<T: Transport<RoleClient> + 'static> Transport<RoleClient> for Tracked<T> {
    type Error = TransportError<T::Error>;
    fn send(
        &mut self,
        item: TxJsonRpcMessage<RoleClient>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        let sending = self.inner.as_mut().map(|inner| inner.send(item));
        async move {
            match sending {
                Some(sending) => sending.await.map_err(TransportError::Inner),
                None => Err(TransportError::Interrupted),
            }
        }
    }
    async fn receive(&mut self) -> Option<RxJsonRpcMessage<RoleClient>> {
        match self.inner.as_mut() {
            Some(inner) => inner.receive().await,
            None => None,
        }
    }
    async fn close(&mut self) -> Result<(), Self::Error> {
        if let Some(result) = self.result {
            return if result {
                Ok(())
            } else {
                Err(TransportError::Interrupted)
            };
        }
        self.start_close();
        let result = match self.closing.as_mut() {
            Some(closing) => match closing.await {
                Ok(result) => result.map_err(TransportError::Inner),
                Err(_) => Err(TransportError::Interrupted),
            },
            None => Err(TransportError::Interrupted),
        };
        self.closing = None;
        self.result = Some(result.is_ok());
        result
    }
}
impl<T: Transport<RoleClient> + 'static> Drop for Tracked<T> {
    fn drop(&mut self) {
        self.start_close();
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

    #[tokio::test]
    async fn cancelled_close_waiter_retains_the_exact_transport_cleanup() {
        let tracking = crate::quiescence::Quiescence::try_new().unwrap();
        let inner = Controlled::default();
        let entered = inner.entered.clone();
        let release = inner.release.clone();
        let (mut transport, receipt) = Tracked::try_tracked(inner, Some(&tracking)).unwrap();
        let mut closing = Box::pin(transport.close());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut closing)
                .await
                .is_err()
        );
        entered.acquire().await.unwrap().forget();
        drop(closing);
        drop(transport);
        let mut waiting = Box::pin(tracking.wait());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut waiting)
                .await
                .is_err()
        );
        drop(waiting);
        release.add_permits(1);
        tokio::time::timeout(std::time::Duration::from_secs(1), tracking.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(receipt.await, Ok(true));
        assert_eq!(entered.available_permits(), 0);
    }

    #[test]
    fn interrupted_cleanup_can_be_joined_repeatedly_without_repolling_a_closed_receiver() {
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut transport, tracking) = executor.block_on(async {
            let tracking = crate::quiescence::Quiescence::try_new().unwrap();
            let (mut transport, _) =
                Tracked::try_tracked(Controlled::default(), Some(&tracking)).unwrap();
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(10), transport.close())
                    .await
                    .is_err()
            );
            (transport, tracking)
        });
        drop(executor);
        let replacement = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        replacement.block_on(async {
            for _ in 0..2 {
                assert!(transport.close().await.is_err());
                assert!(matches!(
                    tracking.wait().await,
                    Err(kirin_core::Error::Integrity)
                ));
            }
        });
    }

    #[tokio::test]
    async fn failed_cleanup_still_joins_other_transports_and_remains_failed() {
        let tracking = crate::quiescence::Quiescence::try_new().unwrap();
        let bad = Controlled {
            fail: true,
            ..Default::default()
        };
        bad.release.add_permits(1);
        let (mut bad, failed) = Tracked::try_tracked(bad, Some(&tracking)).unwrap();
        let good = Controlled::default();
        let entered = good.entered.clone();
        let release = good.release.clone();
        let (good, complete) = Tracked::try_tracked(good, Some(&tracking)).unwrap();
        drop(good);
        assert!(bad.close().await.is_err());
        assert_eq!(failed.await, Ok(false));
        entered.acquire().await.unwrap().forget();
        let mut waiting = Box::pin(tracking.wait());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut waiting)
                .await
                .is_err()
        );
        release.add_permits(1);
        assert!(matches!(waiting.await, Err(kirin_core::Error::Integrity)));
        assert_eq!(complete.await, Ok(true));
        assert!(matches!(
            tracking.wait().await,
            Err(kirin_core::Error::Integrity)
        ));
    }

    #[test]
    fn captured_executor_owns_cleanup_even_without_an_entered_runtime() {
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (transport, tracking) = {
            let _entered = executor.enter();
            let tracking = crate::quiescence::Quiescence::try_new().unwrap();
            let (transport, _) =
                Tracked::try_tracked(Controlled::default(), Some(&tracking)).unwrap();
            (transport, tracking)
        };
        drop(transport); // Spawn on the captured executor, with no runtime entered here.
        drop(executor); // Cleanup was never polled; it must not look successful.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                assert!(matches!(
                    tracking.wait().await,
                    Err(kirin_core::Error::Integrity)
                ));
            });
    }
}
