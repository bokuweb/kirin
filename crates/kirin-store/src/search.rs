//! Ephemeral FTS5 index over checked durable heads. No files or writer leases
//! are created. Ranking counts highlighted literal phrases, not BM25 scores.
use super::FileStoreReader;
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
        let reader = self.clone();
        let query = query.clone();
        tokio::task::spawn_blocking(move || reader.search_checked(&query))
            .await
            .map_err(|_| Error::Adapter("session search worker".into()))?
    }
}
fn sqlite(_: rusqlite::Error) -> Error {
    Error::Adapter("session search index".into())
}
impl FileStoreReader {
    fn search_checked(&self, query: &SessionSearchQuery) -> Result<SessionSearchPage> {
        let request_digest = query.request_digest();
        if query
            .cursor
            .as_ref()
            .is_some_and(|c| c.request_digest != request_digest)
        {
            return Err(Error::Invalid("session search cursor request".into()));
        }
        let mut db = Connection::open_in_memory().map_err(sqlite)?;
        db.execute_batch("CREATE VIRTUAL TABLE documents USING fts5(text, session_id UNINDEXED, message_index UNINDEXED, tokenize='unicode61');").map_err(sqlite)?;
        let tx = db.transaction().map_err(sqlite)?;
        let mut summaries = BTreeMap::new();
        let mut kinds = BTreeMap::new();
        let mut corpus = BTreeMap::new();
        let (mut documents, mut bytes) = (0usize, 0usize);
        {
            let mut insert = tx
                .prepare("INSERT INTO documents(text, session_id, message_index) VALUES (?,?,?)")
                .map_err(sqlite)?;
            self.visit_heads(|cp, summary, head_digest| {
                if summary.scope.principal != query.sessions.principal
                    || summary.scope.tenant != query.sessions.tenant
                {
                    return Ok(());
                }
                corpus.insert(summary.scope.session.clone(), head_digest.to_owned());
                if !query.sessions.matches(&summary) {
                    return Ok(());
                }
                for (index, message) in cp.messages.iter().enumerate() {
                    let (kind, text) = document(message);
                    if query.kinds.as_ref().is_some_and(|k| !k.contains(&kind)) || text.is_empty() {
                        continue;
                    }
                    let text = text.replace(['\0', START, END], "\u{fffd}");
                    documents += 1;
                    bytes = bytes.saturating_add(text.len());
                    if documents > MAX_DOCUMENTS || bytes > MAX_TEXT_BYTES {
                        return Err(Error::Invalid("session search exceeds index limit".into()));
                    }
                    insert
                        .execute(params![text, summary.scope.session, index as i64])
                        .map_err(sqlite)?;
                    kinds.insert((summary.scope.session.clone(), index), kind);
                }
                summaries.insert(summary.scope.session.clone(), summary);
                Ok(())
            })?;
        }
        tx.commit().map_err(sqlite)?;
        let corpus_digest = digest(serde_json::to_vec(&corpus)?);
        if query
            .cursor
            .as_ref()
            .is_some_and(|c| c.corpus_digest != corpus_digest)
        {
            return Err(Error::Conflict);
        }
        let phrase = format!("\"{}\"", query.normalized_text().replace('"', "\"\""));
        let mut statement = db.prepare("SELECT session_id, message_index, highlight(documents,0,?,?), text FROM documents WHERE documents MATCH ?").map_err(sqlite)?;
        let mut rows = statement
            .query(params![START.to_string(), END.to_string(), phrase])
            .map_err(sqlite)?;
        let mut best: BTreeMap<String, SessionSearchHit> = BTreeMap::new();
        while let Some(row) = rows.next().map_err(sqlite)? {
            let id: String = row.get(0).map_err(sqlite)?;
            let index = usize::try_from(row.get::<_, i64>(1).map_err(sqlite)?)
                .map_err(|_| Error::Integrity)?;
            let marked: String = row.get(2).map_err(sqlite)?;
            let text: String = row.get(3).map_err(sqlite)?;
            let hit = SessionSearchHit::try_new(SessionSearchHitData {
                session: summaries.get(&id).ok_or(Error::Integrity)?.clone(),
                message_index: index,
                kind: *kinds.get(&(id.clone(), index)).ok_or(Error::Integrity)?,
                match_count: marked.chars().filter(|c| *c == START).count(),
                document_chars: text.chars().count(),
                snippet: snippet(&marked, query.snippet_chars),
            })?;
            if best
                .get(&id)
                .is_none_or(|previous| hit.rank_cmp(previous).is_lt())
            {
                best.insert(id, hit);
            }
        }
        let mut hits: Vec<_> = best.into_values().collect();
        hits.sort_by(SessionSearchHit::rank_cmp);
        let offset = query.cursor.as_ref().map_or(0, |c| c.offset);
        if offset > hits.len() {
            return Err(Error::Invalid("session search cursor offset".into()));
        }
        let more = hits.len() - offset > query.sessions.limit;
        let hits: Vec<_> = hits
            .into_iter()
            .skip(offset)
            .take(query.sessions.limit)
            .collect();
        let next_cursor = if more {
            Some(SessionSearchCursor::try_new(SessionSearchCursorData {
                request_digest,
                corpus_digest,
                offset: offset + hits.len(),
            })?)
        } else {
            None
        };
        SessionSearchPage::try_new(SessionSearchPageData { hits, next_cursor })
    }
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
