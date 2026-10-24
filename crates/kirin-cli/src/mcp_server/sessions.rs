//! Host-bound read-only tools. Raw arguments never choose storage or host identity.
use super::*;
use kirin_core::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

/// Explicit read-only capability for MCP queries and durable observation fallback.
/// Implementations must follow each portable reader's scope/integrity contract.
pub trait McpSessionQueries:
    SessionCorpusReader + SessionSearch + SessionMessageSearch + SessionHistoryReader
{
}
impl<T> McpSessionQueries for T where
    T: SessionCorpusReader + SessionSearch + SessionMessageSearch + SessionHistoryReader
{
}

fn limit() -> usize {
    20
}
fn snippet() -> usize {
    240
}
fn from_revision() -> u64 {
    1
}
fn newest() -> SessionOrder {
    SessionOrder::CreatedNewest
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Filters {
    session_ids: Option<Vec<String>>,
    cwds: Option<Vec<Option<String>>>,
    min_turn: Option<u64>,
    max_turn: Option<u64>,
    created_from_ms: Option<u64>,
    created_to_ms: Option<u64>,
}
impl Filters {
    fn query(
        self,
        runtime: &Runtime,
        limit: usize,
        order: SessionOrder,
        after: Option<String>,
        after_created_at_ms: Option<u64>,
    ) -> Result<SessionListQuery> {
        SessionListQuery::try_new(SessionListQueryData {
            principal: runtime.inner.host.principal.clone(),
            tenant: runtime.inner.host.tenant.clone(),
            session_ids: self.session_ids,
            cwds: self.cwds,
            min_turn: self.min_turn,
            max_turn: self.max_turn,
            created_from_ms: self.created_from_ms,
            created_to_ms: self.created_to_ms,
            order,
            after,
            after_created_at_ms,
            limit,
        })
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observe {
    session: String,
}
fn concurrency() -> usize {
    4
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObserveMany {
    sessions: Vec<String>,
    #[serde(default = "concurrency")]
    concurrency: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Get {
    session: String,
    revision: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    filters: Filters,
    #[serde(default = "newest")]
    order: SessionOrder,
    after: Option<String>,
    after_created_at_ms: Option<u64>,
    #[serde(default = "limit")]
    limit: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListLive {
    #[serde(default)]
    filters: Filters,
    live: Option<bool>,
    persisted: Option<bool>,
    #[serde(default = "newest")]
    order: SessionOrder,
    after: Option<String>,
    after_created_at_ms: Option<u64>,
    #[serde(default = "limit")]
    limit: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    #[serde(default)]
    filters: Filters,
    text: String,
    kinds: Option<Vec<SessionSearchKind>>,
    #[serde(default = "limit")]
    limit: usize,
    #[serde(default = "snippet")]
    snippet_chars: usize,
    cursor: Option<SessionSearchCursor>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchLive {
    #[serde(default)]
    filters: Filters,
    text: String,
    kinds: Option<Vec<SessionSearchKind>>,
    #[serde(default = "limit")]
    limit: usize,
    #[serde(default = "snippet")]
    snippet_chars: usize,
    cursor: Option<SessionSearchCursor>,
    live: Option<bool>,
    persisted: Option<bool>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Messages {
    session: String,
    text: String,
    kinds: Option<Vec<SessionSearchKind>>,
    #[serde(default = "limit")]
    limit: usize,
    #[serde(default = "snippet")]
    snippet_chars: usize,
    cursor: Option<SessionSearchCursor>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    session: String,
    #[serde(default = "from_revision")]
    from_revision: u64,
    through_revision: Option<u64>,
    #[serde(default = "limit")]
    limit: usize,
    cursor: Option<SessionHistoryCursor>,
}
fn invalid(_: impl std::fmt::Display) -> ErrorData {
    ErrorData::invalid_params("invalid session query", None)
}
fn arguments<T: DeserializeOwned>(value: Value) -> std::result::Result<T, ErrorData> {
    serde_json::from_value(value).map_err(invalid)
}
fn encode<T: serde::Serialize>(value: T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}
fn not_found() -> Value {
    json!({"code":"session_not_found","message":"Session not found"})
}
fn read_failure(error: &Error) -> Value {
    let (code, message) = match error {
        Error::Conflict => ("session_conflict", "Session changed; restart the query"),
        Error::Integrity => ("session_integrity", "Session integrity check failed"),
        Error::Invalid(_) => ("session_limit_exceeded", "Session read limit exceeded"),
        _ => ("session_read_failed", "Session read failed"),
    };
    json!({"code":code,"message":message})
}
fn result(value: Result<Option<Value>>) -> std::result::Result<CallToolResponse, ErrorData> {
    let (data, failed) = match value {
        Ok(Some(data)) => (data, false),
        Ok(None) => (not_found(), true),
        Err(error) => (read_failure(&error), true),
    };
    let mut response = CallToolResult::structured(data);
    response.is_error = Some(failed);
    Ok(response.into())
}
fn observations(entries: Vec<SessionProjection<SessionObservation>>) -> Value {
    let sessions = entries
        .iter()
        .map(|entry| match entry.result() {
            Ok(Some(observation)) => json!({
                "scope": entry.scope(), "status": "fulfilled", "observation": observation
            }),
            Ok(None) => json!({
                "scope": entry.scope(), "status": "rejected", "error": not_found()
            }),
            Err(error) => json!({
                "scope": entry.scope(), "status": "rejected", "error": read_failure(error)
            }),
        })
        .collect::<Vec<_>>();
    json!({"sessions": sessions})
}
pub(super) async fn call(
    runtime: &Runtime,
    reader: &dyn McpSessionQueries,
    name: &str,
    args: Value,
) -> std::result::Result<CallToolResponse, ErrorData> {
    match name {
        "kirin_session_observe" => {
            let args: Observe = arguments(args)?;
            runtime.scope(args.session.clone()).map_err(invalid)?;
            result(
                runtime
                    .observe_session(&args.session, reader)
                    .await
                    .and_then(|v| v.map(encode).transpose()),
            )
        }
        "kirin_session_observe_many" => {
            let args: ObserveMany = arguments(args)?;
            let query = SessionProjectionQuery::try_new(SessionProjectionQueryData {
                principal: runtime.inner.host.principal.clone(),
                tenant: runtime.inner.host.tenant.clone(),
                sessions: args.sessions,
                concurrency: args.concurrency,
            })
            .map_err(invalid)?;
            let batch = runtime
                .project_sessions(&query, Some(reader), |source, scope, checkpoint| {
                    SessionObservation::try_new(SessionObservationData {
                        source,
                        scope: scope.clone(),
                        checkpoint: checkpoint.clone(),
                    })
                })
                .await
                .map(observations);
            result(batch.map(Some))
        }
        "kirin_session_get" => {
            let args: Get = arguments(args)?;
            let query = SessionQuery::try_new(SessionQueryData {
                scope: runtime.scope(args.session).map_err(invalid)?,
                revision: args.revision,
            })
            .map_err(invalid)?;
            result(
                reader
                    .read(&query)
                    .await
                    .and_then(|v| v.map(encode).transpose()),
            )
        }
        "kirin_session_list" => {
            let args: List = arguments(args)?;
            let query = args
                .filters
                .query(
                    runtime,
                    args.limit,
                    args.order,
                    args.after,
                    args.after_created_at_ms,
                )
                .map_err(invalid)?;
            result(reader.list(&query).await.and_then(encode).map(Some))
        }
        "kirin_session_list_live" => {
            let args: ListLive = arguments(args)?;
            let query = SessionCorpusQuery::try_new(SessionCorpusQueryData {
                sessions: args
                    .filters
                    .query(
                        runtime,
                        args.limit,
                        args.order,
                        args.after,
                        args.after_created_at_ms,
                    )
                    .map_err(invalid)?,
                live: args.live,
                persisted: args.persisted,
            })
            .map_err(invalid)?;
            result(
                runtime
                    .list_session_corpus(&query, Some(reader))
                    .await
                    .and_then(encode)
                    .map(Some),
            )
        }
        "kirin_session_search_live" => {
            let args: SearchLive = arguments(args)?;
            let query = SessionCorpusSearchQuery::try_new(SessionCorpusSearchQueryData {
                search: SessionSearchQuery::try_new(SessionSearchQueryData {
                    sessions: args
                        .filters
                        .query(runtime, args.limit, SessionOrder::SessionId, None, None)
                        .map_err(invalid)?,
                    text: args.text,
                    kinds: args.kinds,
                    snippet_chars: args.snippet_chars,
                    cursor: None,
                })
                .map_err(invalid)?,
                live: args.live,
                persisted: args.persisted,
                cursor: args.cursor,
            })
            .map_err(invalid)?;
            result(
                runtime
                    .search_session_corpus(&query, Some(reader))
                    .await
                    .and_then(encode)
                    .map(Some),
            )
        }
        "kirin_session_search_messages_live" => {
            let args: Messages = arguments(args)?;
            let query = SessionLiveMessageSearchQuery::try_new(SessionLiveMessageSearchQueryData {
                search: SessionMessageSearchQuery::try_new(SessionMessageSearchQueryData {
                    scope: runtime.scope(args.session).map_err(invalid)?,
                    text: args.text,
                    kinds: args.kinds,
                    limit: args.limit,
                    snippet_chars: args.snippet_chars,
                    cursor: None,
                })
                .map_err(invalid)?,
                cursor: args.cursor,
            })
            .map_err(invalid)?;
            result(
                runtime
                    .search_live_session_messages(&query, Some(reader))
                    .await
                    .and_then(|v| v.map(encode).transpose()),
            )
        }
        "kirin_session_search" => {
            let args: Search = arguments(args)?;
            let query = SessionSearchQuery::try_new(SessionSearchQueryData {
                sessions: args
                    .filters
                    .query(runtime, args.limit, SessionOrder::SessionId, None, None)
                    .map_err(invalid)?,
                text: args.text,
                kinds: args.kinds,
                snippet_chars: args.snippet_chars,
                cursor: args.cursor,
            })
            .map_err(invalid)?;
            result(reader.search(&query).await.and_then(encode).map(Some))
        }
        "kirin_session_search_messages" => {
            let args: Messages = arguments(args)?;
            let query = SessionMessageSearchQuery::try_new(SessionMessageSearchQueryData {
                scope: runtime.scope(args.session).map_err(invalid)?,
                text: args.text,
                kinds: args.kinds,
                limit: args.limit,
                snippet_chars: args.snippet_chars,
                cursor: args.cursor,
            })
            .map_err(invalid)?;
            result(
                reader
                    .search_messages(&query)
                    .await
                    .and_then(|v| v.map(encode).transpose()),
            )
        }
        "kirin_session_history" => {
            let args: History = arguments(args)?;
            let query = SessionHistoryQuery::try_new(SessionHistoryQueryData {
                scope: runtime.scope(args.session).map_err(invalid)?,
                from_revision: args.from_revision,
                through_revision: args.through_revision,
                limit: args.limit,
                cursor: args.cursor,
            })
            .map_err(invalid)?;
            result(
                reader
                    .history(&query)
                    .await
                    .and_then(|v| v.map(encode).transpose()),
            )
        }
        _ => Err(ErrorData::invalid_params("unknown tool", None)),
    }
}
fn tool(name: &'static str, description: &'static str, properties: Value, required: Value) -> Tool {
    let schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    Tool::new(
        name,
        description,
        schema.as_object().expect("schema object").clone(),
    )
    .with_annotations(
        ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .idempotent(true)
            .open_world(false),
    )
}
pub(super) fn tools() -> Vec<Tool> {
    let session = json!({"type":"string","minLength":1,"maxLength":512});
    let filters = json!({"type":"object","properties":{
        "session_ids":{"type":["array","null"],"maxItems":1000,"items":session},
        "cwds":{"type":["array","null"],"maxItems":1000,"items":{"type":["string","null"]}},
        "min_turn":{"type":["integer","null"],"minimum":0},"max_turn":{"type":["integer","null"],"minimum":0},
        "created_from_ms":{"type":["integer","null"],"minimum":0},"created_to_ms":{"type":["integer","null"],"minimum":0}
    },"additionalProperties":false});
    let limit = json!({"type":"integer","minimum":1,"maximum":1000,"default":20});
    let cursor = json!({"type":["object","null"],"description":"Copy the preceding next_cursor; keep the original query options."});
    let search = json!({
        "text":{"type":"string","minLength":1,"maxLength":4096},
        "kinds":{"type":["array","null"],"maxItems":5,"items":{"enum":["user","assistant","tool","context","skill_catalog"]}},
        "limit":limit,"snippet_chars":{"type":"integer","minimum":1,"maximum":2000,"default":240},"cursor":cursor
    });
    let mut all_search = search.clone();
    all_search["filters"] = filters.clone();
    let mut live_search = all_search.clone();
    live_search["live"] = json!({"type":["boolean","null"]});
    live_search["persisted"] = json!({"type":["boolean","null"]});
    let mut messages = search;
    messages["session"] = session.clone();
    vec![
        tool(
            "kirin_session_observe",
            "Read a detached live-preferred checkpoint in this host's principal/tenant. Initialized attached sessions and active runs bypass storage; otherwise read the durable head and recheck live attachment. Excludes tentative text and does not repair unfinished calls.",
            json!({"session":session}),
            json!(["session"]),
        ),
        tool(
            "kirin_session_observe_many",
            "Read live-preferred checkpoints for unique session IDs in first-occurrence order. Known initialized live cuts bypass persistence; other IDs share one catalog scan and bounded current-head reads. Each ID settles independently with an observation or sanitized error. Not a global snapshot; excludes tentative text and does not repair unfinished calls.",
            json!({"sessions":{"type":"array","maxItems":1000,"items":session},"concurrency":{"type":"integer","minimum":1,"maximum":32,"default":4}}),
            json!(["sessions"]),
        ),
        tool(
            "kirin_session_get",
            "Read one committed checkpoint in this host's principal/tenant. Omit revision for the current durable head. Does not repair unfinished calls.",
            json!({"session":session,"revision":{"type":["integer","null"],"minimum":1}}),
            json!(["session"]),
        ),
        tool(
            "kirin_session_list",
            "List committed sessions in this host's principal/tenant. Filters are ANDed; values within a filter are ORed. No live-only sessions.",
            json!({"filters":filters,"order":{"enum":["session_id","created_newest"],"default":"created_newest"},"after":{"type":["string","null"]},"after_created_at_ms":{"type":["integer","null"],"minimum":0},"limit":limit}),
            json!([]),
        ),
        tool(
            "kirin_session_list_live",
            "List a live-preferred logical session corpus in this host's principal/tenant. Merge all durable metadata before filtering and paging; conflicting immutable metadata or backend failures reject the query. Availability flags describe observed sources. Registration changes between pages are not pinned. At most 10000 durable sessions.",
            json!({"filters":filters,"live":{"type":["boolean","null"]},"persisted":{"type":["boolean","null"]},"order":{"enum":["session_id","created_newest"],"default":"created_newest"},"after":{"type":["string","null"]},"after_created_at_ms":{"type":["integer","null"],"minimum":0},"limit":limit}),
            json!([]),
        ),
        tool(
            "kirin_session_search",
            "Rank literal-phrase matches in current committed checkpoint messages across this host's principal/tenant. One strongest message per session; no historical revision search.",
            all_search,
            json!(["text"]),
        ),
        tool(
            "kirin_session_search_messages",
            "Rank all literal-phrase message matches in one current committed checkpoint. Target changes invalidate continuation; unrelated changes do not.",
            messages.clone(),
            json!(["session", "text"]),
        ),
        tool(
            "kirin_session_search_live",
            "Rank literal-phrase matches across live-preferred checkpoint cuts. Merge and validate the corpus before filters; availability and cut changes invalidate continuation. At most 10000 durable sessions. Not a global snapshot.",
            live_search,
            json!(["text"]),
        ),
        tool(
            "kirin_session_search_messages_live",
            "Rank matching messages from one detached live-preferred checkpoint. An initialized live target bypasses storage; otherwise read the durable head and recheck attachment. Target cut or source changes invalidate continuation. Live persisted=false means persistence was not consulted.",
            messages.clone(),
            json!(["session", "text"]),
        ),
        tool(
            "kirin_session_history",
            "Read ascending saved checkpoint revisions from one pinned upper cut. Later commits do not enter continuation pages. This is not a complete semantic event log.",
            json!({"session":session,"from_revision":{"type":"integer","minimum":1,"default":1},"through_revision":{"type":["integer","null"],"minimum":1},"limit":{"type":"integer","minimum":1,"maximum":100,"default":20},"cursor":cursor}),
            json!(["session"]),
        ),
    ]
}
