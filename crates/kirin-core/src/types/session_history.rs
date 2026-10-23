//! Bounded detached access to immutable committed checkpoint revisions.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionHistoryCutData {
    pub scope: Scope,
    pub through_revision: u64,
    /// SHA-256 of the captured boundary's physical revision envelope.
    pub digest: String,
}
validated_type!(SessionHistoryCut, SessionHistoryCutData);
impl Validate for SessionHistoryCutData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        invalid_if(
            self.through_revision == 0 || !history_digest(&self.digest),
            "session history cut",
        )
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionHistoryCursorData {
    pub request_digest: String,
    pub cut: SessionHistoryCut,
    pub next_revision: u64,
}
validated_type!(SessionHistoryCursor, SessionHistoryCursorData);
impl Validate for SessionHistoryCursorData {
    fn check(&self) -> Result<()> {
        self.cut.validate()?;
        invalid_if(
            !history_digest(&self.request_digest)
                || self.next_revision == 0
                || self.next_revision > self.cut.through_revision,
            "session history cursor",
        )
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionHistoryQueryData {
    pub scope: Scope,
    pub from_revision: u64,
    #[serde(default)]
    pub through_revision: Option<u64>,
    pub limit: usize,
    #[serde(default)]
    pub cursor: Option<SessionHistoryCursor>,
}
validated_type!(SessionHistoryQuery, SessionHistoryQueryData);
impl Validate for SessionHistoryQueryData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        invalid_if(
            self.from_revision == 0
                || self
                    .through_revision
                    .is_some_and(|r| r < self.from_revision)
                || !(1..=100).contains(&self.limit),
            "session history query",
        )?;
        invalid_if(
            self.cursor.as_ref().is_some_and(|c| {
                c.request_digest != history_request_digest(self)
                    || c.cut.scope != self.scope
                    || c.next_revision < self.from_revision
                    || self
                        .through_revision
                        .is_some_and(|r| c.cut.through_revision > r)
            }),
            "session history cursor request",
        )
    }
}
impl SessionHistoryQuery {
    pub fn request_digest(&self) -> String {
        history_request_digest(&self.data)
    }
}
fn history_request_digest(data: &SessionHistoryQueryData) -> String {
    digest(
        serde_json::to_vec(&(
            "session-history-v1",
            &data.scope,
            data.from_revision,
            data.through_revision,
            data.limit,
        ))
        .expect("serializable history request"),
    )
}
fn history_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionHistoryPageData {
    pub cut: SessionHistoryCut,
    pub from_revision: u64,
    pub snapshots: Vec<SessionSnapshot>,
    pub next_cursor: Option<SessionHistoryCursor>,
}
validated_type!(SessionHistoryPage, SessionHistoryPageData);
impl Validate for SessionHistoryPageData {
    fn check(&self) -> Result<()> {
        self.cut.validate()?;
        invalid_if(
            self.from_revision == 0 || self.snapshots.len() > 100,
            "session history page",
        )?;
        if self.snapshots.is_empty() {
            return invalid_if(
                self.from_revision <= self.cut.through_revision || self.next_cursor.is_some(),
                "empty session history page",
            );
        }
        for (index, snapshot) in self.snapshots.iter().enumerate() {
            snapshot.validate()?;
            invalid_if(
                snapshot.scope != self.cut.scope
                    || self.from_revision.checked_add(index as u64)
                        != Some(snapshot.checkpoint.revision)
                    || snapshot.checkpoint.revision > self.cut.through_revision,
                "session history sequence",
            )?;
        }
        let last = self
            .snapshots
            .last()
            .expect("nonempty checked page")
            .checkpoint
            .revision;
        match &self.next_cursor {
            Some(cursor) => {
                cursor.validate()?;
                invalid_if(
                    cursor.cut != self.cut || last.checked_add(1) != Some(cursor.next_revision),
                    "session history page cursor",
                )
            }
            None => invalid_if(
                last != self.cut.through_revision,
                "unfinished session history page",
            ),
        }
    }
}
#[async_trait]
pub trait SessionHistoryReader: Send + Sync {
    /// One detached immutable cut. Later commits do not enter continuation pages.
    /// Missing sessions return None; a range beyond the observed head is empty.
    async fn history(&self, query: &SessionHistoryQuery) -> Result<Option<SessionHistoryPage>>;
}
