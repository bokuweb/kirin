//! Validated exact-session search over the durable checkpoint message sequence.
use super::session_search::normalize_search_text;
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionMessageSearchQueryData {
    pub scope: Scope,
    pub text: String,
    #[serde(default)]
    pub kinds: Option<Vec<SessionSearchKind>>,
    pub limit: usize,
    pub snippet_chars: usize,
    #[serde(default)]
    pub cursor: Option<SessionSearchCursor>,
}
validated_type!(SessionMessageSearchQuery, SessionMessageSearchQueryData);
impl Validate for SessionMessageSearchQueryData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        invalid_if(
            self.text.len() > 4096
                || self.text.contains('\0')
                || normalize_search_text(&self.text).is_empty()
                || !(1..=1000).contains(&self.limit)
                || !(1..=2000).contains(&self.snippet_chars)
                || self.kinds.as_ref().is_some_and(|k| k.len() > 5),
            "session message search query",
        )?;
        invalid_if(
            self.cursor
                .as_ref()
                .is_some_and(|c| c.request_digest != request_digest(self)),
            "session message search cursor request",
        )
    }
}
impl SessionMessageSearchQuery {
    pub fn normalized_text(&self) -> String {
        normalize_search_text(&self.text)
    }
    /// Endpoint-specific identity binds scope, normalized phrase, filters and presentation.
    pub fn request_digest(&self) -> String {
        request_digest(&self.data)
    }
}
fn request_digest(data: &SessionMessageSearchQueryData) -> String {
    let mut kinds = data.kinds.clone();
    if let Some(kinds) = &mut kinds {
        kinds.sort();
        kinds.dedup();
    }
    digest(
        serde_json::to_vec(&(
            "message-search-v1",
            &data.scope,
            normalize_search_text(&data.text),
            kinds,
            data.limit,
            data.snippet_chars,
        ))
        .expect("serializable message search request"),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionMessageSearchPageData {
    pub session: SessionSummary,
    pub hits: Vec<SessionSearchHit>,
    pub next_cursor: Option<SessionSearchCursor>,
}
validated_type!(SessionMessageSearchPage, SessionMessageSearchPageData);
impl Validate for SessionMessageSearchPageData {
    fn check(&self) -> Result<()> {
        self.session.validate()?;
        let mut indices = BTreeSet::new();
        for hit in &self.hits {
            hit.validate()?;
            invalid_if(
                hit.session != self.session || !indices.insert(hit.message_index),
                "session message search hit identity",
            )?;
        }
        invalid_if(
            self.hits.len() > 1000
                || self.hits.windows(2).any(|w| w[0].rank_cmp(&w[1]).is_gt())
                || self
                    .next_cursor
                    .as_ref()
                    .is_some_and(|c| self.hits.is_empty() || c.offset < self.hits.len()),
            "session message search page",
        )
    }
}
#[async_trait]
pub trait SessionMessageSearch: Send + Sync {
    /// Missing exact scope returns None; an existing session with no matches has an empty page.
    async fn search_messages(
        &self,
        query: &SessionMessageSearchQuery,
    ) -> Result<Option<SessionMessageSearchPage>>;
}
