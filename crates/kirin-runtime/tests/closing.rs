use futures::FutureExt;
use kirin_core::{Error, Result};
use kirin_runtime::*;
use kirin_skills::SkillLayer;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;

async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("close deadline")
}
fn owner(capacity: usize) -> (ScopedRuntime, RuntimeScope) {
    let runtime = ScopedRuntime::try_new(4, 0).unwrap();
    let owner = runtime.try_scope(SkillLayer::default(), capacity).unwrap();
    (runtime, owner)
}

#[tokio::test]
async fn before_close_retains_registrations_and_ancestor_join_across_cancelled_waiters() {
    let (runtime, parent) = owner(4);
    let child = parent.try_child(SkillLayer::default(), 4).unwrap();
    let registry = runtime.try_registry::<String>(4).unwrap();
    let view = registry.view(&child).unwrap();
    child
        .register_value(&registry, "live", Arc::new("provider".into()))
        .unwrap();
    let release = Arc::new(Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    child
        .try_before_close({
            let child = child.clone();
            let release = release.clone();
            let calls = calls.clone();
            move || {
                // Host code may reenter outside the owner lock. Admission is closed.
                assert!(matches!(
                    child.try_child(SkillLayer::default(), 1),
                    Err(Error::Cancelled)
                ));
                calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    release.notified().await;
                    Ok(())
                }
            }
        })
        .unwrap();
    assert!(child.dispose().now_or_never().is_none());
    assert!(!view.snapshot().unwrap().is_empty());
    assert!(parent.dispose().now_or_never().is_none());
    assert!(!view.snapshot().unwrap().is_empty());
    release.notify_one();
    deadline(parent.dispose()).await.unwrap();
    child.dispose().await.unwrap();
    assert!(view.snapshot().unwrap().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failing_and_panicking_hooks_continue_in_registration_order_and_always_remove_values() {
    for mode in 0..3 {
        let (runtime, scope) = owner(4);
        let registry = runtime.try_registry::<String>(4).unwrap();
        let view = registry.view(&scope).unwrap();
        scope
            .register_value(&registry, "live", Arc::new("provider".into()))
            .unwrap();
        let log = Arc::new(Mutex::new(vec![]));
        for number in 0..2 {
            scope
                .try_before_close({
                    let log = log.clone();
                    move || {
                        log.lock().unwrap().push(number);
                        if number == 0 && mode == 0 {
                            panic!("hook factory");
                        }
                        async move {
                            if number == 0 {
                                if mode == 1 {
                                    panic!("hook future");
                                }
                                return Err(Error::Adapter("hook failure".into()));
                            }
                            Ok(())
                        }
                    }
                })
                .unwrap();
        }
        assert!(matches!(
            deadline(scope.dispose()).await,
            Err(Error::Integrity)
        ));
        assert!(matches!(scope.dispose().await, Err(Error::Integrity)));
        assert_eq!(*log.lock().unwrap(), vec![0, 1]);
        assert!(view.snapshot().unwrap().is_empty());
    }
}

#[test]
fn before_close_is_checked_bounded_and_requires_an_executor() {
    let (_, scope) = owner(1);
    assert!(matches!(
        scope.try_before_close(|| async { Ok(()) }),
        Err(Error::Invalid(_))
    ));
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        scope.try_before_close(|| async { Ok(()) }).unwrap();
        assert!(matches!(
            scope.try_before_close(|| async { Ok(()) }),
            Err(Error::Invalid(_))
        ));
        scope.dispose().await.unwrap();
        assert!(matches!(
            scope.try_before_close(|| async { Ok(()) }),
            Err(Error::Cancelled)
        ));
    });
}

#[tokio::test]
async fn final_owner_drop_retains_records_until_its_hook_finishes() {
    let (runtime, scope) = owner(2);
    let registry = runtime.try_registry::<String>(2).unwrap();
    let view = registry.view(&scope).unwrap();
    scope
        .register_value(&registry, "live", Arc::new("provider".into()))
        .unwrap();
    let release = Arc::new(Notify::new());
    scope
        .try_before_close({
            let release = release.clone();
            move || async move {
                release.notified().await;
                Ok(())
            }
        })
        .unwrap();
    drop(scope);
    assert!(!view.snapshot().unwrap().is_empty());
    release.notify_one();
    deadline(async {
        while !view.snapshot().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

#[test]
fn interrupted_hook_records_failure_and_releases_remaining_registrations() {
    let (runtime, scope) = owner(2);
    let registry = runtime.try_registry::<String>(2).unwrap();
    let view = registry.view(&scope).unwrap();
    scope
        .register_value(&registry, "live", Arc::new("provider".into()))
        .unwrap();
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        scope
            .try_before_close(std::future::pending::<Result<()>>)
            .unwrap();
        assert!(scope.dispose().now_or_never().is_none());
        assert!(!view.snapshot().unwrap().is_empty());
    });
    drop(executor);
    assert!(view.snapshot().unwrap().is_empty());
    let next = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert!(matches!(
        next.block_on(scope.dispose()),
        Err(Error::Integrity)
    ));
}

#[tokio::test]
async fn completed_hook_future_drop_panic_does_not_skip_remaining_hooks() {
    struct DropPanic(bool);
    impl std::future::Future for DropPanic {
        type Output = Result<()>;
        fn poll(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Self::Output> {
            if self.0 {
                self.0 = false;
                cx.waker().wake_by_ref();
                return std::task::Poll::Pending;
            }
            std::task::Poll::Ready(Ok(()))
        }
    }
    impl Drop for DropPanic {
        fn drop(&mut self) {
            panic!("completed hook destruction");
        }
    }
    for pending in [false, true] {
        let (runtime, scope) = owner(4);
        let registry = runtime.try_registry::<String>(4).unwrap();
        let view = registry.view(&scope).unwrap();
        scope
            .register_value(&registry, "live", Arc::new("provider".into()))
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        scope.try_before_close(move || DropPanic(pending)).unwrap();
        scope
            .try_before_close({
                let calls = calls.clone();
                move || async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            })
            .unwrap();
        assert!(matches!(
            deadline(scope.dispose()).await,
            Err(Error::Integrity)
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(view.snapshot().unwrap().is_empty());
    }
}
