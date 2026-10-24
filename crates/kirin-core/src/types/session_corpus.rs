use super::*;

/// One detached logical-corpus record. Availability describes the sources observed
/// by this query, rather than a permanent promise about storage or registration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionRecordData {
    pub scope: Scope,
    pub revision: u64,
    pub turn: u64,
    pub cwd: Option<String>,
    pub created_at_ms: Option<u64>,
    pub live: bool,
    pub persisted: bool,
}
validated_type!(SessionRecord, SessionRecordData);
impl Validate for SessionRecordData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        invalid_if(
            (!self.live && (!self.persisted || self.revision == 0))
                || self.cwd.as_ref().is_some_and(|s| !valid_session_cwd(s)),
            "session corpus record",
        )
    }
}
impl SessionRecord {
    pub fn try_live(checkpoint: &Checkpoint, persisted: bool) -> Result<Self> {
        Self::try_new(SessionRecordData {
            scope: checkpoint.session_scope.clone().ok_or(Error::Integrity)?,
            revision: checkpoint.revision,
            turn: checkpoint.turn,
            cwd: checkpoint.session_binding.as_ref().map(|b| b.cwd.clone()),
            created_at_ms: checkpoint.created_at_ms,
            live: true,
            persisted,
        })
    }
    /// Exact-scope legacy snapshots may lack an embedded scope; their validated
    /// read envelope supplies the identity without enabling catalog discovery.
    pub fn try_snapshot(snapshot: &SessionSnapshot) -> Result<Self> {
        Self::try_new(SessionRecordData {
            scope: snapshot.scope.clone(),
            revision: snapshot.checkpoint.revision,
            turn: snapshot.checkpoint.turn,
            cwd: snapshot
                .checkpoint
                .session_binding
                .as_ref()
                .map(|b| b.cwd.clone()),
            created_at_ms: snapshot.checkpoint.created_at_ms,
            live: false,
            persisted: true,
        })
    }
    pub fn try_durable(summary: &SessionSummary) -> Result<Self> {
        Self::try_new(SessionRecordData {
            scope: summary.scope.clone(),
            revision: summary.revision,
            turn: summary.turn,
            cwd: summary.cwd.clone(),
            created_at_ms: summary.created_at_ms,
            live: false,
            persisted: true,
        })
    }
    /// Compare the immutable metadata represented by both catalog sources.
    /// Mutable turn/revision values deliberately do not participate.
    pub fn check_compatible(&self, other: &Self) -> Result<()> {
        if self.scope != other.scope
            || self.cwd != other.cwd
            || self.created_at_ms != other.created_at_ms
        {
            return Err(Error::Integrity);
        }
        Ok(())
    }
}

/// Metadata and availability clauses are ANDed after live-preferred resolution.
/// Pagination is exclusive and is not a transaction over changing registrations.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionCorpusQueryData {
    pub sessions: SessionListQuery,
    pub live: Option<bool>,
    pub persisted: Option<bool>,
}
validated_type!(SessionCorpusQuery, SessionCorpusQueryData);
impl Validate for SessionCorpusQueryData {
    fn check(&self) -> Result<()> {
        self.sessions.validate()
    }
}
impl SessionCorpusQuery {
    pub fn matches(&self, record: &SessionRecord) -> bool {
        self.sessions.matches_metadata(
            &record.scope,
            record.turn,
            &record.cwd,
            record.created_at_ms,
        ) && self.live.is_none_or(|live| live == record.live)
            && self
                .persisted
                .is_none_or(|persisted| persisted == record.persisted)
    }
    pub fn try_page(
        &self,
        records: impl IntoIterator<Item = SessionRecord>,
    ) -> Result<SessionCorpusPage> {
        let mut sessions: Vec<_> = records.into_iter().filter(|r| self.matches(r)).collect();
        sessions.sort_by(|a, b| compare(self.sessions.order, a, b));
        let more = sessions.len() > self.sessions.limit;
        sessions.truncate(self.sessions.limit);
        SessionCorpusPage::try_new(SessionCorpusPageData {
            next_after: more.then(|| {
                sessions
                    .last()
                    .expect("positive page limit")
                    .scope
                    .session
                    .clone()
            }),
            next_after_created_at_ms: if more && self.sessions.order == SessionOrder::CreatedNewest
            {
                sessions.last().and_then(|s| s.created_at_ms)
            } else {
                None
            },
            sessions,
            order: self.sessions.order,
        })
    }
}
fn compare(order: SessionOrder, a: &SessionRecord, b: &SessionRecord) -> std::cmp::Ordering {
    match order {
        SessionOrder::SessionId => a.scope.session.cmp(&b.scope.session),
        SessionOrder::CreatedNewest => b
            .created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| a.scope.session.cmp(&b.scope.session)),
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionCorpusPageData {
    pub sessions: Vec<SessionRecord>,
    pub next_after: Option<String>,
    pub next_after_created_at_ms: Option<u64>,
    pub order: SessionOrder,
}
validated_type!(SessionCorpusPage, SessionCorpusPageData);
impl Validate for SessionCorpusPageData {
    fn check(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        for session in &self.sessions {
            session.validate()?;
            invalid_if(
                !ids.insert(&session.scope.session),
                "duplicate session corpus record",
            )?;
        }
        invalid_if(
            self.sessions.len() > 1000
                || self.sessions.windows(2).any(|p| {
                    p[0].scope.principal != p[1].scope.principal
                        || p[0].scope.tenant != p[1].scope.tenant
                        || compare(self.order, &p[0], &p[1]) != std::cmp::Ordering::Less
                })
                || self
                    .next_after
                    .as_ref()
                    .is_some_and(|id| self.sessions.last().is_none_or(|s| &s.scope.session != id))
                || match (self.order, self.next_after.as_ref()) {
                    (SessionOrder::CreatedNewest, Some(_)) => {
                        self.next_after_created_at_ms
                            != self.sessions.last().and_then(|s| s.created_at_ms)
                    }
                    _ => self.next_after_created_at_ms.is_some(),
                },
            "session corpus page",
        )
    }
}
