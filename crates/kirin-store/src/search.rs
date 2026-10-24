//! FTS5 over checked durable heads, with an explicit optional derived cache.
//! No checkpoint writer lease is acquired. Ranking counts highlighted literal phrases, not BM25 scores.
use super::FileStoreReader;
use async_trait::async_trait;
use kirin_core::*;
use kirin_search::{SearchIndex, check_corpus, page};
use std::collections::BTreeMap;
use std::sync::Arc;

#[async_trait]
impl SessionSearch for FileStoreReader {
    async fn search(&self, query: &SessionSearchQuery) -> Result<SessionSearchPage> {
        let query = query.clone();
        let permit = self.search_permit().await?;
        self.run(move |reader| {
            let _permit = permit;
            reader.search_checked(&query)
        })
        .await
    }
}
#[async_trait]
impl SessionMessageSearch for FileStoreReader {
    async fn search_messages(
        &self,
        query: &SessionMessageSearchQuery,
    ) -> Result<Option<SessionMessageSearchPage>> {
        let query = query.clone();
        let permit = self.search_permit().await?;
        self.run(move |reader| {
            let _permit = permit;
            reader.search_messages_checked(&query)
        })
        .await
    }
}
impl FileStoreReader {
    fn search_index(&self) -> Result<SearchIndex> {
        let control = self.control.clone().ok_or(Error::Integrity)?;
        let control: Arc<dyn Fn() -> Result<()> + Send + Sync> = Arc::new(move || control.check());
        match &self.prepared_search {
            Some(cache) => SearchIndex::try_prepared(cache, control),
            None => SearchIndex::try_new(control),
        }
    }
    fn search_checked(&self, query: &SessionSearchQuery) -> Result<SessionSearchPage> {
        let mut index = self.search_index()?;
        let mut corpus = BTreeMap::new();
        self.visit_heads(|cp, summary, head_digest| {
            if summary.scope.principal != query.sessions.principal
                || summary.scope.tenant != query.sessions.tenant
            {
                return Ok(());
            }
            corpus.insert(summary.scope.session.clone(), head_digest.to_owned());
            if query.sessions.matches(&summary) {
                index.insert(
                    cp,
                    SessionRecord::try_durable(&summary)?,
                    query.kinds.as_deref(),
                )?;
            }
            Ok(())
        })?;
        let corpus_digest = digest(serde_json::to_vec(&corpus)?);
        check_corpus(query.cursor.as_ref(), &corpus_digest)?;
        let mut best: BTreeMap<String, SessionCorpusSearchHit> = BTreeMap::new();
        index.visit_matches(&query.normalized_text(), query.snippet_chars, |hit| {
            let id = hit.session.scope.session.clone();
            if best
                .get(&id)
                .is_none_or(|previous| hit.rank_cmp(previous).is_lt())
            {
                best.insert(id, hit);
            }
        })?;
        let (hits, next_cursor) = page(
            best.into_values().collect(),
            query.sessions.limit,
            query.cursor.as_ref(),
            query.request_digest(),
            corpus_digest,
            SessionCorpusSearchHit::rank_cmp,
        )?;
        SessionSearchPage::try_new(SessionSearchPageData {
            hits: hits
                .into_iter()
                .map(SessionCorpusSearchHit::try_committed)
                .collect::<Result<_>>()?,
            next_cursor,
        })
    }
    fn search_messages_checked(
        &self,
        query: &SessionMessageSearchQuery,
    ) -> Result<Option<SessionMessageSearchPage>> {
        // An exact target never scans or decodes another session's state.
        let Some((cp, head)) = self.current(&query.scope)? else {
            return Ok(None);
        };
        let corpus_digest = head.digest;
        check_corpus(query.cursor.as_ref(), &corpus_digest)?;
        let session = SessionSummary::try_new(SessionSummaryData {
            scope: query.scope.clone(),
            revision: cp.revision,
            turn: cp.turn,
            cwd: cp.session_binding.as_ref().map(|b| b.cwd.clone()),
            created_at_ms: cp.created_at_ms,
        })?;
        let mut index = self.search_index()?;
        index.insert(
            &cp,
            SessionRecord::try_durable(&session)?,
            query.kinds.as_deref(),
        )?;
        // Retain only per-message data while ranking. A large cwd/summary must
        // not be duplicated for every match in a large checkpoint.
        let mut matches = Vec::new();
        index.visit_matches(&query.normalized_text(), query.snippet_chars, |hit| {
            let hit = hit.into_data();
            matches.push((
                hit.match_count,
                hit.document_chars,
                hit.message_index,
                hit.kind,
                hit.snippet,
            ));
        })?;
        let (matches, next_cursor) = page(
            matches,
            query.limit,
            query.cursor.as_ref(),
            query.request_digest(),
            corpus_digest,
            |a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(b.2.cmp(&a.2)),
        )?;
        let hits = matches
            .into_iter()
            .map(
                |(match_count, document_chars, message_index, kind, snippet)| {
                    SessionSearchHit::try_new(SessionSearchHitData {
                        session: session.clone(),
                        message_index,
                        kind,
                        snippet,
                        match_count,
                        document_chars,
                    })
                },
            )
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(SessionMessageSearchPage::try_new(
            SessionMessageSearchPageData {
                session,
                hits,
                next_cursor,
            },
        )?))
    }
}
