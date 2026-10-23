//! Validated requests and detached results for literal-phrase checkpoint search.
use super::*;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SessionSearchKind {
    User,
    Assistant,
    Tool,
    Context,
    SkillCatalog,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionSearchQueryData {
    /// Identity and metadata filters; limit is the search page size. Catalog
    /// ordering and catalog cursors are not accepted by ranked search.
    pub sessions: SessionListQuery,
    pub text: String,
    #[serde(default)]
    pub kinds: Option<Vec<SessionSearchKind>>,
    pub snippet_chars: usize,
    #[serde(default)]
    pub cursor: Option<SessionSearchCursor>,
}
validated_type!(SessionSearchQuery, SessionSearchQueryData);
impl Validate for SessionSearchQueryData {
    fn check(&self) -> Result<()> {
        self.sessions.validate()?;
        invalid_if(
            self.text.len() > 4096
                || self.text.contains('\0')
                || normalize_search_text(&self.text).is_empty()
                || !(1..=2000).contains(&self.snippet_chars)
                || self.sessions.order != SessionOrder::SessionId
                || self.sessions.after.is_some()
                || self.sessions.after_created_at_ms.is_some()
                || self.kinds.as_ref().is_some_and(|k| k.len() > 5),
            "session search query",
        )?;
        invalid_if(
            self.cursor
                .as_ref()
                .is_some_and(|c| c.request_digest != search_request_digest(self)),
            "session search cursor request",
        )
    }
}
impl SessionSearchQuery {
    pub fn normalized_text(&self) -> String {
        normalize_search_text(&self.text)
    }
    /// Binds continuation to the normalized phrase, filters and presentation.
    /// Filter permutations and duplicate entries have the same identity.
    pub fn request_digest(&self) -> String {
        search_request_digest(&self.data)
    }
}
fn search_request_digest(data: &SessionSearchQueryData) -> String {
    let mut sessions = data.sessions.to_data();
    if let Some(ids) = &mut sessions.session_ids {
        ids.sort();
        ids.dedup();
    }
    if let Some(cwds) = &mut sessions.cwds {
        cwds.sort();
        cwds.dedup();
    }
    let mut kinds = data.kinds.clone();
    if let Some(kinds) = &mut kinds {
        kinds.sort();
        kinds.dedup();
    }
    digest(
        serde_json::to_vec(&(
            sessions,
            normalize_search_text(&data.text),
            kinds,
            data.snippet_chars,
        ))
        .expect("serializable search request"),
    )
}

pub(super) fn normalize_search_text(text: &str) -> String {
    text.split(crate::skill_commands::ecmascript_whitespace)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .replace(['\u{fdd0}', '\u{fdd1}'], "\u{fffd}")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionSearchCursorData {
    pub request_digest: String,
    pub corpus_digest: String,
    pub offset: usize,
}
validated_type!(SessionSearchCursor, SessionSearchCursorData);
impl Validate for SessionSearchCursorData {
    fn check(&self) -> Result<()> {
        let hash = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        invalid_if(
            !hash(&self.request_digest)
                || !hash(&self.corpus_digest)
                || !(1..=250_000).contains(&self.offset),
            "session search cursor",
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionSearchHitData {
    pub session: SessionSummary,
    /// Zero-based index in the durable checkpoint message sequence.
    pub message_index: usize,
    pub kind: SessionSearchKind,
    pub snippet: String,
    pub match_count: usize,
    pub document_chars: usize,
}
validated_type!(SessionSearchHit, SessionSearchHitData);
impl Validate for SessionSearchHitData {
    fn check(&self) -> Result<()> {
        self.session.validate()?;
        invalid_if(
            self.match_count == 0
                || self.match_count > self.document_chars
                || self.snippet.is_empty()
                || self.snippet.chars().count() > 2000
                || self.snippet.contains(['\0', '\u{fdd0}', '\u{fdd1}']),
            "session search hit",
        )
    }
}
impl SessionSearchHit {
    /// Strongest match first. Checkpoints have no event timestamps: ties use
    /// document length, UTF-8 session ID, then latest message index.
    pub fn rank_cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .match_count
            .cmp(&self.match_count)
            .then(self.document_chars.cmp(&other.document_chars))
            .then(self.session.scope.session.cmp(&other.session.scope.session))
            .then(other.message_index.cmp(&self.message_index))
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionSearchPageData {
    pub hits: Vec<SessionSearchHit>,
    pub next_cursor: Option<SessionSearchCursor>,
}
validated_type!(SessionSearchPage, SessionSearchPageData);
impl Validate for SessionSearchPageData {
    fn check(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        for hit in &self.hits {
            hit.validate()?;
            invalid_if(
                !ids.insert(&hit.session.scope.session),
                "duplicate search session",
            )?;
        }
        invalid_if(
            self.hits.len() > 1000
                || self.hits.windows(2).any(|w| {
                    w[0].rank_cmp(&w[1]).is_gt()
                        || w[0].session.scope.principal != w[1].session.scope.principal
                        || w[0].session.scope.tenant != w[1].session.scope.tenant
                })
                || self
                    .next_cursor
                    .as_ref()
                    .is_some_and(|c| self.hits.is_empty() || c.offset < self.hits.len()),
            "session search page",
        )
    }
}

#[async_trait]
pub trait SessionSearch: Send + Sync {
    async fn search(&self, query: &SessionSearchQuery) -> Result<SessionSearchPage>;
}
