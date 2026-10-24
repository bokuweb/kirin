//! Live-preferred metadata resolution; exact durable query contracts stay unchanged.
use crate::Runtime;
use kirin_core::*;
use std::collections::BTreeMap;

const MAX_PERSISTED_SESSIONS: usize = 10_000;
impl Runtime {
    /// List this host's logical corpus. An optional catalog is completely scanned
    /// before live records are captured, merged, checked, filtered and paginated.
    /// A backend failure rejects the whole query. Dropping the future cancels the
    /// listing without cancelling invocations or retaining adapters/writer leases.
    pub async fn list_session_corpus(
        &self,
        query: &SessionCorpusQuery,
        catalog: Option<&dyn SessionCatalog>,
    ) -> Result<SessionCorpusPage> {
        let cuts = self.session_corpus_cuts(&query.sessions, catalog).await?;
        query.try_page(cuts.into_values().map(|(record, _)| record))
    }
    pub(super) async fn session_corpus_cuts(
        &self,
        query: &SessionListQuery,
        catalog: Option<&dyn SessionCatalog>,
    ) -> Result<BTreeMap<String, (SessionRecord, Option<std::sync::Arc<Checkpoint>>)>> {
        if query.principal != self.inner.host.principal || query.tenant != self.inner.host.tenant {
            return Err(Error::Invalid("foreign session corpus query".into()));
        }
        let mut records: BTreeMap<_, _> = match catalog {
            Some(catalog) => self
                .session_catalog_records(catalog)
                .await?
                .into_iter()
                .map(|(id, record)| (id, (record, None)))
                .collect(),
            None => BTreeMap::new(),
        };
        let cuts = {
            let active = self.inner.active.lock().map_err(|_| Error::Integrity)?;
            let keys: std::collections::BTreeSet<_> = active
                .registry
                .keys()
                .chain(active.observations.keys().map(String::as_str))
                .collect();
            keys.into_iter()
                .filter_map(|key| active.observed_checkpoint(key).flatten())
                .collect::<Vec<_>>()
        };
        for checkpoint in cuts {
            let scope = checkpoint.session_scope.as_ref().ok_or(Error::Integrity)?;
            let saved = records.get(&scope.session).map(|(record, _)| record);
            let record = SessionRecord::try_live(&checkpoint, saved.is_some())?;
            if let Some(saved) = saved {
                record.check_compatible(saved)?;
            }
            records.insert(scope.session.clone(), (record, Some(checkpoint)));
        }
        Ok(records)
    }
    pub(super) async fn session_catalog_records(
        &self,
        catalog: &dyn SessionCatalog,
    ) -> Result<BTreeMap<String, SessionRecord>> {
        let mut records = BTreeMap::new();
        // Filter only after merging: a live turn can match where its saved
        // counterpart does not, and excluded overlaps still need validation.
        let mut raw = SessionListQueryData {
            principal: self.inner.host.principal.clone(),
            tenant: self.inner.host.tenant.clone(),
            session_ids: None,
            cwds: None,
            min_turn: None,
            max_turn: None,
            created_from_ms: None,
            created_to_ms: None,
            order: SessionOrder::SessionId,
            after: None,
            after_created_at_ms: None,
            limit: 1000,
        };
        loop {
            let request = SessionListQuery::try_new(raw.clone())?;
            let page = catalog.list(&request).await?;
            if page.order != SessionOrder::SessionId || page.sessions.len() > request.limit {
                return Err(Error::Integrity);
            }
            for summary in &page.sessions {
                if !request.matches(summary) {
                    return Err(Error::Integrity);
                }
                let record = SessionRecord::try_durable(summary)?;
                if records
                    .insert(summary.scope.session.clone(), record)
                    .is_some()
                {
                    return Err(Error::Integrity);
                }
                if records.len() > MAX_PERSISTED_SESSIONS {
                    return Err(Error::Invalid("session corpus exceeds scan limit".into()));
                }
            }
            raw.after = page.next_after.clone();
            if raw.after.is_none() {
                break;
            }
        }
        Ok(records)
    }
}
