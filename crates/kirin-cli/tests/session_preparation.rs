use async_trait::async_trait;
use kirin_cli::{HostData, InvocationData, Runtime};
use kirin_core::*;
use kirin_mcp::McpTools;
use kirin_store::MemoryStore;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[path = "support/parent_preparation.rs"]
mod parent_preparation;
#[path = "support/preparation_commit.rs"]
mod preparation_commit;
#[path = "support/scope_closure.rs"]
mod scope_closure;

async fn deadline<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(5), future)
        .await
        .expect("preparation deadline")
}

fn runtime(capacity: usize) -> Runtime {
    Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        Arc::new(MemoryStore::default()),
        capacity,
    )
    .unwrap()
}
fn input(session: &str) -> InvocationData {
    InvocationData {
        session: session.into(),
        prompt: Some("hello".into()),
        ..Default::default()
    }
}
struct Answer;
#[async_trait]
impl Model for Answer {
    async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
        ModelResponse::try_new(ModelResponseData {
            text: "ready".into(),
            ..Default::default()
        })
    }
}

#[tokio::test]
async fn setup_is_unpublished_and_reserves_its_exact_slot() {
    let host = runtime(1);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let preparation = host
        .try_prepare_session("one".into(), {
            let entered = entered.clone();
            let release = release.clone();
            move |setup| async move {
                entered.notify_one();
                deadline(release.notified()).await;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    deadline(entered.notified()).await;
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        host.register_session(
            "one".into(),
            Arc::new(Answer),
            Arc::new(McpTools::default()),
            None
        ),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        host.register_session(
            "two".into(),
            Arc::new(Answer),
            Arc::new(McpTools::default()),
            None
        ),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        host.try_prepare_session("one".into(), |_| async { panic!("duplicate setup ran") }),
        Err(Error::Conflict)
    ));
    release.notify_one();
    preparation.ready().await.unwrap();
    assert_eq!(
        host.invoke(input("one"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    preparation.dispose().await.unwrap();
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn rejected_setup_rolls_back_in_reverse_order_before_ready_fails() {
    let host = runtime(1);
    let log = Arc::new(Mutex::new(vec![]));
    let preparation = host
        .try_prepare_session("one".into(), {
            let log = log.clone();
            move |setup| async move {
                let effect = setup.scope().try_effect(move |effect| async move {
                    for number in 0..3 {
                        let log = log.clone();
                        effect.defer(move || async move {
                            log.lock().unwrap().push(number);
                            Ok(())
                        })?;
                    }
                    Ok(())
                })?;
                effect.ready().await?;
                Err(Error::Adapter("setup rejected".into()))
            }
        })
        .unwrap();
    assert!(matches!(preparation.ready().await, Err(Error::Integrity)));
    assert_eq!(*log.lock().unwrap(), vec![2, 1, 0]);
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Invalid(_))
    ));
    // Failed preparation releases its slot and does not poison host shutdown.
    let next = host
        .register_session(
            "one".into(),
            Arc::new(Answer),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    assert!(next.dispose().unwrap());
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_cancels_setup_and_joins_rollback_without_late_publication() {
    let host = runtime(1);
    let rollback = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let entered = Arc::new(Notify::new());
    let preparation = host
        .try_prepare_session("one".into(), {
            let rollback = rollback.clone();
            let release = release.clone();
            let entered = entered.clone();
            move |setup| async move {
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            rollback.notify_one();
                            deadline(release.notified()).await;
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                entered.notify_one();
                setup.cancellation().cancelled().await;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    deadline(entered.notified()).await;
    let shutdown = tokio::spawn({
        let host = host.clone();
        async move { host.shutdown().await }
    });
    deadline(rollback.notified()).await;
    assert!(!shutdown.is_finished());
    release.notify_one();
    shutdown.await.unwrap().unwrap();
    assert!(matches!(preparation.ready().await, Err(Error::Cancelled)));
    preparation.dispose().await.unwrap();
}

#[tokio::test]
async fn final_handle_drop_cleans_up_and_stale_handles_cannot_remove_replacement() {
    let host = runtime(1);
    let cleaned = Arc::new(Notify::new());
    let preparation = host
        .try_prepare_session("one".into(), {
            let cleaned = cleaned.clone();
            move |setup| async move {
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            cleaned.notify_one();
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    preparation.ready().await.unwrap();
    let stale = preparation.clone();
    preparation.dispose().await.unwrap();
    deadline(cleaned.notified()).await;
    let next = host
        .register_session(
            "one".into(),
            Arc::new(Answer),
            Arc::new(McpTools::default()),
            None,
        )
        .unwrap();
    stale.dispose().await.unwrap();
    drop(preparation);
    drop(stale);
    assert_eq!(
        host.invoke(input("one"), CancellationToken::new())
            .await
            .unwrap()
            .output,
        "ready"
    );
    next.dispose().unwrap();
    let dropped = Arc::new(Notify::new());
    let lifecycle = host
        .try_prepare_session("two".into(), {
            let dropped = dropped.clone();
            move |setup| async move {
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            dropped.notify_one();
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    lifecycle.ready().await.unwrap();
    drop(lifecycle);
    deadline(dropped.notified()).await;
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn prepared_adapters_cannot_cross_preparation_boundaries_in_the_same_host() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let host = runtime(2);
    let calls = Arc::new(AtomicUsize::new(0));
    let (send, receive) = tokio::sync::oneshot::channel();
    let first = host
        .try_prepare_session("one".into(), {
            let calls = calls.clone();
            move |setup| async move {
                let prepared = setup
                    .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                    .try_with_commit(move || {
                        calls.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })?;
                assert!(send.send(prepared).is_ok());
                setup.cancellation().cancelled().await;
                Err(Error::Cancelled)
            }
        })
        .unwrap();
    let prepared = receive.await.unwrap();
    let second = host
        .try_prepare_session("two".into(), move |_| async move { Ok(prepared) })
        .unwrap();
    let result = second.ready().await;
    second.dispose().await.unwrap();
    first.dispose().await.unwrap();
    host.shutdown().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        matches!(result, Err(Error::Integrity)),
        "foreign preparation published: {result:?}"
    );
}

#[tokio::test]
async fn cancelled_disposal_waiter_cannot_strand_cleanup_or_hide_its_failure() {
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
                        let last = log.clone();
                        effect.defer(move || async move {
                            last.lock().unwrap().push("last");
                            Ok(())
                        })?;
                        effect.defer(|| async { panic!("cleanup panic") })?;
                        effect.defer(move || async move {
                            entered.notify_one();
                            deadline(release.notified()).await;
                            log.lock().unwrap().push("first");
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    preparation.ready().await.unwrap();
    let disposal = tokio::spawn({
        let preparation = preparation.clone();
        async move { preparation.dispose().await }
    });
    deadline(entered.notified()).await;
    disposal.abort();
    assert!(disposal.await.unwrap_err().is_cancelled());
    let shutdown = tokio::spawn({
        let host = host.clone();
        async move { host.shutdown().await }
    });
    tokio::task::yield_now().await;
    assert!(!shutdown.is_finished());
    release.notify_one();
    assert!(matches!(shutdown.await.unwrap(), Err(Error::Integrity)));
    assert_eq!(*log.lock().unwrap(), vec!["first", "last"]);
    assert!(matches!(preparation.dispose().await, Err(Error::Integrity)));
    assert!(matches!(host.shutdown().await, Err(Error::Integrity)));
    preparation.ready().await.unwrap();
}

#[test]
fn preparation_requires_a_live_executor_before_setup() {
    assert!(matches!(
        runtime(1).try_prepare_session("one".into(), |_| async {
            panic!("setup admitted without executor")
        }),
        Err(Error::Invalid(_))
    ));
}

#[tokio::test]
async fn setup_panics_and_changed_adapter_validation_roll_back_without_publication() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Changed(AtomicUsize);
    #[async_trait]
    impl Toolbox for Changed {
        fn instructions(&self) -> Result<String> {
            Ok(if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                String::new()
            } else {
                "x".repeat(200_001)
            })
        }
        async fn catalog(&self) -> Result<Vec<ToolSpec>> {
            Ok(vec![])
        }
        async fn execute(&self, _: &ToolCall, _: CancellationToken) -> Result<ToolResult> {
            panic!("unpublished tool")
        }
    }
    for mode in 0..3 {
        let host = runtime(1);
        let cleaned = Arc::new(Notify::new());
        let preparation = host
            .try_prepare_session("one".into(), {
                let cleaned = cleaned.clone();
                move |setup| {
                    if mode == 0 {
                        panic!("setup factory panic");
                    }
                    async move {
                        setup
                            .scope()
                            .try_effect(move |effect| async move {
                                effect.defer(move || async move {
                                    cleaned.notify_one();
                                    Ok(())
                                })?;
                                Ok(())
                            })?
                            .ready()
                            .await?;
                        if mode == 1 {
                            panic!("setup future panic");
                        }
                        setup.try_adapters(
                            Arc::new(Answer),
                            Arc::new(Changed(AtomicUsize::new(0))),
                            None,
                        )
                    }
                }
            })
            .unwrap();
        assert!(matches!(preparation.ready().await, Err(Error::Integrity)));
        if mode != 0 {
            deadline(cleaned.notified()).await;
        }
        preparation.dispose().await.unwrap();
        assert!(matches!(
            host.invoke(input("one"), CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
        host.shutdown().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publication_and_shutdown_races_always_join_exactly_one_cleanup() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for _ in 0..64 {
        let host = runtime(1);
        let entered = Arc::new(Notify::new());
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let cleaned = Arc::new(AtomicUsize::new(0));
        let commits = Arc::new(AtomicUsize::new(0));
        let preparation = host
            .try_prepare_session("one".into(), {
                let entered = entered.clone();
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
                    entered.notify_one();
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
        deadline(entered.notified()).await;
        let shutdown = tokio::spawn({
            let host = host.clone();
            async move {
                gate.wait().await;
                host.shutdown().await
            }
        });
        let ready = preparation.ready().await;
        assert!(ready.is_ok() || matches!(ready, Err(Error::Cancelled)));
        shutdown.await.unwrap().unwrap();
        preparation.dispose().await.unwrap();
        assert!(commits.load(Ordering::SeqCst) <= 1);
        if ready.is_ok() {
            assert_eq!(commits.load(Ordering::SeqCst), 1);
        }
        assert_eq!(cleaned.load(Ordering::SeqCst), 1);
        assert!(matches!(
            host.invoke(input("one"), CancellationToken::new()).await,
            Err(Error::Cancelled)
        ));
    }
}

#[path = "support/session_preparation_model.rs"]
mod state_machine;

#[tokio::test]
async fn scope_cleanup_waits_for_the_accepted_persistence_operation() {
    check_scope_cleanup(false, false).await;
}

#[tokio::test]
async fn direct_scope_closure_waits_for_the_accepted_persistence_operation() {
    check_scope_cleanup(true, false).await;
}

#[tokio::test]
async fn parent_closure_waits_for_accepted_invocations_even_if_a_waiter_is_cancelled() {
    check_scope_cleanup(false, true).await;
}

async fn check_scope_cleanup(direct: bool, parent_owned: bool) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct BlockedStore {
        inner: MemoryStore,
        entered: Notify,
        release: Notify,
    }
    #[async_trait]
    impl CheckpointStore for BlockedStore {
        async fn acquire(&self, key: &str) -> Result<Box<dyn SessionLease>> {
            self.inner.acquire(key).await
        }
        async fn load(&self, key: &str) -> Result<Option<Checkpoint>> {
            self.entered.notify_one();
            deadline(self.release.notified()).await;
            self.inner.load(key).await
        }
        async fn save(&self, key: &str, revision: u64, checkpoint: &Checkpoint) -> Result<u64> {
            self.inner.save(key, revision, checkpoint).await
        }
        async fn load_revision(&self, key: &str, revision: u64) -> Result<Checkpoint> {
            self.inner.load_revision(key, revision).await
        }
    }
    let store = Arc::new(BlockedStore {
        inner: MemoryStore::default(),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let host = Runtime::try_new_scoped(
        HostData {
            principal: "alice".into(),
            tenant: "team".into(),
            system: "Help".into(),
            budget: Budget::default(),
        },
        store.clone(),
        1,
    )
    .unwrap();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (send, receive) = tokio::sync::oneshot::channel();
    let parent = kirin_runtime::ScopedRuntime::try_new(4, 0)
        .unwrap()
        .try_scope(Default::default(), 1)
        .unwrap();
    let setup = {
        let cleaned = cleaned.clone();
        move |setup: kirin_cli::SessionSetup| async move {
            assert!(send.send(setup.scope().clone()).is_ok());
            setup
                .scope()
                .try_effect(move |effect| async move {
                    effect.defer(move || async move {
                        cleaned.store(true, Ordering::SeqCst);
                        Ok(())
                    })?;
                    Ok(())
                })?
                .ready()
                .await?;
            setup.try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)
        }
    };
    let preparation = if parent_owned {
        host.try_prepare_session_in(&parent, "one".into(), setup)
    } else {
        host.try_prepare_session("one".into(), setup)
    }
    .unwrap();
    preparation.ready().await.unwrap();
    let scope = receive.await.unwrap();
    let closing_hooks = Arc::new(AtomicUsize::new(0));
    scope
        .try_before_close({
            let closing_hooks = closing_hooks.clone();
            move || {
                closing_hooks.fetch_add(1, Ordering::SeqCst);
                async { Ok(()) }
            }
        })
        .unwrap();
    let run = tokio::spawn({
        let host = host.clone();
        async move { host.invoke(input("one"), CancellationToken::new()).await }
    });
    deadline(store.entered.notified()).await;
    let disposal = tokio::spawn({
        let preparation = preparation.clone();
        let scope = scope.clone();
        let parent = parent.clone();
        async move {
            if parent_owned {
                parent.dispose().await
            } else if direct {
                scope.dispose().await
            } else {
                preparation.dispose().await
            }
        }
    });
    // Waiting on disposal is deliberately cancelled; its owned task must keep
    // admission closed and retain the provider scope while load is in flight.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(25), async {
            if parent_owned {
                parent.dispose().await
            } else if direct {
                scope.dispose().await
            } else {
                preparation.dispose().await
            }
        })
        .await
        .is_err()
    );
    assert!(!disposal.is_finished());
    assert!(!cleaned.load(Ordering::SeqCst));
    assert_eq!(closing_hooks.load(Ordering::SeqCst), 0);
    assert!(matches!(
        host.invoke(input("one"), CancellationToken::new()).await,
        Err(Error::Cancelled)
    ));
    store.release.notify_one();
    let _ = run.await.unwrap();
    disposal.await.unwrap().unwrap();
    assert!(cleaned.load(Ordering::SeqCst));
    assert_eq!(closing_hooks.load(Ordering::SeqCst), 1);
    preparation.dispose().await.unwrap();
    host.shutdown().await.unwrap();
}

#[path = "support/prepared_providers.rs"]
mod prepared_providers;

#[test]
fn executor_shutdown_records_failure_for_accepted_preparation() {
    let host = runtime(1);
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let preparation = executor.block_on(async {
        let entered = Arc::new(Notify::new());
        let preparation = host
            .try_prepare_session("one".into(), {
                let entered = entered.clone();
                move |_| async move {
                    entered.notify_one();
                    std::future::pending().await
                }
            })
            .unwrap();
        deadline(entered.notified()).await;
        preparation
    });
    drop(executor);
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Integrity)
        ));
        assert!(matches!(
            deadline(preparation.dispose()).await,
            Err(Error::Integrity)
        ));
        assert!(matches!(
            deadline(host.shutdown()).await,
            Err(Error::Integrity)
        ));
    });
}

#[tokio::test]
async fn panicked_run_is_joined_before_scope_cleanup_and_poisons_host_shutdown() {
    struct PanicModel;
    #[async_trait]
    impl Model for PanicModel {
        async fn complete(&self, _: ModelRequest, _: CancellationToken) -> Result<ModelResponse> {
            panic!("run panic")
        }
    }
    let host = runtime(1);
    let cleaned = Arc::new(Notify::new());
    let preparation = host
        .try_prepare_session("one".into(), {
            let cleaned = cleaned.clone();
            let reentrant = host.clone();
            move |setup| async move {
                setup
                    .scope()
                    .try_effect(move |effect| async move {
                        effect.defer(move || async move {
                            assert!(!reentrant.cancel("one".into())?);
                            cleaned.notify_one();
                            Ok(())
                        })?;
                        Ok(())
                    })?
                    .ready()
                    .await?;
                setup.try_adapters(Arc::new(PanicModel), Arc::new(McpTools::default()), None)
            }
        })
        .unwrap();
    preparation.ready().await.unwrap();
    assert!(
        host.invoke(input("one"), CancellationToken::new())
            .await
            .is_err()
    );
    assert!(matches!(
        deadline(host.shutdown()).await,
        Err(Error::Integrity)
    ));
    deadline(cleaned.notified()).await;
    preparation.dispose().await.unwrap();
}

#[tokio::test]
async fn setup_and_commit_can_request_scope_closure_without_publication() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for commit_closes in [false, true] {
        let host = runtime(1);
        let calls = Arc::new(AtomicUsize::new(0));
        let preparation = host
            .try_prepare_session("one".into(), {
                let calls = calls.clone();
                move |setup| async move {
                    if !commit_closes {
                        setup.scope().request_close()?;
                    }
                    let scope = setup.scope().clone();
                    setup
                        .try_adapters(Arc::new(Answer), Arc::new(McpTools::default()), None)?
                        .try_with_commit(move || {
                            calls.fetch_add(1, Ordering::SeqCst);
                            if commit_closes {
                                scope.request_close()?;
                            }
                            Ok(())
                        })
                }
            })
            .unwrap();
        assert!(matches!(
            deadline(preparation.ready()).await,
            Err(Error::Cancelled)
        ));
        assert_eq!(calls.load(Ordering::SeqCst), usize::from(commit_closes));
        preparation.dispose().await.unwrap();
        assert!(matches!(
            host.invoke(input("one"), CancellationToken::new()).await,
            Err(Error::Invalid(_))
        ));
        host.shutdown().await.unwrap();
    }
}
