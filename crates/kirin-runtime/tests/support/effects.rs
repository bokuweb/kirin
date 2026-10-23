use super::*;
use std::sync::Mutex;
use tokio::sync::oneshot;
use tokio::time::{Duration, timeout};

#[path = "effects_reference.rs"]
mod reference;
#[path = "effects_state_machine.rs"]
mod state_machine;

#[test]
fn effect_admission_requires_an_executor_before_invoking_setup() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let scope = runtime.try_scope(layer("owner"), 1).unwrap();
    assert!(matches!(
        scope.try_effect(|_| async { panic!("rejected setup ran") }),
        Err(Error::Invalid(_))
    ));
    scope
        .register_resource("docs", Arc::new(Provider("first")))
        .unwrap();
}

#[tokio::test]
async fn setup_and_cleanup_can_reenter_owner_close_without_holding_internal_locks() {
    use std::{future::Future, task::Context};
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let scope = runtime.try_scope(layer("owner"), 2).unwrap();
    let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let effect = scope
        .try_effect({
            let owner = scope.clone();
            let completed = completed.clone();
            move |setup| {
                let mut close = Box::pin(owner.dispose());
                assert!(
                    close
                        .as_mut()
                        .poll(&mut Context::from_waker(futures::task::noop_waker_ref()))
                        .is_pending()
                );
                drop(close);
                setup
                    .defer(move || async move {
                        assert!(matches!(
                            owner.try_effect(|_| async { panic!("closed owner admitted setup") }),
                            Err(Error::Cancelled)
                        ));
                        assert!(futures::poll!(Box::pin(owner.dispose())).is_pending());
                        completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(())
                    })
                    .unwrap();
                async { Ok(()) }
            }
        })
        .unwrap();
    effect.ready().await.unwrap();
    timeout(Duration::from_secs(5), scope.dispose())
        .await
        .unwrap()
        .unwrap();
    effect.dispose().await.unwrap();
    assert_eq!(completed.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn ready_effects_begin_in_reverse_order_and_each_cleanup_chain_is_sequential() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let scope = runtime.try_scope(layer("owner"), 2).unwrap();
    let events = Arc::new(Mutex::new(vec![]));
    let first = scope
        .try_effect({
            let events = events.clone();
            move |setup| async move {
                setup.defer(move || async move {
                    events.lock().unwrap().push("first");
                    Ok(())
                })
            }
        })
        .unwrap();
    first.ready().await.unwrap();
    let (release, gate) = oneshot::channel();
    let (entered, started) = oneshot::channel();
    let second = scope
        .try_effect({
            let events = events.clone();
            move |setup| async move {
                setup.defer({
                    let events = events.clone();
                    move || async move {
                        events.lock().unwrap().push("older");
                        Ok(())
                    }
                })?;
                setup.defer(move || async move {
                    events.lock().unwrap().push("newer-start");
                    let _ = entered.send(());
                    gate.await.map_err(|_| Error::Integrity)?;
                    events.lock().unwrap().push("newer-end");
                    Ok(())
                })
            }
        })
        .unwrap();
    second.ready().await.unwrap();
    let closing = tokio::spawn({
        let scope = scope.clone();
        async move { scope.dispose().await }
    });
    timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["newer-start", "first"]);
    assert!(!closing.is_finished());
    release.send(()).unwrap();
    closing.await.unwrap().unwrap();
    second.dispose().await.unwrap();
    first.dispose().await.unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        vec!["newer-start", "first", "newer-end", "older"]
    );
}

#[tokio::test]
async fn descendant_effect_joins_setup_and_cleanup_after_both_waiters_are_cancelled() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let parent = runtime.try_scope(layer("owner"), 1).unwrap();
    let child = parent.try_child(layer("child"), 1).unwrap();
    let (setup_release, setup_gate) = oneshot::channel();
    let (cleanup_release, cleanup_gate) = oneshot::channel();
    let (entered, started) = oneshot::channel();
    let effect = child
        .try_effect(move |setup| async move {
            setup_gate.await.map_err(|_| Error::Integrity)?;
            setup.defer(move || async move {
                let _ = entered.send(());
                cleanup_gate.await.map_err(|_| Error::Integrity)
            })
        })
        .unwrap();
    let mut individual = tokio::spawn({
        let effect = effect.clone();
        async move { effect.dispose().await }
    });
    assert!(
        timeout(Duration::from_millis(20), &mut individual)
            .await
            .is_err()
    );
    let mut ancestor = tokio::spawn({
        let parent = parent.clone();
        async move { parent.dispose().await }
    });
    assert!(
        timeout(Duration::from_millis(20), &mut ancestor)
            .await
            .is_err()
    );
    individual.abort();
    ancestor.abort();
    assert!(individual.await.unwrap_err().is_cancelled());
    assert!(ancestor.await.unwrap_err().is_cancelled());
    setup_release.send(()).unwrap();
    timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    let mut joined = tokio::spawn({
        let parent = parent.clone();
        async move { parent.dispose().await }
    });
    assert!(
        timeout(Duration::from_millis(20), &mut joined)
            .await
            .is_err()
    );
    cleanup_release.send(()).unwrap();
    timeout(Duration::from_secs(5), joined)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    effect.ready().await.unwrap();
    effect.dispose().await.unwrap();
    child.dispose().await.unwrap();
    assert!(matches!(
        child.try_effect(|_| async { Ok(()) }),
        Err(Error::Cancelled)
    ));
}

#[tokio::test]
async fn failed_setup_rolls_back_collected_cleanup_and_records_the_owner_failure() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let scope = runtime.try_scope(layer("owner"), 1).unwrap();
    let events = Arc::new(Mutex::new(vec![]));
    let effect = scope
        .try_effect({
            let events = events.clone();
            move |setup| async move {
                setup.defer({
                    let events = events.clone();
                    move || async move {
                        events.lock().unwrap().push("first");
                        Ok(())
                    }
                })?;
                setup.defer(move || async move {
                    events.lock().unwrap().push("second");
                    Err(Error::Integrity)
                })?;
                Err(Error::Invalid("setup failure".into()))
            }
        })
        .unwrap();
    assert!(matches!(effect.ready().await, Err(Error::Integrity)));
    assert!(matches!(effect.dispose().await, Err(Error::Integrity)));
    assert_eq!(*events.lock().unwrap(), vec!["second", "first"]);
    // Failed cleanup releases its exact budget but its owner remembers failure.
    scope
        .register_resource("docs", Arc::new(Provider("first")))
        .unwrap();
    assert!(matches!(scope.dispose().await, Err(Error::Integrity)));
}

#[tokio::test]
async fn panicking_setup_and_cleanup_cannot_strand_other_callbacks_or_ancestor_joins() {
    for failure in 0..5 {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let parent = runtime.try_scope(layer("parent"), 1).unwrap();
        let child = parent.try_child(layer("child"), 1).unwrap();
        let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let effect = child
            .try_effect({
                let completed = completed.clone();
                move |setup| {
                    setup
                        .defer(move || async move {
                            completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            Ok(())
                        })
                        .unwrap();
                    if failure == 0 {
                        panic!("factory panic");
                    }
                    async move {
                        if failure == 1 {
                            panic!("setup future panic");
                        }
                        setup.defer(move || {
                            if failure == 2 {
                                panic!("cleanup factory panic");
                            }
                            async move {
                                if failure == 3 {
                                    panic!("cleanup future panic");
                                }
                                Err(Error::Integrity)
                            }
                        })
                    }
                }
            })
            .unwrap();
        assert_eq!(effect.ready().await.is_ok(), failure >= 2);
        assert!(matches!(
            timeout(Duration::from_secs(5), parent.dispose())
                .await
                .unwrap(),
            Err(Error::Integrity)
        ));
        assert!(matches!(effect.dispose().await, Err(Error::Integrity)));
        assert_eq!(completed.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(parent.dispose().await, Err(Error::Integrity)));
    }
}

#[tokio::test]
async fn cleanup_collection_is_bounded_and_retained_setup_authority_cannot_register_late() {
    let runtime = ScopedRuntime::try_new(1, 0).unwrap();
    let scope = runtime.try_scope(layer("owner"), 1).unwrap();
    let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (send, receive) = oneshot::channel();
    let effect = scope
        .try_effect({
            let completed = completed.clone();
            move |setup| async move {
                for _ in 0..256 {
                    setup.defer({
                        let completed = completed.clone();
                        move || async move {
                            completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            Ok(())
                        }
                    })?;
                }
                assert!(matches!(
                    setup.defer(|| async { panic!("over-budget cleanup ran") }),
                    Err(Error::Invalid(_))
                ));
                send.send(setup).ok();
                Ok(())
            }
        })
        .unwrap();
    effect.ready().await.unwrap();
    let retained = receive.await.unwrap();
    assert!(matches!(
        retained.defer(|| async { panic!("late cleanup ran") }),
        Err(Error::Cancelled)
    ));
    drop(effect);
    assert!(matches!(
        scope.try_effect(|_| async { panic!("over-budget setup ran") }),
        Err(Error::Invalid(_))
    ));
    // Final drop outside any entered Tokio context still uses the admitted executor.
    std::thread::spawn(move || drop(scope)).join().unwrap();
    assert_eq!(completed.load(std::sync::atomic::Ordering::SeqCst), 256);
    assert!(matches!(
        retained.defer(|| async { Ok(()) }),
        Err(Error::Cancelled)
    ));
}

#[test]
fn executor_shutdown_releases_waiters_with_failure_instead_of_success_or_a_hang() {
    for (during_setup, current_thread) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        // A current-thread executor never polls the detached worker before the
        // initial block_on returns, exercising cancellation before its first poll.
        let executor = if current_thread {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
        } else {
            tokio::runtime::Runtime::new().unwrap()
        };
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let scope = runtime.try_scope(layer("owner"), 1).unwrap();
        let effect = executor.block_on(async {
            let effect = scope
                .try_effect(move |setup| async move {
                    if during_setup {
                        std::future::pending::<()>().await;
                    }
                    setup.defer(|| async { std::future::pending::<Result<()>>().await })
                })
                .unwrap();
            if !during_setup {
                effect.ready().await.unwrap();
                let waiting = effect.dispose();
                tokio::pin!(waiting);
                assert!(futures::poll!(waiting).is_pending());
            }
            effect
        });
        drop(executor);
        let replacement = tokio::runtime::Runtime::new().unwrap();
        replacement.block_on(async {
            assert!(matches!(
                timeout(Duration::from_secs(5), effect.dispose())
                    .await
                    .unwrap(),
                Err(Error::Integrity)
            ));
            assert!(matches!(scope.dispose().await, Err(Error::Integrity)));
        });
    }
}

#[tokio::test]
async fn effect_admission_racing_ancestor_close_never_escapes_or_runs_rejected_setup() {
    for _ in 0..64 {
        let runtime = ScopedRuntime::try_new(1, 0).unwrap();
        let root = runtime.try_scope(layer("root"), 1).unwrap();
        let child = root.try_child(layer("child"), 1).unwrap();
        let setup_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cleanup_count = setup_count.clone();
        let gate = std::sync::Barrier::new(2);
        let executor = tokio::runtime::Handle::current();
        let admitted = std::thread::scope(|threads| {
            let registering = threads.spawn(|| {
                let _entered = executor.enter();
                gate.wait();
                child.try_effect(move |setup| async move {
                    setup_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    setup.defer(move || async move {
                        setup_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(())
                    })
                })
            });
            let closing = threads.spawn(|| {
                gate.wait();
                executor.block_on(root.dispose())
            });
            let result = registering.join().unwrap();
            closing.join().unwrap().unwrap();
            result
        });
        match admitted {
            Ok(effect) => {
                effect.dispose().await.unwrap();
                assert_eq!(cleanup_count.load(std::sync::atomic::Ordering::SeqCst), 2);
            }
            Err(error) => {
                assert!(matches!(error, Error::Cancelled));
                assert_eq!(cleanup_count.load(std::sync::atomic::Ordering::SeqCst), 0);
            }
        }
    }
}
