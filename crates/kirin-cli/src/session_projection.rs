//! Bounded borrowed folds over live-preferred sources, with per-target settlement.
use crate::Runtime;
use futures::{StreamExt, stream};
use kirin_core::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

impl Runtime {
    fn projection_cut(&self, scope: &Scope) -> Result<Option<Arc<Checkpoint>>> {
        let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
        Ok(active.observed_checkpoint(&scope.key()?).flatten())
    }
    /// Project unique IDs in first-occurrence order. Initialized live cuts are
    /// folded before listing persistence. Cold targets share one catalog scan,
    /// read their current heads with bounded concurrency, and settle independently.
    /// The synchronous fold borrows a checkpoint only during its call; the batch
    /// retains only owned values. Dropping this future drops all outstanding reads.
    pub async fn project_sessions<T, F>(
        &self,
        query: &SessionProjectionQuery,
        reader: Option<&dyn SessionCorpusReader>,
        project: F,
    ) -> Result<Vec<SessionProjection<T>>>
    where
        F: Fn(SessionObservationSource, &Scope, &Checkpoint) -> Result<T> + Sync,
    {
        if query.principal != self.inner.host.principal || query.tenant != self.inner.host.tenant {
            return Err(Error::Invalid("foreign session projection query".into()));
        }
        let mut seen = BTreeSet::new();
        let scopes = query
            .sessions
            .iter()
            .filter(|id| seen.insert(*id))
            .map(|id| self.scope(id.clone()))
            .collect::<Result<Vec<_>>>()?;
        let mut resolved = BTreeMap::new();
        let mut unresolved = vec![];
        for (index, scope) in scopes.iter().enumerate() {
            if let Some(checkpoint) = self.projection_cut(scope)? {
                resolved.insert(
                    index,
                    project(SessionObservationSource::Live, scope, &checkpoint)
                        .map(Some)
                        .map_err(Arc::new),
                );
            } else {
                unresolved.push((index, scope.clone()));
            }
        }
        if !unresolved.is_empty() {
            if let Some(reader) = reader {
                match self.session_catalog_records(reader).await {
                    Err(error) => {
                        let error = Arc::new(error);
                        for (index, _) in unresolved {
                            resolved.insert(index, Err(error.clone()));
                        }
                    }
                    Ok(records) => {
                        let project = &project;
                        let records = &records;
                        let jobs = stream::iter(unresolved)
                            .map(|(index, scope)| async move {
                                let result: Result<Option<T>> = async {
                                    let Some(listed) = records.get(&scope.session) else {
                                        return self
                                            .projection_cut(&scope)?
                                            .map(|cp| {
                                                project(SessionObservationSource::Live, &scope, &cp)
                                            })
                                            .transpose();
                                    };
                                    let request = SessionQuery::try_new(SessionQueryData {
                                        scope: scope.clone(),
                                        revision: None,
                                    })?;
                                    let loaded = reader.read(&request).await?;
                                    // Like upstream projectMany, a failed inspection settles
                                    // this ID before rechecking attachment. Successful reads
                                    // (including absence) may be superseded by a live cut.
                                    if let Some(cp) = self.projection_cut(&scope)? {
                                        return project(
                                            SessionObservationSource::Live,
                                            &scope,
                                            &cp,
                                        )
                                        .map(Some);
                                    }
                                    let snapshot = loaded.ok_or(Error::Integrity)?;
                                    if snapshot.scope != scope {
                                        return Err(Error::Integrity);
                                    }
                                    SessionRecord::try_snapshot(&snapshot)?
                                        .check_compatible(listed)?;
                                    project(
                                        SessionObservationSource::Durable,
                                        &scope,
                                        &snapshot.checkpoint,
                                    )
                                    .map(Some)
                                }
                                .await;
                                (index, result.map_err(Arc::new))
                            })
                            .buffer_unordered(query.concurrency);
                        futures::pin_mut!(jobs);
                        while let Some((index, result)) = jobs.next().await {
                            resolved.insert(index, result);
                        }
                    }
                }
            } else {
                for (index, _) in unresolved {
                    resolved.insert(index, Ok(None));
                }
            }
        }
        scopes
            .into_iter()
            .enumerate()
            .map(|(index, scope)| {
                SessionProjection::try_new(scope, resolved.remove(&index).ok_or(Error::Integrity)?)
            })
            .collect()
    }
}
