use super::*;
use futures::FutureExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn commit_is_unpublished_reentrant_and_runs_exactly_once() {
    let host = runtime(1);
    let entered = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let (release, wait) = std::sync::mpsc::channel();
    let preparation = host
        .try_prepare_session("one".into(), {
            let host = host.clone();
            let entered = entered.clone();
            let calls = calls.clone();
            move |setup| async move {
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_commit(move || {
                        // Reentry would deadlock if the host lock covered user code.
                        assert!(!host.cancel("one".into())?);
                        calls.fetch_add(1, Ordering::SeqCst);
                        entered.notify_one();
                        wait.recv_timeout(std::time::Duration::from_secs(5))
                            .unwrap();
                        Ok(())
                    })
            }
        })
        .unwrap();
    deadline(entered.notified()).await;
    assert!(preparation.ready().now_or_never().is_none());
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    release.send(()).unwrap();
    deadline(preparation.ready()).await.unwrap();
    preparation.ready().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        host.invoke(input("one"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn commit_error_and_panic_join_reverse_rollback_before_reporting_failure() {
    for panic in [false, true] {
        let host = runtime(1);
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let log = Arc::new(Mutex::new(vec![]));
        let preparation = host
            .try_prepare_session("one".into(), {
                let entered = entered.clone();
                let release = release.clone();
                let log = log.clone();
                move |setup| async move {
                    setup
                        .scope()
                        .try_effect(move |effect| async move {
                            for number in 0..3 {
                                let log = log.clone();
                                let entered = entered.clone();
                                let release = release.clone();
                                effect.defer(move || async move {
                                    if number == 2 {
                                        entered.notify_one();
                                        deadline(release.notified()).await;
                                    }
                                    log.lock().unwrap().push(number);
                                    Ok(())
                                })?;
                            }
                            Ok(())
                        })?
                        .ready()
                        .await?;
                    setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_commit(move || {
                            if panic {
                                panic!("publication commit panic");
                            }
                            Err(Error::Adapter("publication commit rejected".into()))
                        })
                }
            })
            .unwrap();
        deadline(entered.notified()).await;
        assert!(preparation.ready().now_or_never().is_none());
        assert!(matches!(
            host.try_prepare_session("one".into(), |_| async { panic!("reserved slot") }),
            Err(Error::Conflict)
        ));
        assert!(matches!(
            host.invoke(input("one"), CancellationToken::new()).await,
            Err(Error::Cancelled)
        ));
        release.notify_one();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Integrity)
        ));
        assert_eq!(*log.lock().unwrap(), vec![2, 1, 0]);
        preparation.dispose().await.unwrap();
        let next = host
            .register_session(
                "one".into(),
                Arc::new(Answer),
                Arc::new(McpTools::default()),
                None,
            )
            .unwrap();
        next.dispose().unwrap();
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn cancellation_before_commit_skips_it() {
    let host = runtime(1);
    let entered = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let preparation = host
        .try_prepare_session("one".into(), {
            let entered = entered.clone();
            let calls = calls.clone();
            move |setup| async move {
                let prepared = setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_commit(move || {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })?;
                entered.notify_one();
                setup.cancellation().cancelled().await;
                Ok(prepared)
            }
        })
        .unwrap();
    deadline(entered.notified()).await;
    preparation.dispose().await.unwrap();
    assert!(matches!(preparation.ready().await, Err(Error::Cancelled)));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    host.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_during_commit_joins_it_and_prevents_late_publication() {
    let host = runtime(1);
    let entered = Arc::new(Notify::new());
    let cleaned = Arc::new(AtomicUsize::new(0));
    let (release, wait) = std::sync::mpsc::channel();
    let preparation = host
        .try_prepare_session("one".into(), {
            let entered = entered.clone();
            let cleaned = cleaned.clone();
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
    deadline(entered.notified()).await;
    let shutdown = host.shutdown();
    tokio::pin!(shutdown);
    // Poll shutdown through closing admission, leaving it waiting on the commit.
    assert!(shutdown.as_mut().now_or_never().is_none());
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Cancelled)
    ));
    assert_eq!(cleaned.load(Ordering::SeqCst), 0);
    release.send(()).unwrap();
    deadline(shutdown).await.unwrap();
    assert!(matches!(preparation.ready().await, Err(Error::Cancelled)));
    preparation.dispose().await.unwrap();
    assert_eq!(cleaned.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn duplicate_commit_is_rejected_without_running_either_callback() {
    let host = runtime(1);
    let calls = Arc::new(AtomicUsize::new(0));
    let preparation = host
        .try_prepare_session("one".into(), {
            let calls = calls.clone();
            move |setup| async move {
                let first = calls.clone();
                setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_commit(move || {
                        first.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })?
                    .try_with_commit(move || {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
            }
        })
        .unwrap();
    assert!(matches!(preparation.ready().await, Err(Error::Integrity)));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

struct MutableInstructions(Arc<AtomicBool>);
#[async_trait]
impl Toolbox for MutableInstructions {
    fn instructions(&self) -> Result<String> {
        Ok(if self.0.load(Ordering::SeqCst) {
            "x".repeat(200_001)
        } else {
            String::new()
        })
    }
    async fn catalog(&self) -> Result<Vec<ToolSpec>> {
        Ok(vec![])
    }
    async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
        panic!("invalid tool published")
    }
}

#[tokio::test]
async fn adapter_changes_during_commit_are_revalidated_before_publication() {
    let host = runtime(1);
    let changed = Arc::new(AtomicBool::new(false));
    let preparation = host
        .try_prepare_session("one".into(), {
            let changed = changed.clone();
            move |setup| async move {
                setup
                    .try_adapters(
                        Arc::new(Answer),
                        Arc::new(MutableInstructions(changed.clone())),
                        None,
                    )?
                    .try_with_commit(move || {
                        changed.store(true, Ordering::SeqCst);
                        Ok(())
                    })
            }
        })
        .unwrap();
    assert!(matches!(preparation.ready().await, Err(Error::Integrity)));
    assert!(changed.load(Ordering::SeqCst));
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}
