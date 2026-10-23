//! Standalone durable-session reads. Deliberately independent of runtime config:
//! offline history remains available without provider credentials or host startup.
use clap::{Subcommand, ValueEnum};
use kirin_core::*;
use kirin_store::FileStoreReader;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum ListOrder {
    SessionId,
    CreatedNewest,
}

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum SearchKind {
    User,
    Assistant,
    Tool,
    Context,
    SkillCatalog,
}
impl From<SearchKind> for SessionSearchKind {
    fn from(kind: SearchKind) -> Self {
        match kind {
            SearchKind::User => Self::User,
            SearchKind::Assistant => Self::Assistant,
            SearchKind::Tool => Self::Tool,
            SearchKind::Context => Self::Context,
            SearchKind::SkillCatalog => Self::SkillCatalog,
        }
    }
}

#[derive(Subcommand)]
pub(super) enum SessionCommand {
    /// List durable sessions without host startup; newest known creation time first.
    List {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        principal: String,
        #[arg(long)]
        tenant: String,
        /// Repeat to match any of these exact IDs.
        #[arg(long)]
        session_id: Vec<String>,
        /// Repeat to match any of these exact persisted working directories.
        #[arg(long)]
        cwd: Vec<String>,
        /// Include unbound sessions in the working-directory filter.
        #[arg(long)]
        unbound: bool,
        #[arg(long)]
        min_turn: Option<u64>,
        #[arg(long)]
        max_turn: Option<u64>,
        #[arg(long)]
        created_from_ms: Option<u64>,
        #[arg(long)]
        created_to_ms: Option<u64>,
        #[arg(long, value_enum, default_value = "created-newest")]
        order: ListOrder,
        /// For newest ordering, copy next_after_created_at_ms from the preceding page.
        #[arg(long)]
        after_created_at_ms: Option<u64>,
        /// Exclusive session ID cursor from the preceding page's next_after.
        #[arg(long)]
        after: Option<String>,
        #[arg(long, default_value = "100")]
        limit: usize,
        #[arg(long, default_value = "64000000")]
        max_snapshot_bytes: u64,
    },
    /// Search literal phrases in durable checkpoint messages without host startup.
    Search {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        principal: String,
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        text: String,
        #[arg(long)]
        session_id: Vec<String>,
        #[arg(long)]
        cwd: Vec<String>,
        #[arg(long)]
        unbound: bool,
        #[arg(long)]
        min_turn: Option<u64>,
        #[arg(long)]
        max_turn: Option<u64>,
        #[arg(long)]
        created_from_ms: Option<u64>,
        #[arg(long)]
        created_to_ms: Option<u64>,
        #[arg(long, value_enum)]
        kind: Vec<SearchKind>,
        /// JSON object copied from the preceding page's next_cursor.
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, default_value = "100")]
        limit: usize,
        #[arg(long, default_value = "240")]
        snippet_chars: usize,
        #[arg(long, default_value = "64000000")]
        max_snapshot_bytes: u64,
    },
    /// Search every matching message in one durable session without host startup.
    SearchMessages {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        principal: String,
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        text: String,
        #[arg(long, value_enum)]
        kind: Vec<SearchKind>,
        /// JSON object copied from the preceding page's next_cursor.
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, default_value = "100")]
        limit: usize,
        #[arg(long, default_value = "240")]
        snippet_chars: usize,
        #[arg(long, default_value = "64000000")]
        max_snapshot_bytes: u64,
    },
    /// Page through immutable checkpoint revisions from one captured durable cut.
    History {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        principal: String,
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        session_id: String,
        #[arg(long, default_value = "1")]
        from_revision: u64,
        #[arg(long)]
        through_revision: Option<u64>,
        #[arg(long, default_value = "20")]
        limit: usize,
        /// JSON object copied from the preceding page's next_cursor.
        #[arg(long)]
        cursor: Option<String>,
        #[arg(long, default_value = "64000000")]
        max_snapshot_bytes: u64,
    },
    /// Write a detached validated checkpoint as JSON to stdout.
    Show {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        principal: String,
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        session_id: String,
        /// Positive committed revision; defaults to the latest published head.
        #[arg(long)]
        revision: Option<u64>,
        /// Maximum physical bytes per checkpoint envelope (1..=1,000,000,000).
        #[arg(long, default_value = "64000000")]
        max_snapshot_bytes: u64,
    },
}
impl SessionCommand {
    pub(super) async fn execute(self) -> Result<()> {
        let mut bytes = match self {
            Self::List {
                state_dir,
                principal,
                tenant,
                session_id,
                cwd,
                unbound,
                min_turn,
                max_turn,
                created_from_ms,
                created_to_ms,
                order,
                after_created_at_ms,
                after,
                limit,
                max_snapshot_bytes,
            } => {
                let mut cwds: Vec<_> = cwd.into_iter().map(Some).collect();
                if unbound {
                    cwds.push(None);
                }
                let query = SessionListQuery::try_new(SessionListQueryData {
                    principal,
                    tenant,
                    session_ids: if session_id.is_empty() {
                        None
                    } else {
                        Some(session_id)
                    },
                    cwds: if cwds.is_empty() { None } else { Some(cwds) },
                    min_turn,
                    max_turn,
                    created_from_ms,
                    created_to_ms,
                    order: match order {
                        ListOrder::SessionId => SessionOrder::SessionId,
                        ListOrder::CreatedNewest => SessionOrder::CreatedNewest,
                    },
                    after_created_at_ms,
                    after,
                    limit,
                })?;
                let reader = FileStoreReader::try_with_limit(state_dir, max_snapshot_bytes)?;
                serde_json::to_vec_pretty(&reader.list(&query).await?)?
            }
            Self::Search {
                state_dir,
                principal,
                tenant,
                text,
                session_id,
                cwd,
                unbound,
                min_turn,
                max_turn,
                created_from_ms,
                created_to_ms,
                kind,
                cursor,
                limit,
                snippet_chars,
                max_snapshot_bytes,
            } => {
                let mut cwds: Vec<_> = cwd.into_iter().map(Some).collect();
                if unbound {
                    cwds.push(None);
                }
                let sessions = SessionListQuery::try_new(SessionListQueryData {
                    principal,
                    tenant,
                    session_ids: if session_id.is_empty() {
                        None
                    } else {
                        Some(session_id)
                    },
                    cwds: if cwds.is_empty() { None } else { Some(cwds) },
                    min_turn,
                    max_turn,
                    created_from_ms,
                    created_to_ms,
                    order: SessionOrder::SessionId,
                    after: None,
                    after_created_at_ms: None,
                    limit,
                })?;
                let query = SessionSearchQuery::try_new(SessionSearchQueryData {
                    sessions,
                    text,
                    snippet_chars,
                    kinds: if kind.is_empty() {
                        None
                    } else {
                        Some(kind.into_iter().map(Into::into).collect())
                    },
                    cursor: cursor.map(|s| serde_json::from_str(&s)).transpose()?,
                })?;
                let reader = FileStoreReader::try_with_limit(state_dir, max_snapshot_bytes)?;
                serde_json::to_vec_pretty(&reader.search(&query).await?)?
            }
            Self::SearchMessages {
                state_dir,
                principal,
                tenant,
                session_id,
                text,
                kind,
                cursor,
                limit,
                snippet_chars,
                max_snapshot_bytes,
            } => {
                let query = SessionMessageSearchQuery::try_new(SessionMessageSearchQueryData {
                    scope: Scope::try_new(ScopeData {
                        principal,
                        tenant,
                        session: session_id,
                    })?,
                    text,
                    limit,
                    snippet_chars,
                    kinds: if kind.is_empty() {
                        None
                    } else {
                        Some(kind.into_iter().map(Into::into).collect())
                    },
                    cursor: cursor.map(|s| serde_json::from_str(&s)).transpose()?,
                })?;
                let reader = FileStoreReader::try_with_limit(state_dir, max_snapshot_bytes)?;
                let page = reader
                    .search_messages(&query)
                    .await?
                    .ok_or_else(|| Error::Invalid("session not found".into()))?;
                serde_json::to_vec_pretty(&page)?
            }
            Self::History {
                state_dir,
                principal,
                tenant,
                session_id,
                from_revision,
                through_revision,
                limit,
                cursor,
                max_snapshot_bytes,
            } => {
                let query = SessionHistoryQuery::try_new(SessionHistoryQueryData {
                    scope: Scope::try_new(ScopeData {
                        principal,
                        tenant,
                        session: session_id,
                    })?,
                    from_revision,
                    through_revision,
                    limit,
                    cursor: cursor.map(|s| serde_json::from_str(&s)).transpose()?,
                })?;
                let reader = FileStoreReader::try_with_limit(state_dir, max_snapshot_bytes)?;
                let page = reader
                    .history(&query)
                    .await?
                    .ok_or_else(|| Error::Invalid("session not found".into()))?;
                serde_json::to_vec_pretty(&page)?
            }
            Self::Show {
                state_dir,
                principal,
                tenant,
                session_id,
                revision,
                max_snapshot_bytes,
            } => {
                let query = SessionQuery::try_new(SessionQueryData {
                    scope: Scope::try_new(ScopeData {
                        principal,
                        tenant,
                        session: session_id,
                    })?,
                    revision,
                })?;
                let reader = FileStoreReader::try_with_limit(state_dir, max_snapshot_bytes)?;
                let snapshot = reader
                    .read(&query)
                    .await?
                    .ok_or_else(|| Error::Invalid("session or revision not found".into()))?;
                serde_json::to_vec_pretty(&snapshot)?
            }
        };
        // Finish validation and serialization before the first output byte.
        bytes.push(b'\n');
        let mut stdout = tokio::io::stdout();
        stdout.write_all(&bytes).await?;
        stdout.flush().await?;
        Ok(())
    }
}
