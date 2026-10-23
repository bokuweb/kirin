//! Discovery uses the same immutable, checked head cut as exact reads. Identity
//! comes from the checked payload, never from guessing or reversing hashed keys.
use super::{FileStoreReader, decode_revision_at, reader::is_digest};
use async_trait::async_trait;
use kirin_core::*;
use std::{cmp::Reverse, collections::BTreeMap};

// Bound traversal as well as each physical file. Never return an incomplete
// result that appears complete when this safety bound is exceeded.
const MAX_ENTRIES: usize = 10_000;

#[async_trait]
impl SessionCatalog for FileStoreReader {
    async fn list(&self, query: &SessionListQuery) -> Result<SessionPage> {
        let query = query.clone();
        self.run(move |reader| reader.list_checked(&query)).await
    }
}
impl FileStoreReader {
    fn list_checked(&self, query: &SessionListQuery) -> Result<SessionPage> {
        let mut selected = BTreeMap::new();
        self.visit_heads(|_, summary, _| {
            if query.matches(&summary) {
                let time = match query.order {
                    SessionOrder::SessionId => None,
                    SessionOrder::CreatedNewest => summary.created_at_ms,
                };
                selected.insert((Reverse(time), summary.scope.session.clone()), summary);
                if selected.len() > query.limit + 1 {
                    selected.pop_last();
                }
            }
            Ok(())
        })?;
        let more = selected.len() > query.limit;
        if more {
            selected.pop_last();
        }
        let next_after = if more {
            selected
                .last_key_value()
                .map(|(_, summary)| summary.scope.session.clone())
        } else {
            None
        };
        SessionPage::try_new(SessionPageData {
            next_after_created_at_ms: if more && query.order == SessionOrder::CreatedNewest {
                selected
                    .last_key_value()
                    .and_then(|(_, summary)| summary.created_at_ms)
            } else {
                None
            },
            order: query.order,
            sessions: selected.into_values().collect(),
            next_after,
        })
    }
}

impl FileStoreReader {
    pub(super) fn visit_heads(
        &self,
        mut visit: impl FnMut(&Checkpoint, SessionSummary, &str) -> Result<()>,
    ) -> Result<()> {
        self.check_cancelled()?;
        for (index, entry) in std::fs::read_dir(&self.root)?.enumerate() {
            self.check_cancelled()?;
            if index >= MAX_ENTRIES {
                return Err(Error::Invalid("session catalog exceeds scan limit".into()));
            }
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|s| is_digest(s)) else {
                continue;
            };
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(Error::Integrity);
            }
            if !kind.is_dir() {
                continue;
            }
            let directory = entry.path();
            let Some(head) = self.read_head(&directory)? else {
                continue;
            };
            let bytes = self
                .read_bounded(
                    &directory.join(format!("{:020}.json", head.revision)),
                    self.limit,
                )?
                .ok_or(Error::Integrity)?;
            let cp = decode_revision_at(&bytes, name, head.revision, Some(&head.digest))?;
            let Some(scope) = &cp.session_scope else {
                continue;
            };
            let summary = SessionSummary::try_new(SessionSummaryData {
                scope: scope.clone(),
                revision: cp.revision,
                turn: cp.turn,
                cwd: cp.session_binding.as_ref().map(|b| b.cwd.clone()),
                created_at_ms: cp.created_at_ms,
            })?;
            visit(&cp, summary, &head.digest)?;
        }
        Ok(())
    }
}
