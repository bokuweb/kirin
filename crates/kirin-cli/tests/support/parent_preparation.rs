use super::*;
use kirin_runtime::{RuntimeScope, ScopedRuntime};
use std::sync::atomic::{AtomicBool, Ordering};

fn parent(capacity: usize) -> RuntimeScope {
    ScopedRuntime::try_new(4, 0)
        .unwrap()
        .try_scope(Default::default(), capacity)
        .unwrap()
}

#[tokio::test]
async fn parent_close_cancels_setup_and_joins_rollback_without_closing_siblings() {
    let host = runtime(2);
    let parent = parent(1);
    let release = Arc::new(Notify::new());
    let (send, receive) = tokio::sync::oneshot::channel();
    let cleaned = Arc::new(AtomicBool::new(false));
    let preparation = host
        .try_prepare_session_in(&parent, "one".into(), {
            let release = release.clone();
            let cleaned = cleaned.clone();
            move |setup| async move {
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            cleaned.store(true, Ordering::SeqCst);
                            Ok(())
                        })
                    })?
                    .ready()
                    .await?;
                send.send(setup.cancellation().clone()).unwrap();
                release.notified().await;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    let sibling = host
        .try_prepare_session("two".into(), |setup| async move {
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    deadline(sibling.ready()).await.unwrap();
    let cancel = deadline(receive).await.unwrap();
    let closing = tokio::spawn({
        let parent = parent.clone();
        async move { parent.dispose().await }
    });
    deadline(cancel.cancelled()).await;
    assert!(!closing.is_finished());
    assert!(!cleaned.load(Ordering::SeqCst));
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Cancelled | Error::Invalid(_))
    ));
    assert_eq!(
        host.invoke(input("two"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    release.notify_one();
    deadline(closing).await.unwrap().unwrap();
    assert!(cleaned.load(Ordering::SeqCst));
    assert!(matches!(preparation.ready().await, Err(Error::Cancelled)));
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn parent_admission_is_bounded_and_rejections_release_the_host_slot() {
    let host = runtime(2);
    let parent = parent(1);
    let prepare = |name: &str| {
        host.try_prepare_session_in(&parent, name.into(), |setup| async move {
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
    };
    let one = prepare("one").unwrap();
    deadline(one.ready()).await.unwrap();
    assert!(matches!(prepare("two"), Err(Error::Invalid(_))));
    assert!(matches!(prepare("one"), Err(Error::Conflict)));
    deadline(one.dispose()).await.unwrap();
    let two = prepare("two").unwrap();
    deadline(two.ready()).await.unwrap();
    deadline(one.dispose()).await.unwrap();
    assert_eq!(
        host.invoke(input("two"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    deadline(parent.dispose()).await.unwrap();
    assert!(matches!(prepare("three"), Err(Error::Cancelled)));
    let replacement = host
        .try_prepare_session("three".into(), |setup| async move {
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    deadline(replacement.ready()).await.unwrap();
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn parent_drop_and_final_preparation_drop_both_request_cleanup() {
    for drop_parent in [true, false] {
        let host = runtime(1);
        let parent = parent(1);
        let cleaned = Arc::new(Notify::new());
        let preparation = host
            .try_prepare_session_in(&parent, "one".into(), {
                let cleaned = cleaned.clone();
                move |setup| async move {
                    setup
                        .scope()
                        .try_effect(move |effect| async move {
                            effect.defer(move || async move {
                                cleaned.notify_one();
                                Ok(())
                            })
                        })?
                        .ready()
                        .await?;
                    setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
                }
            })
            .unwrap();
        deadline(preparation.ready()).await.unwrap();
        if drop_parent {
            drop(parent);
            deadline(cleaned.notified()).await;
            deadline(preparation.dispose()).await.unwrap();
        } else {
            drop(preparation);
            deadline(cleaned.notified()).await;
            deadline(parent.dispose()).await.unwrap();
        }
        host.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn cleanup_failure_is_sticky_for_parent_and_does_not_strand_capacity() {
    let host = runtime(1);
    let parent = parent(1);
    let preparation = host
        .try_prepare_session_in(&parent, "one".into(), |setup| async move {
            setup
                .scope()
                .try_effect(|effect| async move {
                    effect.defer(|| async { Err(Error::Adapter("cleanup failed".into())) })
                })?
                .ready()
                .await?;
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        })
        .unwrap();
    deadline(preparation.ready()).await.unwrap();
    for _ in 0..2 {
        assert!(matches!(
            deadline(preparation.dispose()).await,
            Err(Error::Integrity)
        ));
    }
    // A failed session has still released the parent's one ownership slot.
    parent
        .try_effect(|_| async { Ok(()) })
        .unwrap()
        .dispose()
        .await
        .unwrap();
    for _ in 0..2 {
        assert!(matches!(
            deadline(parent.dispose()).await,
            Err(Error::Integrity)
        ));
    }
    assert!(matches!(host.shutdown().await, Err(Error::Integrity)));
}
