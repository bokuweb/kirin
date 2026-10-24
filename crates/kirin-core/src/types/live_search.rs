//! Checked live-preferred search boundaries. Cursors are endpoint-specific.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionCorpusSearchQueryData {
    pub search: SessionSearchQuery,
    #[serde(default)]
    pub live: Option<bool>,
    #[serde(default)]
    pub persisted: Option<bool>,
    #[serde(default)]
    pub cursor: Option<SessionSearchCursor>,
}
validated_type!(SessionCorpusSearchQuery, SessionCorpusSearchQueryData);
impl SessionCorpusSearchQueryData {
    fn request_digest(&self) -> String {
        digest(
            serde_json::to_vec(&(
                "live-corpus-search-v1",
                self.search.request_digest(),
                self.live,
                self.persisted,
            ))
            .expect("serializable search request"),
        )
    }
}
impl Validate for SessionCorpusSearchQueryData {
    fn check(&self) -> Result<()> {
        self.search.validate()?;
        invalid_if(
            self.search.cursor.is_some()
                || self
                    .cursor
                    .as_ref()
                    .is_some_and(|c| c.request_digest != self.request_digest()),
            "live corpus search cursor request",
        )
    }
}
impl SessionCorpusSearchQuery {
    pub fn request_digest(&self) -> String {
        self.data.request_digest()
    }
    pub fn corpus_query(&self) -> Result<SessionCorpusQuery> {
        SessionCorpusQuery::try_new(SessionCorpusQueryData {
            sessions: self.search.sessions.clone(),
            live: self.live,
            persisted: self.persisted,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionLiveMessageSearchQueryData {
    pub search: SessionMessageSearchQuery,
    #[serde(default)]
    pub cursor: Option<SessionSearchCursor>,
}
validated_type!(
    SessionLiveMessageSearchQuery,
    SessionLiveMessageSearchQueryData
);
impl SessionLiveMessageSearchQueryData {
    fn request_digest(&self) -> String {
        digest(
            serde_json::to_vec(&("live-message-search-v1", self.search.request_digest()))
                .expect("serializable search request"),
        )
    }
}
impl Validate for SessionLiveMessageSearchQueryData {
    fn check(&self) -> Result<()> {
        self.search.validate()?;
        invalid_if(
            self.search.cursor.is_some()
                || self
                    .cursor
                    .as_ref()
                    .is_some_and(|c| c.request_digest != self.request_digest()),
            "live message search cursor request",
        )
    }
}
impl SessionLiveMessageSearchQuery {
    pub fn request_digest(&self) -> String {
        self.data.request_digest()
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionCorpusSearchHitData {
    pub session: SessionRecord,
    pub message_index: usize,
    pub kind: SessionSearchKind,
    pub snippet: String,
    pub match_count: usize,
    pub document_chars: usize,
}
validated_type!(SessionCorpusSearchHit, SessionCorpusSearchHitData);
impl Validate for SessionCorpusSearchHitData {
    fn check(&self) -> Result<()> {
        self.session.validate()?;
        invalid_if(
            self.match_count == 0
                || self.match_count > self.document_chars
                || self.snippet.is_empty()
                || self.snippet.chars().count() > 2000
                || self.snippet.contains(['\0', '\u{fdd0}', '\u{fdd1}']),
            "live search hit",
        )
    }
}
impl SessionCorpusSearchHit {
    /// Count descending, document length ascending, ID ascending, index descending.
    pub fn rank_cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .match_count
            .cmp(&self.match_count)
            .then(self.document_chars.cmp(&other.document_chars))
            .then(self.session.scope.session.cmp(&other.session.scope.session))
            .then(other.message_index.cmp(&self.message_index))
    }
    /// Conversion used only by committed adapters; revision zero is rejected.
    pub fn try_committed(self) -> Result<SessionSearchHit> {
        let data = self.into_data();
        SessionSearchHit::try_new(SessionSearchHitData {
            session: SessionSummary::try_new(SessionSummaryData {
                scope: data.session.scope.clone(),
                revision: data.session.revision,
                turn: data.session.turn,
                cwd: data.session.cwd.clone(),
                created_at_ms: data.session.created_at_ms,
            })?,
            message_index: data.message_index,
            kind: data.kind,
            snippet: data.snippet,
            match_count: data.match_count,
            document_chars: data.document_chars,
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionCorpusSearchPageData {
    pub hits: Vec<SessionCorpusSearchHit>,
    pub next_cursor: Option<SessionSearchCursor>,
}
validated_type!(SessionCorpusSearchPage, SessionCorpusSearchPageData);
impl Validate for SessionCorpusSearchPageData {
    fn check(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        for hit in &self.hits {
            hit.validate()?;
            invalid_if(
                !ids.insert(&hit.session.scope.session),
                "duplicate live search session",
            )?;
        }
        check_page(&self.hits, self.next_cursor.as_ref())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionLiveMessageSearchPageData {
    pub session: SessionRecord,
    pub hits: Vec<SessionCorpusSearchHit>,
    pub next_cursor: Option<SessionSearchCursor>,
}
validated_type!(
    SessionLiveMessageSearchPage,
    SessionLiveMessageSearchPageData
);
impl Validate for SessionLiveMessageSearchPageData {
    fn check(&self) -> Result<()> {
        self.session.validate()?;
        let mut indices = BTreeSet::new();
        for hit in &self.hits {
            hit.validate()?;
            invalid_if(
                hit.session != self.session || !indices.insert(hit.message_index),
                "live message hit identity",
            )?;
        }
        check_page(&self.hits, self.next_cursor.as_ref())
    }
}
fn check_page(hits: &[SessionCorpusSearchHit], cursor: Option<&SessionSearchCursor>) -> Result<()> {
    invalid_if(
        hits.len() > 1000
            || hits.windows(2).any(|w| {
                w[0].rank_cmp(&w[1]).is_gt()
                    || w[0].session.scope.principal != w[1].session.scope.principal
                    || w[0].session.scope.tenant != w[1].session.scope.tenant
            })
            || cursor.is_some_and(|c| hits.is_empty() || c.offset < hits.len()),
        "live search page",
    )
}
/// Read-only capabilities needed for a merged logical corpus.
pub trait SessionCorpusReader: SessionReader + SessionCatalog {}
impl<T: SessionReader + SessionCatalog + ?Sized> SessionCorpusReader for T {}
