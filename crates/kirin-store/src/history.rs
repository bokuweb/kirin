//! Committed checkpoint history, retaining one captured upper boundary across pages.
use super::{FileStoreReader, decode_revision, reader::read_bounded};
use async_trait::async_trait;
use kirin_core::*;

const MAX_PAGE_BYTES: u64 = 64_000_000;

#[async_trait]
impl SessionHistoryReader for FileStoreReader {
    async fn history(&self, query: &SessionHistoryQuery) -> Result<Option<SessionHistoryPage>> {
        let reader = self.clone();
        let query = query.clone();
        tokio::task::spawn_blocking(move || reader.history_checked(&query))
            .await
            .map_err(|_| Error::Adapter("session history worker".into()))?
    }
}
impl FileStoreReader {
    fn history_checked(&self, query: &SessionHistoryQuery) -> Result<Option<SessionHistoryPage>> {
        // Validate the current publication even if the caller requests an old cut.
        let Some((_, head)) = self.current(&query.scope)? else {
            return if query.cursor.is_some() {
                Err(Error::Conflict)
            } else {
                Ok(None)
            };
        };
        let key = query.scope.key()?;
        let directory = self.root.join(digest(&key));
        let through = query.cursor.as_ref().map_or_else(
            || {
                query
                    .through_revision
                    .unwrap_or(head.revision)
                    .min(head.revision)
            },
            |c| c.cut.through_revision,
        );
        if through > head.revision {
            return Err(Error::Conflict);
        }
        let boundary = read_bounded(&directory.join(format!("{through:020}.json")), self.limit)?
            .ok_or(Error::Integrity)?;
        let expected = query
            .cursor
            .as_ref()
            .map(|c| c.cut.digest.as_str())
            .or_else(|| (through == head.revision).then_some(head.digest.as_str()));
        // The boundary digest must still identify exactly the bytes first observed.
        decode_revision(&boundary, &key, through, expected)?;
        let cut = SessionHistoryCut::try_new(SessionHistoryCutData {
            scope: query.scope.clone(),
            through_revision: through,
            digest: digest(&boundary),
        })?;
        drop(boundary);
        let from = query
            .cursor
            .as_ref()
            .map_or(query.from_revision, |c| c.next_revision);
        let mut remaining = MAX_PAGE_BYTES.min(self.limit);
        let mut snapshots = Vec::new();
        let mut revision = from;
        while revision <= through && snapshots.len() < query.limit {
            let bytes = read_bounded(
                &directory.join(format!("{revision:020}.json")),
                self.limit.min(remaining),
            )?
            .ok_or(Error::Integrity)?;
            remaining = remaining
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| Error::Invalid("session history page exceeds read limit".into()))?;
            let checkpoint = decode_revision(
                &bytes,
                &key,
                revision,
                (revision == through).then_some(cut.digest.as_str()),
            )?;
            snapshots.push(SessionSnapshot::try_new(SessionSnapshotData {
                scope: query.scope.clone(),
                checkpoint,
            })?);
            if revision == through {
                break;
            }
            revision += 1;
        }
        let next_cursor = snapshots
            .last()
            .filter(|s| s.checkpoint.revision < through)
            .map(|s| {
                SessionHistoryCursor::try_new(SessionHistoryCursorData {
                    request_digest: query.request_digest(),
                    cut: cut.clone(),
                    next_revision: s.checkpoint.revision + 1,
                })
            })
            .transpose()?;
        Ok(Some(SessionHistoryPage::try_new(SessionHistoryPageData {
            cut,
            from_revision: from,
            snapshots,
            next_cursor,
        })?))
    }
}
