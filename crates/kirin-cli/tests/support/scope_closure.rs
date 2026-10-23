use super::*;
use futures::FutureExt;
use std::sync::atomic::{AtomicBool, Ordering};

async fn cleanup_flag(setup: &kirin_cli::SessionSetup, cleaned: Arc<AtomicBool>) {
    setup
        .scope()
        .try_effect(move |effect| async move {
            effect.defer(move || async move {
                cleaned.store(true, Ordering::SeqCst);
                Ok(())
            })?;
            Ok(())
        })
        .unwrap()
        .ready()
        .await
        .unwrap();
}

#[tokio::test]
async fn scope_closure_joins_async_setup_before_removing_registrations() {
    let host = runtime(1);
    let cleaned = Arc::new(AtomicBool::new(false));
    let release = Arc::new(Notify::new());
    let (send, receive) = tokio::sync::oneshot::channel();
    let preparation = host
        .try_prepare_session("one".into(), {
            let cleaned = cleaned.clone();
            let release = release.clone();
            move |setup| async move {
                cleanup_flag(&setup, cleaned).await;
                assert!(send.send(setup.scope().clone()).is_ok());
                release.notified().await;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    let scope = deadline(receive).await.unwrap();
    assert!(scope.dispose().now_or_never().is_none());
    assert!(!cleaned.load(Ordering::SeqCst));
    assert!(preparation.ready().now_or_never().is_none());
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Cancelled)
    ));
    release.notify_one();
    deadline(scope.dispose()).await.unwrap();
    assert!(cleaned.load(Ordering::SeqCst));
    assert!(matches!(
        deadline(preparation.ready()).await,
        Err(Error::Cancelled)
    ));
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_closure_joins_publication_commit_before_removing_registrations() {
    let host = runtime(1);
    let cleaned = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(Notify::new());
    let (release, wait) = std::sync::mpsc::channel();
    let (send, receive) = tokio::sync::oneshot::channel();
    let preparation = host
        .try_prepare_session("one".into(), {
            let cleaned = cleaned.clone();
            let entered = entered.clone();
            move |setup| async move {
                cleanup_flag(&setup, cleaned).await;
                assert!(send.send(setup.scope().clone()).is_ok());
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_commit(move || {
                        entered.notify_one();
                        wait.recv_timeout(std::time::Duration::from_secs(5))
                            .unwrap();
                        Ok(())
                    })
            }
        })
        .unwrap();
    let scope = deadline(receive).await.unwrap();
    deadline(entered.notified()).await;
    assert!(scope.dispose().now_or_never().is_none());
    assert!(!cleaned.load(Ordering::SeqCst));
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Cancelled)
    ));
    release.send(()).unwrap();
    deadline(scope.dispose()).await.unwrap();
    assert!(cleaned.load(Ordering::SeqCst));
    assert!(matches!(
        deadline(preparation.ready()).await,
        Err(Error::Cancelled)
    ));
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_closure_and_publication_races_join_once_and_preserve_replacements() {
    use std::sync::atomic::AtomicUsize;
    for _ in 0..64 {
        let host = runtime(1);
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let cleaned = Arc::new(AtomicUsize::new(0));
        let commits = Arc::new(AtomicUsize::new(0));
        let (send, receive) = tokio::sync::oneshot::channel();
        let preparation = host
            .try_prepare_session("one".into(), {
                let gate = gate.clone();
                let cleaned = cleaned.clone();
                let commits = commits.clone();
                move |setup| async move {
                    setup
                        .scope()
                        .try_effect(move |effect| async move {
                            effect.defer(move || async move {
                                cleaned.fetch_add(1, Ordering::SeqCst);
                                Ok(())
                            })?;
                            Ok(())
                        })?
                        .ready()
                        .await?;
                    assert!(send.send(setup.scope().clone()).is_ok());
                    gate.wait().await;
                    setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_commit(move || {
                            commits.fetch_add(1, Ordering::SeqCst);
                            Ok(())
                        })
                }
            })
            .unwrap();
        let scope = deadline(receive).await.unwrap();
        let closing = tokio::spawn({
            let scope = scope.clone();
            async move {
                gate.wait().await;
                scope.dispose().await
            }
        });
        let ready = deadline(preparation.ready()).await;
        assert!(ready.is_ok() || matches!(ready, Err(Error::Cancelled)));
        deadline(closing).await.unwrap().unwrap();
        assert_eq!(cleaned.load(Ordering::SeqCst), 1);
        assert!(commits.load(Ordering::SeqCst) <= 1);
        if ready.is_ok() {
            assert_eq!(commits.load(Ordering::SeqCst), 1);
        }
        assert!(matches!(
            host.invoke(input("one"), CancellationToken::new()).await,
            Err(Error::Cancelled | Error::Invalid(_))
        ));
        deadline(preparation.dispose()).await.unwrap();
        let replacement = host
            .register_session(
                "one".into(),
                Arc::new(Answer),
                Arc::new(McpTools::default()),
                None,
            )
            .unwrap();
        deadline(scope.dispose()).await.unwrap();
        assert_eq!(
            host.invoke(input("one"), CancellationToken::new())
                .await
                .unwrap()
                .output,
            "ready"
        );
        replacement.dispose().unwrap();
        host.shutdown().await.unwrap();
    }
}
