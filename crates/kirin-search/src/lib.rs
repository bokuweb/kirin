//! Shared bounded, ephemeral FTS5 search over validated checkpoint cuts.
use kirin_core::*;
use rusqlite::{Connection, params};
use std::{collections::BTreeMap, sync::Arc};
const MAX_DOCUMENTS: usize = 250_000;
const MAX_TEXT_BYTES: usize = 64_000_000;
const START: char = '\u{fdd0}';
const END: char = '\u{fdd1}';
fn sqlite(_: rusqlite::Error) -> Error {
    Error::Adapter("session search index".into())
}

pub struct SearchIndex {
    control: Arc<dyn Fn() -> Result<()> + Send + Sync>,
    db: Connection,
    summaries: BTreeMap<String, SessionRecord>,
    kinds: BTreeMap<(String, usize), SessionSearchKind>,
    documents: usize,
    bytes: usize,
}
impl SearchIndex {
    pub fn try_new(control: Arc<dyn Fn() -> Result<()> + Send + Sync>) -> Result<Self> {
        (control)()?;
        let db = Connection::open_in_memory().map_err(sqlite)?;
        let cancelled = control.clone();
        db.progress_handler(1000, Some(move || cancelled().is_err()))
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
    pub fn insert(
        &mut self,
        cp: &Checkpoint,
        summary: SessionRecord,
        kinds: Option<&[SessionSearchKind]>,
    ) -> Result<()> {
        (self.control)()?;
        cp.validate()?;
        if kinds.is_some_and(|k| k.len() > 5)
            || self.summaries.values().next().is_some_and(|s| {
                s.scope.principal != summary.scope.principal
                    || s.scope.tenant != summary.scope.tenant
            })
        {
            return Err(Error::Invalid("search index scope or kinds".into()));
        }
        // Exact-key readers may supply a scope-less legacy durable checkpoint.
        // Discovery never invents a scope; the exact reader already checked it.
        if cp.session_scope.is_none() && summary.live {
            return Err(Error::Integrity);
        }
        let derived = SessionRecord::try_new(SessionRecordData {
            scope: cp
                .session_scope
                .clone()
                .unwrap_or_else(|| summary.scope.clone()),
            revision: cp.revision,
            turn: cp.turn,
            cwd: cp.session_binding.as_ref().map(|b| b.cwd.clone()),
            created_at_ms: cp.created_at_ms,
            live: summary.live,
            persisted: summary.persisted,
        })?;
        derived.check_compatible(&summary)?;
        if derived.revision != summary.revision
            || derived.turn != summary.turn
            || self.summaries.contains_key(&summary.scope.session)
        {
            return Err(Error::Integrity);
        }
        let mut documents = self.documents;
        let mut bytes = self.bytes;
        let mut kinds_added = Vec::new();
        let tx = self.db.transaction().map_err(sqlite)?;
        {
            let mut insert = tx
                .prepare("INSERT INTO documents(text, session_id, message_index) VALUES (?,?,?)")
                .map_err(sqlite)?;
            for (index, message) in cp.messages.iter().enumerate() {
                (self.control)()?;
                let (kind, text) = document(message);
                if kinds.is_some_and(|k| !k.contains(&kind)) || text.is_empty() {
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
                kinds_added.push(((summary.scope.session.clone(), index), kind));
            }
        }
        tx.commit().map_err(sqlite)?;
        self.documents = documents;
        self.bytes = bytes;
        self.kinds.extend(kinds_added);
        self.summaries
            .insert(summary.scope.session.clone(), summary);
        Ok(())
    }
    pub fn visit_matches(
        &self,
        text: &str,
        snippet_chars: usize,
        mut visit: impl FnMut(SessionCorpusSearchHit),
    ) -> Result<()> {
        (self.control)()?;
        if text.len() > 4096
            || text.contains('\0')
            || text.trim_matches(whitespace).is_empty()
            || !(1..=2000).contains(&snippet_chars)
        {
            return Err(Error::Invalid("search index query".into()));
        }
        let phrase = format!("\"{}\"", text.replace('"', "\"\""));
        let mut statement = self.db.prepare("SELECT session_id, message_index, highlight(documents,0,?,?), text FROM documents WHERE documents MATCH ?").map_err(sqlite)?;
        let mut rows = statement
            .query(params![START.to_string(), END.to_string(), phrase])
            .map_err(sqlite)?;
        while let Some(row) = rows.next().map_err(sqlite)? {
            (self.control)()?;
            let id: String = row.get(0).map_err(sqlite)?;
            let index = usize::try_from(row.get::<_, i64>(1).map_err(sqlite)?)
                .map_err(|_| Error::Integrity)?;
            let marked: String = row.get(2).map_err(sqlite)?;
            let text: String = row.get(3).map_err(sqlite)?;
            visit(SessionCorpusSearchHit::try_new(
                SessionCorpusSearchHitData {
                    session: self.summaries.get(&id).ok_or(Error::Integrity)?.clone(),
                    message_index: index,
                    kind: *self.kinds.get(&(id, index)).ok_or(Error::Integrity)?,
                    match_count: marked.chars().filter(|c| *c == START).count(),
                    document_chars: text.chars().count(),
                    snippet: snippet(&marked, snippet_chars),
                },
            )?);
        }
        Ok(())
    }
}
pub fn check_corpus(cursor: Option<&SessionSearchCursor>, digest: &str) -> Result<()> {
    if cursor.is_some_and(|c| c.corpus_digest != digest) {
        return Err(Error::Conflict);
    }
    Ok(())
}
pub fn page<T>(
    mut hits: Vec<T>,
    limit: usize,
    cursor: Option<&SessionSearchCursor>,
    request_digest: String,
    corpus_digest: String,
    rank_cmp: impl Fn(&T, &T) -> std::cmp::Ordering,
) -> Result<(Vec<T>, Option<SessionSearchCursor>)> {
    if !(1..=1000).contains(&limit) {
        return Err(Error::Invalid("search page limit".into()));
    }
    check_corpus(cursor, &corpus_digest)?;
    if cursor.is_some_and(|c| c.request_digest != request_digest) {
        return Err(Error::Invalid("search cursor request".into()));
    }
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
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    fn checkpoint() -> Checkpoint {
        Checkpoint::try_new(CheckpointData {
            session_scope: Some(
                Scope::try_new(ScopeData {
                    principal: "p".into(),
                    tenant: "t".into(),
                    session: "a".into(),
                })
                .unwrap(),
            ),
            messages: vec![
                Message::User { text: "red".into() },
                Message::User {
                    text: "red red".into(),
                },
            ],
            ..Default::default()
        })
        .unwrap()
    }
    #[test]
    fn interrupted_insert_rolls_back_documents_metadata_and_budget() {
        let calls = Arc::new(AtomicUsize::new(0));
        let cancel_at = Arc::new(AtomicUsize::new(usize::MAX));
        let mut index = SearchIndex::try_new(Arc::new({
            let calls = calls.clone();
            let cancel_at = cancel_at.clone();
            move || {
                if calls.fetch_add(1, Ordering::SeqCst) >= cancel_at.load(Ordering::SeqCst) {
                    Err(Error::Cancelled)
                } else {
                    Ok(())
                }
            }
        }))
        .unwrap();
        let cp = checkpoint();
        let record = SessionRecord::try_live(&cp, false).unwrap();
        // Preflight and first row succeed; fail before the second row is inserted.
        cancel_at.store(calls.load(Ordering::SeqCst) + 2, Ordering::SeqCst);
        assert!(matches!(
            index.insert(&cp, record.clone(), None),
            Err(Error::Cancelled)
        ));
        assert_eq!(index.documents, 0);
        assert_eq!(index.bytes, 0);
        assert!(index.kinds.is_empty());
        assert!(index.summaries.is_empty());
        cancel_at.store(usize::MAX, Ordering::SeqCst);
        let mut hits = Vec::new();
        index.visit_matches("red", 20, |h| hits.push(h)).unwrap();
        assert!(hits.is_empty());
        index.insert(&cp, record.clone(), None).unwrap();
        assert!(matches!(
            index.insert(&cp, record, None),
            Err(Error::Integrity)
        ));
        index.visit_matches("red", 20, |h| hits.push(h)).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits.iter().map(|h| h.match_count).sum::<usize>(), 3);
    }
    #[test]
    fn progress_handler_interrupts_an_already_running_sql_statement() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let flag = cancelled.clone();
        let worker = std::thread::spawn(move || {
            let sent = AtomicBool::new(false);
            let armed = Arc::new(AtomicBool::new(false));
            let ready = armed.clone();
            let index = SearchIndex::try_new(Arc::new(move || {
                if ready.load(Ordering::Acquire) && !sent.swap(true, Ordering::AcqRel) {
                    entered_tx.send(()).unwrap();
                }
                if flag.load(Ordering::Acquire) {
                    Err(Error::Cancelled)
                } else {
                    Ok(())
                }
            }))
            .unwrap();
            armed.store(true, Ordering::Release);
            index.db.query_row("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1000000000) SELECT sum(x) FROM n",[],|r|r.get::<_,i64>(0)).unwrap_err()
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        cancelled.store(true, Ordering::Release);
        let error = worker.join().unwrap();
        assert!(
            matches!(error,rusqlite::Error::SqliteFailure(e,_) if e.code==rusqlite::ErrorCode::OperationInterrupted)
        );
    }
}
