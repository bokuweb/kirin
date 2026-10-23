use super::*;
use std::{
    future::Future,
    sync::{Condvar, Mutex},
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle};

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changes: Condvar,
}
impl Gate {
    fn wait(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.changes.wait(open).unwrap();
        }
    }
    fn release(&self) {
        *self.open.lock().unwrap() = true;
        self.changes.notify_all();
    }
}
// Release even when an assertion fails: a blocked OS worker must not hang the test runtime.
struct Release(Arc<Gate>);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.release();
    }
}
struct Job {
    task: JoinHandle<Result<()>>,
    entered: oneshot::Receiver<()>,
    finished: oneshot::Receiver<bool>,
    release: Release,
}
impl Job {
    fn start(reader: FileStoreReader) -> Self {
        let gate = Arc::new(Gate::default());
        let release = Release(gate.clone());
        let (entered_tx, entered) = oneshot::channel();
        let (finished_tx, finished) = oneshot::channel();
        let task = tokio::spawn(async move {
            reader
                .run(move |reader| {
                    let _ = entered_tx.send(());
                    gate.wait();
                    let result = reader.check_cancelled();
                    let _ = finished_tx.send(matches!(&result, Err(Error::Cancelled)));
                    result
                })
                .await
        });
        Self {
            task,
            entered,
            finished,
            release,
        }
    }
    async fn entered(&mut self) {
        tokio::time::timeout(Duration::from_secs(2), &mut self.entered)
            .await
            .unwrap()
            .unwrap();
    }
    async fn cancel(&mut self) {
        self.task.abort();
        assert!((&mut self.task).await.unwrap_err().is_cancelled());
    }
}

#[tokio::test(flavor = "current_thread")]
async fn cancellation_retains_worker_permits_until_exit_and_drops_queued_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let mut jobs = Vec::new();
    for _ in 0..QUERY_WORKERS {
        let mut job = Job::start(reader.clone());
        job.entered().await; // a blocked worker does not block this single-thread executor
        jobs.push(job);
    }
    assert_eq!(reader.workers.available_permits(), 0);
    let mut abandoned = Job::start(reader.clone());
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut abandoned.entered)
            .await
            .is_err()
    );
    abandoned.cancel().await;
    assert!((&mut abandoned.entered).await.is_err()); // closure never ran
    let mut queued = Job::start(reader.clone());
    jobs[0].cancel().await;
    assert_eq!(reader.workers.available_permits(), 0); // cancellation cannot oversubscribe
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut queued.entered)
            .await
            .is_err()
    );
    jobs[0].release.0.release();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), &mut jobs[0].finished)
            .await
            .unwrap()
            .unwrap()
    );
    queued.entered().await;
    assert_eq!(reader.workers.available_permits(), 0);
    queued.release.0.release();
    assert!(!queued.finished.await.unwrap());
    queued.task.await.unwrap().unwrap();
    for job in jobs.into_iter().skip(1) {
        job.release.0.release();
        assert!(!job.finished.await.unwrap());
        job.task.await.unwrap().unwrap();
    }
    assert_eq!(reader.workers.available_permits(), QUERY_WORKERS);
}

struct CancelAfterRead {
    control: ReadControl,
    calls: usize,
    interrupted: bool,
}
impl Read for CancelAfterRead {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        self.calls += 1;
        self.control.0.store(true, Ordering::Release);
        if self.interrupted {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        bytes.fill(b'x');
        Ok(bytes.len())
    }
}
#[test]
fn cancellation_is_checked_between_file_chunks_and_after_interrupted_io() {
    let dir = tempfile::tempdir().unwrap();
    for interrupted in [false, true] {
        let mut reader = FileStoreReader::try_new(dir.path()).unwrap();
        let control = ReadControl(Arc::new(AtomicBool::new(false)));
        reader.control = Some(control.clone());
        let mut input = CancelAfterRead {
            control,
            calls: 0,
            interrupted,
        };
        assert!(matches!(
            reader.read_bytes(&mut input, 1_000_000),
            Err(Error::Cancelled)
        ));
        assert_eq!(input.calls, 1);
        // Even an absent path must not be accessed after cancellation.
        assert!(matches!(
            reader.read_bounded(&dir.path().join("absent"), 10),
            Err(Error::Cancelled)
        ));
    }
}

#[test]
fn missing_runtime_is_a_checked_error_instead_of_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    let mut future = Box::pin(reader.run(|_| Ok(())));
    let mut context = Context::from_waker(Waker::noop());
    assert!(matches!(
        future.as_mut().poll(&mut context),
        Poll::Ready(Err(Error::Invalid(_)))
    ));
}

#[tokio::test]
async fn failed_and_panicked_workers_release_capacity_for_later_reads() {
    let dir = tempfile::tempdir().unwrap();
    let reader = FileStoreReader::try_new(dir.path()).unwrap();
    for _ in 0..8 {
        assert!(matches!(
            reader.run::<(), _>(|_| Err(Error::Integrity)).await,
            Err(Error::Integrity)
        ));
        assert!(matches!(
            reader.run::<(), _>(|_| panic!("worker failure")).await,
            Err(Error::Adapter(_))
        ));
        assert_eq!(reader.workers.available_permits(), QUERY_WORKERS);
        reader.run(|_| Ok(())).await.unwrap();
    }
}
