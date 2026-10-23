//! Ephemeral FTS5 index over checked durable heads. No files or writer leases
//! are created. Ranking counts highlighted literal phrases, not BM25 scores.
use super::{FileStoreReader, reader::ReadControl};
use async_trait::async_trait;
use kirin_core::*;
use rusqlite::{Connection, params};
use std::collections::BTreeMap;

const MAX_DOCUMENTS: usize = 250_000;
const MAX_TEXT_BYTES: usize = 64_000_000;
const START: char = '\u{fdd0}';
const END: char = '\u{fdd1}';

#[async_trait]
impl SessionSearch for FileStoreReader {
    async fn search(&self, query: &SessionSearchQuery) -> Result<SessionSearchPage> {
        let query = query.clone();
        self.run(move |reader| reader.search_checked(&query)).await
    }
}
#[async_trait]
impl SessionMessageSearch for FileStoreReader {
    async fn search_messages(
        &self,
        query: &SessionMessageSearchQuery,
    ) -> Result<Option<SessionMessageSearchPage>> {
        let query = query.clone();
        self.run(move |reader| reader.search_messages_checked(&query))
            .await
    }
}
fn sqlite(_: rusqlite::Error) -> Error {
    Error::Adapter("session search index".into())
}

struct SearchIndex {
    control: ReadControl,
    db: Connection,
    summaries: BTreeMap<String, SessionSummary>,
    kinds: BTreeMap<(String, usize), SessionSearchKind>,
    documents: usize,
    bytes: usize,
}
impl SearchIndex {
    fn try_new(control: ReadControl) -> Result<Self> {
        control.check()?;
        let db = Connection::open_in_memory().map_err(sqlite)?;
        let cancelled = control.clone();
        db.progress_handler(1000, Some(move || cancelled.cancelled()))
            .map_err(sqlite)?;
        db.execute_batch("CREATE VIRTUAL TABLE documents USING fts5(text, session_id UNINDEXED, message_index UNINDEXED, tokenize='unicode61');").map_err(sqlite)?;
        Ok(Self {
            control,
            db,
            summaries: BTreeMap::new(),
            kinds: BTreeMap::new(),
            documents: 0,
            bytes: 0,
        })
    }
    fn insert(
        &mut self,
        cp: &Checkpoint,
        summary: SessionSummary,
        kinds: Option<&[SessionSearchKind]>,
    ) -> Result<()> {
        let tx = self.db.transaction().map_err(sqlite)?;
        {
            let mut insert = tx
                .prepare("INSERT INTO documents(text, session_id, message_index) VALUES (?,?,?)")
                .map_err(sqlite)?;
            for (index, message) in cp.messages.iter().enumerate() {
                self.control.check()?;
                let (kind, text) = document(message);
                if kinds.is_some_and(|k| !k.contains(&kind)) || text.is_empty() {
                    continue;
                }
                let text = text.replace(['\0', START, END], "\u{fffd}");
                self.documents += 1;
                self.bytes = self.bytes.saturating_add(text.len());
                if self.documents > MAX_DOCUMENTS || self.bytes > MAX_TEXT_BYTES {
                    return Err(Error::Invalid("session search exceeds index limit".into()));
                }
                insert
                    .execute(params![text, summary.scope.session, index as i64])
                    .map_err(sqlite)?;
                self.kinds
                    .insert((summary.scope.session.clone(), index), kind);
            }
        }
        tx.commit().map_err(sqlite)?;
        self.summaries
            .insert(summary.scope.session.clone(), summary);
        Ok(())
    }
    fn visit_matches(
        &self,
        text: &str,
        snippet_chars: usize,
        mut visit: impl FnMut(SessionSearchHit),
    ) -> Result<()> {
        let phrase = format!("\"{}\"", text.replace('"', "\"\""));
        let mut statement = self.db.prepare("SELECT session_id, message_index, highlight(documents,0,?,?), text FROM documents WHERE documents MATCH ?").map_err(sqlite)?;
        let mut rows = statement
            .query(params![START.to_string(), END.to_string(), phrase])
            .map_err(sqlite)?;
        while let Some(row) = rows.next().map_err(sqlite)? {
            self.control.check()?;
            let id: String = row.get(0).map_err(sqlite)?;
            let index = usize::try_from(row.get::<_, i64>(1).map_err(sqlite)?)
                .map_err(|_| Error::Integrity)?;
            let marked: String = row.get(2).map_err(sqlite)?;
            let text: String = row.get(3).map_err(sqlite)?;
            visit(SessionSearchHit::try_new(SessionSearchHitData {
                session: self.summaries.get(&id).ok_or(Error::Integrity)?.clone(),
                message_index: index,
                kind: *self.kinds.get(&(id, index)).ok_or(Error::Integrity)?,
                match_count: marked.chars().filter(|c| *c == START).count(),
                document_chars: text.chars().count(),
                snippet: snippet(&marked, snippet_chars),
            })?);
        }
        Ok(())
    }
}
impl FileStoreReader {
    fn search_checked(&self, query: &SessionSearchQuery) -> Result<SessionSearchPage> {
        let mut index = SearchIndex::try_new(self.control.clone().ok_or(Error::Integrity)?)?;
        let mut corpus = BTreeMap::new();
        self.visit_heads(|cp, summary, head_digest| {
            if summary.scope.principal != query.sessions.principal
                || summary.scope.tenant != query.sessions.tenant
            {
                return Ok(());
            }
            corpus.insert(summary.scope.session.clone(), head_digest.to_owned());
            if query.sessions.matches(&summary) {
                index.insert(cp, summary, query.kinds.as_deref())?;
            }
            Ok(())
        })?;
        let corpus_digest = digest(serde_json::to_vec(&corpus)?);
        check_corpus(query.cursor.as_ref(), &corpus_digest)?;
        let mut best: BTreeMap<String, SessionSearchHit> = BTreeMap::new();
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
            SessionSearchHit::rank_cmp,
        )?;
        SessionSearchPage::try_new(SessionSearchPageData { hits, next_cursor })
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
        let mut index = SearchIndex::try_new(self.control.clone().ok_or(Error::Integrity)?)?;
        index.insert(&cp, session.clone(), query.kinds.as_deref())?;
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
fn check_corpus(cursor: Option<&SessionSearchCursor>, digest: &str) -> Result<()> {
    if cursor.is_some_and(|c| c.corpus_digest != digest) {
        return Err(Error::Conflict);
    }
    Ok(())
}
fn page<T>(
    mut hits: Vec<T>,
    limit: usize,
    cursor: Option<&SessionSearchCursor>,
    request_digest: String,
    corpus_digest: String,
    rank_cmp: impl Fn(&T, &T) -> std::cmp::Ordering,
) -> Result<(Vec<T>, Option<SessionSearchCursor>)> {
    hits.sort_by(rank_cmp);
    let offset = cursor.map_or(0, |c| c.offset);
    if offset > hits.len() {
        return Err(Error::Invalid("session search cursor offset".into()));
    }
    let more = hits.len() - offset > limit;
    let hits: Vec<_> = hits.into_iter().skip(offset).take(limit).collect();
    let next_cursor = if more {
        Some(SessionSearchCursor::try_new(SessionSearchCursorData {
            request_digest,
            corpus_digest,
            offset: offset + hits.len(),
        })?)
    } else {
        None
    };
    Ok((hits, next_cursor))
}

fn document(message: &Message) -> (SessionSearchKind, String) {
    let join = |parts: Vec<String>| {
        parts
            .into_iter()
            .map(|s| s.trim_matches(whitespace).to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    };
    match message {
        Message::User { text } => (SessionSearchKind::User, join(vec![text.clone()])),
        Message::Context { text } => (SessionSearchKind::Context, join(vec![text.clone()])),
        Message::SkillCatalog { catalog } => (SessionSearchKind::SkillCatalog, catalog.render()),
        Message::Assistant { text, calls, .. } => {
            let mut parts = vec![text.clone()];
            for call in calls {
                parts.push(call.name.clone());
                parts.push(call.arguments.to_string());
            }
            (SessionSearchKind::Assistant, join(parts))
        }
        Message::Tool { result, .. } => (
            SessionSearchKind::Tool,
            join(
                result
                    .content
                    .iter()
                    .filter(|v| v.get("type").and_then(|v| v.as_str()) == Some("text"))
                    .filter_map(|v| v.get("text").and_then(|v| v.as_str()).map(str::to_owned))
                    .collect(),
            ),
        ),
    }
}
fn whitespace(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}'
        | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
fn snippet(marked: &str, max: usize) -> String {
    let mut chars = Vec::new();
    let mut matched = None;
    for c in marked.chars() {
        if c == START {
            matched.get_or_insert(chars.len());
            continue;
        }
        if c == END {
            continue;
        }
        if whitespace(c) {
            if !chars.is_empty() && chars.last() != Some(&' ') {
                chars.push(' ');
            }
        } else {
            chars.push(c);
        }
    }
    if chars.last() == Some(&' ') {
        chars.pop();
    }
    if chars.len() <= max {
        return chars.into_iter().collect();
    }
    if max == 1 {
        return "…".into();
    }
    let matched = matched.unwrap_or(0).min(chars.len() - 1);
    let mut start = matched.saturating_sub(max / 3);
    let prefix = if start > 0 { "…" } else { "" };
    let mut suffix = "…";
    let mut length = max - prefix.chars().count() - 1;
    if length < 1 {
        start = matched;
        suffix = "";
        length = max - prefix.chars().count();
    } else if matched >= start + length {
        start = matched - length + 1;
    }
    let end = chars.len().min(start + length);
    if end == chars.len() {
        suffix = "";
        length = max - prefix.chars().count();
        start = end.saturating_sub(length);
    }
    let end = chars.len().min(start + length);
    format!(
        "{prefix}{}{suffix}",
        chars[start..end].iter().collect::<String>()
    )
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn dropped_search_interrupts_an_active_sqlite_statement() {
        let dir = tempfile::tempdir().unwrap();
        let reader = FileStoreReader::try_new(dir.path()).unwrap();
        let (entered_tx, entered) = oneshot::channel();
        let (finished_tx, finished) = oneshot::channel();
        let task = tokio::spawn(async move {
            reader.run(move |reader| {
                let index = SearchIndex::try_new(reader.control.clone().ok_or(Error::Integrity)?)?;
                let _ = entered_tx.send(());
                let result = index.db.query_row(
                    "WITH RECURSIVE n(x) AS (VALUES(0) UNION ALL SELECT x+1 FROM n WHERE x<10000000) SELECT sum(x) FROM n", [], |r| r.get::<_, i64>(0));
                let interrupted = matches!(result, Err(rusqlite::Error::SqliteFailure(error, _)) if error.code == rusqlite::ErrorCode::OperationInterrupted);
                let _ = finished_tx.send(interrupted);
                Ok(())
            }).await
        });
        tokio::time::timeout(Duration::from_secs(2), entered)
            .await
            .unwrap()
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_secs(2), finished)
                .await
                .expect("SQLite worker did not stop")
                .unwrap()
        );
    }
}
