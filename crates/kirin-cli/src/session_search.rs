//! Search detached cuts with the same FTS engine as committed storage queries.
use crate::Runtime;
use async_trait::async_trait;
use kirin_core::*;
use kirin_search::{PreparedSearchCache, SearchIndex, check_corpus, page};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

// Every query holds a permit while loading and indexing cuts. Blocking jobs keep
// their own permit until they actually exit, including after caller cancellation.
struct IndexCapacity {
    _worker: OwnedSemaphorePermit,
    _cache: Option<OwnedSemaphorePermit>,
}
struct IndexWorker {
    index: Option<SearchIndex>,
    handle: tokio::runtime::Handle,
    permit: Arc<IndexCapacity>,
    cancelled: Arc<AtomicBool>,
}
impl Drop for IndexWorker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}
impl IndexWorker {
    async fn try_new(cache: Option<PreparedSearchCache>) -> Result<Self> {
        static WORKERS: OnceLock<Arc<Semaphore>> = OnceLock::new();
        Self::try_with_cache_workers(
            WORKERS.get_or_init(|| Arc::new(Semaphore::new(4))).clone(),
            cache,
        )
        .await
    }
    #[cfg(test)]
    async fn try_with_workers(workers: Arc<Semaphore>) -> Result<Self> {
        Self::try_with_cache_workers(workers, None).await
    }
    async fn try_with_cache_workers(
        workers: Arc<Semaphore>,
        cache: Option<PreparedSearchCache>,
    ) -> Result<Self> {
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| Error::Invalid("session search requires a Tokio runtime".into()))?;
        // Queue for this cache before consuming the global worker capacity.
        let cache_permit = match &cache {
            Some(cache) => Some(cache.acquire().await?),
            None => None,
        };
        let permit = workers
            .acquire_owned()
            .await
            .map_err(|_| Error::Integrity)?;
        let mut worker = Self {
            index: None,
            handle,
            permit: Arc::new(IndexCapacity {
                _worker: permit,
                _cache: cache_permit,
            }),
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let cancelled = worker.cancelled.clone();
        let permit = worker.permit.clone();
        let (index, _permit) = worker
            .handle
            .spawn_blocking(move || {
                let control: Arc<dyn Fn() -> Result<()> + Send + Sync> = Arc::new(move || {
                    if cancelled.load(Ordering::Acquire) {
                        Err(Error::Cancelled)
                    } else {
                        Ok(())
                    }
                });
                let index = match &cache {
                    Some(cache) => SearchIndex::try_prepared(cache, control),
                    None => SearchIndex::try_new(control),
                };
                // Keep capacity in the output too: cancellation may detach this
                // result, and the connection must close before its gate reopens.
                (index, permit)
            })
            .await
            .map_err(|_| Error::Adapter("session search worker".into()))?;
        worker.index = Some(index?);
        Ok(worker)
    }
    async fn step<T: Send + 'static>(
        &mut self,
        job: impl FnOnce(&mut SearchIndex) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut index = self.index.take().ok_or(Error::Integrity)?;
        let permit = self.permit.clone();
        let (index, result, _permit) = self
            .handle
            .spawn_blocking(move || {
                let result = job(&mut index);
                (index, result, permit)
            })
            .await
            .map_err(|_| Error::Adapter("session search worker".into()))?;
        self.index = Some(index);
        result
    }
}
struct AbsentReader;
#[async_trait]
impl SessionReader for AbsentReader {
    async fn read(&self, _: &SessionQuery) -> Result<Option<SessionSnapshot>> {
        Ok(None)
    }
}
impl Runtime {
    /// Scan metadata before capture; resolve cold revisions with attachment
    /// rechecks, then filter and index selected cuts. Source availability and all
    /// selected checkpoint bodies participate in continuation identity. A query
    /// is a detached observation, not a global transaction across adapters.
    pub async fn search_session_corpus(
        &self,
        query: &SessionCorpusSearchQuery,
        reader: Option<&dyn SessionCorpusReader>,
    ) -> Result<SessionCorpusSearchPage> {
        let cuts = self
            .session_corpus_cuts(
                &query.search.sessions,
                reader.map(|r| r as &dyn SessionCatalog),
            )
            .await?;
        let filter = query.corpus_query()?;
        let mut worker = IndexWorker::try_new(self.inner.prepared_search.clone()).await?;
        let mut corpus = BTreeMap::new();
        for (id, (mut record, cut)) in cuts {
            let checkpoint = if let Some(cut) = cut {
                cut
            } else {
                let reader = reader.ok_or(Error::Integrity)?;
                let request = SessionQuery::try_new(SessionQueryData {
                    scope: record.scope.clone(),
                    revision: Some(record.revision),
                })?;
                let cold = reader.read(&request).await;
                // Admission may have supplied a live cut while the reader was
                // suspended. Prefer that cut even if the cold adapter failed.
                let live = {
                    let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
                    active.observed_checkpoint(&record.scope.key()?).flatten()
                };
                if let Some(live) = live {
                    let replacement = SessionRecord::try_live(&live, true)?;
                    replacement.check_compatible(&record)?;
                    record = replacement;
                    live
                } else {
                    let snapshot = cold?.ok_or(Error::Integrity)?;
                    if snapshot.scope != record.scope {
                        return Err(Error::Integrity);
                    }
                    let derived = SessionRecord::try_live(&snapshot.checkpoint, true)?;
                    derived.check_compatible(&record)?;
                    if derived.revision != record.revision || derived.turn != record.turn {
                        return Err(Error::Integrity);
                    }
                    Arc::new(snapshot.checkpoint.clone())
                }
            };
            let record_for_digest = record.clone();
            let matches = filter.matches(&record);
            let kinds = query.search.kinds.clone();
            let cut_digest = worker
                .step(move |index| {
                    let cut_digest = digest(serde_json::to_vec(&(
                        record_for_digest,
                        checkpoint.as_ref(),
                    ))?);
                    if matches {
                        index.insert(&checkpoint, record, kinds.as_deref())?;
                    }
                    Ok(cut_digest)
                })
                .await?;
            corpus.insert(id, cut_digest);
        }
        let corpus_digest = digest(serde_json::to_vec(&corpus)?);
        check_corpus(query.cursor.as_ref(), &corpus_digest)?;
        let query = query.clone();
        worker
            .step(move |index| {
                let mut best: BTreeMap<String, SessionCorpusSearchHit> = BTreeMap::new();
                index.visit_matches(
                    &query.search.normalized_text(),
                    query.search.snippet_chars,
                    |hit| {
                        let id = hit.session.scope.session.clone();
                        if best.get(&id).is_none_or(|old| hit.rank_cmp(old).is_lt()) {
                            best.insert(id, hit);
                        }
                    },
                )?;
                let (hits, next_cursor) = page(
                    best.into_values().collect(),
                    query.search.sessions.limit,
                    query.cursor.as_ref(),
                    query.request_digest(),
                    corpus_digest,
                    SessionCorpusSearchHit::rank_cmp,
                )?;
                SessionCorpusSearchPage::try_new(SessionCorpusSearchPageData { hits, next_cursor })
            })
            .await
    }
    /// Exact live cuts bypass storage; cold reads use the observation service's
    /// attachment recheck. Continuation is bound only to this target's cut.
    pub async fn search_live_session_messages(
        &self,
        query: &SessionLiveMessageSearchQuery,
        reader: Option<&dyn SessionReader>,
    ) -> Result<Option<SessionLiveMessageSearchPage>> {
        let scope = &query.search.scope;
        if scope.principal != self.inner.host.principal || scope.tenant != self.inner.host.tenant {
            return Err(Error::Invalid("foreign live message query".into()));
        }
        let Some(observation) = self
            .observe_session(&scope.session, reader.unwrap_or(&AbsentReader))
            .await?
        else {
            return Ok(None);
        };
        let session = match observation.source {
            SessionObservationSource::Live => {
                SessionRecord::try_live(&observation.checkpoint, false)?
            }
            SessionObservationSource::Durable => {
                SessionRecord::try_snapshot(&SessionSnapshot::try_new(SessionSnapshotData {
                    scope: observation.scope.clone(),
                    checkpoint: observation.checkpoint.clone(),
                })?)?
            }
        };
        let query = query.clone();
        let mut worker = IndexWorker::try_new(self.inner.prepared_search.clone()).await?;
        worker
            .step(move |index| {
                let corpus_digest =
                    digest(serde_json::to_vec(&(&session, &observation.checkpoint))?);
                check_corpus(query.cursor.as_ref(), &corpus_digest)?;
                index.insert(
                    &observation.checkpoint,
                    session.clone(),
                    query.search.kinds.as_deref(),
                )?;
                // Rank compact per-message fields; clone metadata for the page only.
                let mut matches = Vec::new();
                index.visit_matches(
                    &query.search.normalized_text(),
                    query.search.snippet_chars,
                    |hit| {
                        let h = hit.into_data();
                        matches.push((
                            h.match_count,
                            h.document_chars,
                            h.message_index,
                            h.kind,
                            h.snippet,
                        ));
                    },
                )?;
                let (matches, next_cursor) = page(
                    matches,
                    query.search.limit,
                    query.cursor.as_ref(),
                    query.request_digest(),
                    corpus_digest,
                    |a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(b.2.cmp(&a.2)),
                )?;
                let hits = matches
                    .into_iter()
                    .map(
                        |(match_count, document_chars, message_index, kind, snippet)| {
                            SessionCorpusSearchHit::try_new(SessionCorpusSearchHitData {
                                session: session.clone(),
                                message_index,
                                kind,
                                snippet,
                                match_count,
                                document_chars,
                            })
                        },
                    )
                    .collect::<Result<_>>()?;
                SessionLiveMessageSearchPage::try_new(SessionLiveMessageSearchPageData {
                    session,
                    hits,
                    next_cursor,
                })
                .map(Some)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancellation_retains_cache_gate_until_the_connection_is_closed() {
        let root = tempfile::tempdir().unwrap();
        let cache = PreparedSearchCache::try_new(root.path().join("index.sqlite")).unwrap();
        let pool = Arc::new(Semaphore::new(2));
        let mut worker = IndexWorker::try_with_cache_workers(pool.clone(), Some(cache.clone()))
            .await
            .unwrap();
        {
            let queued = IndexWorker::try_with_cache_workers(pool.clone(), Some(cache.clone()));
            tokio::pin!(queued);
            assert!(futures::poll!(&mut queued).is_pending());
            assert_eq!(pool.available_permits(), 1);
        }
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let running = tokio::spawn(async move {
            worker
                .step(move |_| {
                    entered_tx.send(()).unwrap();
                    release_rx
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .unwrap();
                    Ok(())
                })
                .await
        });
        entered_rx.await.unwrap();
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        let queued = cache.acquire();
        tokio::pin!(queued);
        assert!(futures::poll!(&mut queued).is_pending());
        assert_eq!(pool.available_permits(), 1);
        release_tx.send(()).unwrap();
        let _gate = tokio::time::timeout(std::time::Duration::from_secs(10), queued)
            .await
            .unwrap()
            .unwrap();
        // The transaction was rolled back and the connection has closed before
        // publishing capacity, even when the job's returned result was detached.
        let index = SearchIndex::try_prepared(&cache, Arc::new(|| Ok(()))).unwrap();
        index
            .visit_matches("red", 80, |_| panic!("cancelled query published rows"))
            .unwrap();
        assert_eq!(pool.available_permits(), 2);
    }
    #[tokio::test]
    async fn abort_keeps_worker_capacity_until_blocking_job_really_exits() {
        let pool = Arc::new(Semaphore::new(1));
        let mut worker = IndexWorker::try_with_workers(pool.clone()).await.unwrap();
        let cancelled = worker.cancelled.clone();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let running = tokio::spawn(async move {
            worker
                .step(move |_| {
                    entered_tx.send(()).unwrap();
                    release_rx
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .unwrap();
                    Ok(())
                })
                .await
        });
        entered_rx.await.unwrap();
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        assert!(cancelled.load(Ordering::Acquire));
        assert_eq!(pool.available_permits(), 0);
        let queued = IndexWorker::try_with_workers(pool.clone());
        tokio::pin!(queued);
        assert!(futures::poll!(&mut queued).is_pending());
        release_tx.send(()).unwrap();
        let replacement = tokio::time::timeout(std::time::Duration::from_secs(10), queued)
            .await
            .unwrap()
            .unwrap();
        drop(replacement);
        assert_eq!(pool.available_permits(), 1);
    }
    #[tokio::test]
    async fn dropping_a_queued_search_does_not_consume_capacity() {
        let pool = Arc::new(Semaphore::new(1));
        let worker = IndexWorker::try_with_workers(pool.clone()).await.unwrap();
        {
            let queued = IndexWorker::try_with_workers(pool.clone());
            tokio::pin!(queued);
            assert!(futures::poll!(&mut queued).is_pending());
        }
        drop(worker);
        let replacement = IndexWorker::try_with_workers(pool.clone()).await.unwrap();
        drop(replacement);
        assert_eq!(pool.available_permits(), 1);
    }
}
